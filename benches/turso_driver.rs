#![allow(clippy::expect_used)]

use criterion::{criterion_group, criterion_main, BatchSize, BenchmarkId, Criterion, Throughput};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_turso_driver::{ReadConsistency, TursoConnectOptions, TursoDatabase};
use std::path::Path;
use std::time::Duration;

async fn seed_read_db(db_path: &Path) {
    let (db, handle) = TursoDatabase::connect_with_handle(
        TursoConnectOptions::from(db_path)
            .read_consistency(ReadConsistency::StrictSingleConnection),
    )
    .await
    .expect("connect seed");

    db.execute_unprepared(
        "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, score INTEGER NOT NULL);",
    )
    .await
    .expect("create table");

    handle
        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
            for i in 1..=1_000_i64 {
                txn.execute_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "INSERT INTO items (id, name, score) VALUES (?1, ?2, ?3)",
                    [i.into(), format!("item-{i:04}").into(), (i * 7).into()],
                ))
                .await?;
            }
            Ok((txn, ()))
        })
        .await
        .expect("seed 1000 rows");
    drop(handle);
    drop(db);
}

fn bench_point_lookup_single_vs_wal_pool(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("tokio runtime");

    // Isolate each mode on its own seeded WAL database file so no extra handles are attached
    // to the same file while either arm is being measured.
    let tmp = tempfile::tempdir().expect("tempdir");
    let single_path = tmp.path().join("bench_single.db");
    let wal_pool_path = tmp.path().join("bench_wal_pool.db");

    let (single_db, wal_pool_db) = rt.block_on(async {
        seed_read_db(&single_path).await;
        seed_read_db(&wal_pool_path).await;

        let single_db = TursoDatabase::connect(
            TursoConnectOptions::from(&single_path)
                .read_consistency(ReadConsistency::StrictSingleConnection),
        )
        .await
        .expect("connect single");

        let wal_pool_db = TursoDatabase::connect(
            TursoConnectOptions::from(&wal_pool_path)
                .read_consistency(ReadConsistency::WalReadPool { max_readers: 4 }),
        )
        .await
        .expect("connect wal pool");

        for db in [&single_db, &wal_pool_db] {
            for i in 1..=100_i64 {
                let _ = db
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "SELECT id, name, score FROM items WHERE id = ?1",
                        [i.into()],
                    ))
                    .await
                    .expect("warmup");
            }
        }
        (single_db, wal_pool_db)
    });

    let mut group = c.benchmark_group("point_lookup_1000rows");
    group.sample_size(30);
    group.measurement_time(Duration::from_secs(3));
    group.throughput(Throughput::Elements(1));

    group.bench_function(BenchmarkId::new("sequential", "strict_single"), |b| {
        b.to_async(&rt).iter(|| async {
            let row = single_db
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "SELECT id, name, score FROM items WHERE id = ?1",
                    [500_i64.into()],
                ))
                .await
                .expect("query")
                .expect("row");
            let id: i32 = row.try_get("", "id").expect("id");
            std::hint::black_box(id)
        });
    });

    group.bench_function(BenchmarkId::new("sequential", "wal_read_pool_4"), |b| {
        b.to_async(&rt).iter(|| async {
            let row = wal_pool_db
                .query_one_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    "SELECT id, name, score FROM items WHERE id = ?1",
                    [500_i64.into()],
                ))
                .await
                .expect("query")
                .expect("row");
            let id: i32 = row.try_get("", "id").expect("id");
            std::hint::black_box(id)
        });
    });

    // 8 concurrent readers batch per iteration.
    group.throughput(Throughput::Elements(8));
    group.bench_function(BenchmarkId::new("concurrent_8", "strict_single"), |b| {
        b.to_async(&rt).iter(|| async {
            let mut tasks = Vec::with_capacity(8);
            for n in 1..=8_i64 {
                let db = single_db.clone();
                tasks.push(tokio::spawn(async move {
                    let row = db
                        .query_one_raw(Statement::from_sql_and_values(
                            DbBackend::Sqlite,
                            "SELECT id, name, score FROM items WHERE id = ?1",
                            [(n * 100).into()],
                        ))
                        .await
                        .expect("query")
                        .expect("row");
                    row.try_get::<i32>("", "id").expect("id")
                }));
            }
            let mut sum = 0_i32;
            for t in tasks {
                sum += t.await.expect("join");
            }
            std::hint::black_box(sum)
        });
    });

    group.bench_function(BenchmarkId::new("concurrent_8", "wal_read_pool_4"), |b| {
        b.to_async(&rt).iter(|| async {
            let mut tasks = Vec::with_capacity(8);
            for n in 1..=8_i64 {
                let db = wal_pool_db.clone();
                tasks.push(tokio::spawn(async move {
                    let row = db
                        .query_one_raw(Statement::from_sql_and_values(
                            DbBackend::Sqlite,
                            "SELECT id, name, score FROM items WHERE id = ?1",
                            [(n * 100).into()],
                        ))
                        .await
                        .expect("query")
                        .expect("row");
                    row.try_get::<i32>("", "id").expect("id")
                }));
            }
            let mut sum = 0_i32;
            for t in tasks {
                sum += t.await.expect("join");
            }
            std::hint::black_box(sum)
        });
    });

    group.finish();
}

