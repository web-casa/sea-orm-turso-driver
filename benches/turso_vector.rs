#![allow(clippy::expect_used)]

use criterion::{criterion_group, criterion_main, Criterion, Throughput};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_turso_driver::{
    vector_distance_cos_sql, TursoConnectOptions, TursoDatabase, VectorF32,
};
use std::time::Duration;

fn synthetic_vec(seed: usize, dims: usize) -> VectorF32 {
    let values: Vec<f32> = (0..dims)
        .map(|d| (((seed * 31 + d * 17) % 100) as f32 - 50.0) / 50.0)
        .collect();
    VectorF32::with_dim(values, dims)
        .expect("valid dims")
        .into_normalized()
        .expect("normalized")
}

fn bench_vector_cosine_384d(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");

    let db = rt.block_on(async {
        let (db, handle) = TursoDatabase::connect_with_handle(TursoConnectOptions::in_memory())
            .await
            .expect("connect mem");
        db.execute_unprepared(
            "CREATE TABLE docs (id INTEGER PRIMARY KEY, embedding F32_BLOB(384));",
        )
        .await
        .expect("create docs");

        handle
            .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
                for i in 1..=1_000usize {
                    let v = synthetic_vec(i, 384);
                    txn.execute_raw(Statement::from_sql_and_values(
                        DbBackend::Sqlite,
                        "INSERT INTO docs (id, embedding) VALUES (?1, ?2)",
                        [(i as i64).into(), v.into_sea_value()],
                    ))
                    .await?;
                }
                Ok((txn, ()))
            })
            .await
            .expect("seed 1000 vectors");
        db
    });

    let query_vec = synthetic_vec(42, 384);
    let dist_expr = vector_distance_cos_sql("embedding", 1).expect("dist sql");
    let sql = format!(
        "SELECT id, {dist_expr} AS dist FROM docs WHERE embedding IS NOT NULL ORDER BY dist ASC LIMIT 10"
    );

    let mut group = c.benchmark_group("vector_cosine_384d_1000rows");
    group.sample_size(25);
    group.measurement_time(Duration::from_secs(3));
    group.throughput(Throughput::Elements(1));

    group.bench_function("top10_f32_blob_scan", |b| {
        b.to_async(&rt).iter(|| async {
            let rows = db
                .query_all_raw(Statement::from_sql_and_values(
                    DbBackend::Sqlite,
                    sql.clone(),
                    [query_vec.clone().into_sea_value()],
                ))
                .await
                .expect("vector query");
            assert_eq!(rows.len(), 10);
            std::hint::black_box(rows.len())
        });
    });

    group.finish();
}

criterion_group!(benches, bench_vector_cosine_384d);
criterion_main!(benches);