fn bench_write_paths(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    // Separate in-memory DBs and per-iteration cleanup outside the timed closure keep table
    // size strictly bounded (<= 50 / <= 100 rows) across warmup and measurement samples.
    let returning_db = rt.block_on(async {
        let db = TursoDatabase::connect(TursoConnectOptions::in_memory())
            .await
            .expect("connect returning mem");
        db.execute_unprepared(
            "CREATE TABLE writes (id INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT NOT NULL);",
        )
        .await
        .expect("create writes");
        db
    });

    let (batch_db, batch_handle) = rt.block_on(async {
        let (db, handle) = TursoDatabase::connect_with_handle(TursoConnectOptions::in_memory())
            .await
            .expect("connect batch mem");
        db.execute_unprepared(
            "CREATE TABLE writes (id INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT NOT NULL);",
        )
        .await
        .expect("create writes");
        (db, handle)
    });

    let mut group = c.benchmark_group("write_paths_in_memory");
    group.sample_size(30);
    group.measurement_time(Duration::from_secs(3));

    group.throughput(Throughput::Elements(50));
    group.bench_function("insert_returning_autocommit_50", |b| {
        b.iter_batched(
            || {
                rt.block_on(async {
                    returning_db
                        .execute_unprepared("DELETE FROM writes")
                        .await
                        .expect("reset writes");
                });
            },
            |()| {
                rt.block_on(async {
                    let mut last_id = 0_i32;
                    for _ in 0..50 {
                        let row = returning_db
                            .query_one_raw(Statement::from_sql_and_values(
                                DbBackend::Sqlite,
                                "INSERT INTO writes (payload) VALUES (?1) RETURNING id",
                                ["bench-payload".into()],
                            ))
                            .await
                            .expect("insert returning")
                            .expect("row");
                        last_id = row.try_get("", "id").expect("id");
                    }
                    std::hint::black_box(last_id)
                })
            },
            BatchSize::PerIteration,
        );
    });

    group.throughput(Throughput::Elements(100));
    group.bench_function("with_transaction_batch_100", |b| {
        b.iter_batched(
            || {
                rt.block_on(async {
                    batch_db
                        .execute_unprepared("DELETE FROM writes")
                        .await
                        .expect("reset batch writes");
                });
            },
            |()| {
                rt.block_on(async {
                    let count = batch_handle
                        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
                            for _ in 0..100 {
                                txn.execute_raw(Statement::from_sql_and_values(
                                    DbBackend::Sqlite,
                                    "INSERT INTO writes (payload) VALUES (?1)",
                                    ["batch-payload".into()],
                                ))
                                .await?;
                            }
                            Ok((txn, 100usize))
                        })
                        .await
                        .expect("tx batch 100");
                    std::hint::black_box(count)
                })
            },
            BatchSize::PerIteration,
        );
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_point_lookup_single_vs_wal_pool,
    bench_write_paths
);
criterion_main!(benches);
