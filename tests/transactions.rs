#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]

use std::time::{Duration, Instant};

use sea_orm::{ConnectionTrait, DbBackend, Statement, TransactionTrait};
use sea_orm_turso_driver::{
    ReadConsistency, TransactionBehavior, TursoConnectOptions, TursoDatabase,
};
use tempfile::TempDir;
use tokio::sync::oneshot;

async fn setup_kv_db(
    opts: TursoConnectOptions,
) -> (
    sea_orm::DatabaseConnection,
    sea_orm_turso_driver::TursoHandle,
) {
    let (db, handle) = TursoDatabase::connect_with_handle(opts)
        .await
        .expect("connect");
    db.execute_unprepared("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);")
        .await
        .expect("create kv");
    (db, handle)
}

async fn list_keys(db: &impl ConnectionTrait) -> Vec<String> {
    let rows = db
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT k FROM kv ORDER BY k ASC".to_string(),
        ))
        .await
        .expect("select keys");
    rows.into_iter()
        .map(|r| r.try_get::<String>("", "k").expect("k"))
        .collect()
}

#[tokio::test]
async fn nested_savepoint_drop_rolls_back_inner_while_outer_commits() {
    let (db, handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;

    let outer = db.begin().await.expect("outer begin");
    assert_eq!(handle.active_tx_depth(), 1);
    outer
        .execute_unprepared("INSERT INTO kv (k, v) VALUES ('outer_1', 'ok')")
        .await
        .expect("insert outer_1");

    {
        let inner = outer.begin().await.expect("inner begin");
        assert_eq!(handle.active_tx_depth(), 2);
        inner
            .execute_unprepared("INSERT INTO kv (k, v) VALUES ('inner_dropped', 'nope')")
            .await
            .expect("insert inner_dropped");
        // Drop inner WITHOUT commit or explicit rollback -> pending savepoint rollback!
    }

    // Next statement on outer MUST flush the dropped inner savepoint first.
    outer
        .execute_unprepared("INSERT INTO kv (k, v) VALUES ('outer_2', 'ok')")
        .await
        .expect("insert outer_2");
    outer.commit().await.expect("outer commit");
    assert_eq!(handle.active_tx_depth(), 0);
    assert_eq!(handle.take_last_tx_error(), None);

    assert_eq!(list_keys(&db).await, vec!["outer_1", "outer_2"]);
}

#[tokio::test]
async fn dropped_top_level_transaction_rolls_back_even_from_non_tokio_thread() {
    let (db, handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;

    let txn = db.begin().await.expect("begin");
    txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('uncommitted', 'no')")
        .await
        .expect("insert");

    // Drop the transaction on a plain OS thread without a Tokio runtime handle:
    // MUST NOT panic, and the next query on `db` must flush the rollback cleanly.
    std::thread::spawn(move || {
        drop(txn);
    })
    .join()
    .expect("non-tokio drop thread must not panic");

    assert_eq!(list_keys(&db).await, Vec::<String>::new());
    assert_eq!(handle.active_tx_depth(), 0);

    // Subsequent transaction succeeds cleanly.
    db.execute_unprepared("INSERT INTO kv (k, v) VALUES ('after_drop', 'yes')")
        .await
        .expect("insert after drop");
    assert_eq!(list_keys(&db).await, vec!["after_drop"]);
}

#[tokio::test]
async fn concurrent_non_tx_write_does_not_interleave_into_active_transaction() {
    let (db, _handle) =
        setup_kv_db(TursoConnectOptions::in_memory().tx_behavior(TransactionBehavior::Immediate))
            .await;

    let (tx_started_tx, tx_started_rx) = oneshot::channel();
    let (allow_rollback_tx, allow_rollback_rx) = oneshot::channel();

    let db_a = db.clone();
    let task_a = tokio::spawn(async move {
        let txn = db_a.begin().await.expect("task_a begin");
        txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('from_rolled_back_tx', 'no')")
            .await
            .expect("task_a insert");
        let _ = tx_started_tx.send(());
        let _ = allow_rollback_rx.await;
        txn.rollback().await.expect("task_a rollback");
    });

    tx_started_rx.await.expect("wait tx_a started");

    // Spawn Task B executing a non-transactional write while Task A's transaction is open.
    // Task B MUST wait until Task A rolls back, so Task B's write is NEVER swallowed by Task A's rollback!
    let db_b = db.clone();
    let task_b = tokio::spawn(async move {
        db_b.execute_unprepared("INSERT INTO kv (k, v) VALUES ('from_non_tx_b', 'yes')")
            .await
            .expect("task_b non-tx insert");
    });

    tokio::time::sleep(Duration::from_millis(40)).await;
    let _ = allow_rollback_tx.send(());

    task_a.await.expect("task_a join");
    task_b.await.expect("task_b join");

    assert_eq!(list_keys(&db).await, vec!["from_non_tx_b"]);
}

#[tokio::test]
async fn timed_out_begin_fails_fast_and_never_rolls_back_holders_transaction() {
    let (db, _handle) =
        setup_kv_db(TursoConnectOptions::in_memory().tx_acquire_timeout(Duration::from_millis(80)))
            .await;

    let (started_tx, started_rx) = oneshot::channel();
    let (commit_tx, commit_rx) = oneshot::channel();

    let db_holder = db.clone();
    let holder = tokio::spawn(async move {
        let txn = db_holder.begin().await.expect("holder begin");
        txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('holder_row', 'keep')")
            .await
            .expect("holder insert");
        let _ = started_tx.send(());
        let _ = commit_rx.await;
        txn.commit().await.expect("holder commit");
    });

    started_rx.await.expect("holder started");

    // Task B tries to begin() while holder owns the slot and times out after 80ms.
    let db_waiter = db.clone();
    let waiter = tokio::spawn(async move {
        let txn_b = db_waiter.begin().await.expect("proxy begin returns Ok");
        // Executing inside timed-out txn_b MUST return an error (NOT run autocommit!)
        let err = txn_b
            .execute_unprepared("INSERT INTO kv (k, v) VALUES ('must_not_autocommit', 'bad')")
            .await
            .expect_err("timed-out transaction must fail on first statement");
        assert!(
            err.to_string().contains("Timed out"),
            "unexpected error: {err}"
        );
        // Dropping txn_b MUST NOT roll back holder's active transaction!
        drop(txn_b);
    });

    waiter.await.expect("waiter join");
    let _ = commit_tx.send(());
    holder.await.expect("holder join");

    assert_eq!(list_keys(&db).await, vec!["holder_row"]);
}

#[tokio::test]
async fn checked_with_transaction_helper_commits_cleanly() {
    let (db, handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;
    let inserted_key = handle
        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
            txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('checked', 'ok')")
                .await?;
            Ok((txn, "checked".to_string()))
        })
        .await
        .expect("checked tx");
    assert_eq!(inserted_key, "checked");
    assert_eq!(list_keys(&db).await, vec!["checked"]);
}

#[tokio::test]
async fn cancelled_non_tx_writer_acquisition_does_not_starve_future_transactions() {
    let (db, handle) = setup_kv_db(
        TursoConnectOptions::in_memory().tx_acquire_timeout(Duration::from_millis(250)),
    )
    .await;

    // Launch two concurrent non-tx writes and cancel one aggressively via short timeout
    // to exercise NonTxOpGuard cancellation safety if dropped while waiting on writer_conn.
    let db_a = db.clone();
    let db_b = db.clone();
    let _ = tokio::join!(
        async move {
            let _ = tokio::time::timeout(
                Duration::from_micros(1),
                db_a.execute_unprepared("INSERT OR REPLACE INTO kv (k, v) VALUES ('a', '1')"),
            )
            .await;
        },
        async move {
            let _ = db_b
                .execute_unprepared("INSERT OR REPLACE INTO kv (k, v) VALUES ('b', '2')")
                .await;
        },
    );

    // Subsequent transaction must acquire immediately without deadlocking on leaked active_non_tx_ops.
    handle
        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
            txn.execute_unprepared(
                "INSERT OR REPLACE INTO kv (k, v) VALUES ('after_cancel', 'ok')",
            )
            .await?;
            Ok((txn, ()))
        })
        .await
        .expect("transaction must succeed after cancelled non-tx op");

    let keys = list_keys(&db).await;
    assert!(keys.contains(&"after_cancel".to_string()));
}

#[tokio::test]
async fn non_tokio_thread_drop_wakes_blocked_begin_immediately() {
    let (db, _handle) =
        setup_kv_db(TursoConnectOptions::in_memory().tx_acquire_timeout(Duration::from_secs(5)))
            .await;

    let txn = db.begin().await.expect("begin outer");
    txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('orphan', 'x')")
        .await
        .expect("insert orphan");

    // Start a blocked waiter on another Tokio task BEFORE dropping `txn` on a plain OS thread.
    let db_waiter = db.clone();
    let started = Instant::now();
    let waiter = tokio::spawn(async move {
        let t2 = db_waiter.begin().await.expect("waiter begin");
        t2.execute_unprepared("INSERT INTO kv (k, v) VALUES ('after_os_drop', 'ok')")
            .await
            .expect("insert after os drop");
        t2.commit().await.expect("commit after os drop");
    });

    tokio::time::sleep(Duration::from_millis(40)).await;

    // Drop the top-level transaction on a raw OS thread outside any Tokio runtime.
    let handle = std::thread::spawn(move || {
        drop(txn);
    });
    handle.join().expect("os thread drop");

    waiter.await.expect("waiter join");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "waiter should wake immediately instead of hitting 5s timeout, took {elapsed:?}"
    );
    assert_eq!(list_keys(&db).await, vec!["after_os_drop"]);
}

#[tokio::test]
async fn failed_begin_does_not_bypass_into_wal_read_pool() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("wal_failed_begin.db");
    let opts = TursoConnectOptions::new(format!("sqlite://{}", db_path.display()))
        .read_consistency(ReadConsistency::WalReadPool { max_readers: 2 })
        .tx_acquire_timeout(Duration::from_millis(80));
    let (db, _handle) = setup_kv_db(opts).await;

    db.execute_unprepared("INSERT INTO kv (k, v) VALUES ('seed', '1')")
        .await
        .expect("seed");

    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();

    let db_holder = db.clone();
    let holder = tokio::spawn(async move {
        let txn = db_holder.begin().await.expect("holder begin");
        txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('held', '2')")
            .await
            .expect("holder insert");
        let _ = started_tx.send(());
        let _ = release_rx.await;
        txn.commit().await.expect("holder commit");
    });

    started_rx.await.expect("holder started");

    let db_waiter = db.clone();
    let waiter = tokio::spawn(async move {
        let failed_txn = db_waiter.begin().await.expect("proxy begin");
        // Even a read-only SELECT MUST fail rather than silently routing to the WAL read pool!
        let err = failed_txn
            .query_all_raw(Statement::from_string(
                DbBackend::Sqlite,
                "SELECT k FROM kv".to_string(),
            ))
            .await
            .expect_err("failed begin must not read via WAL pool");
        assert!(
            err.to_string().contains("Timed out"),
            "unexpected error: {err}"
        );
        drop(failed_txn);
    });

    waiter.await.expect("waiter join");
    let _ = release_tx.send(());
    holder.await.expect("holder join");

    assert_eq!(list_keys(&db).await, vec!["held", "seed"]);
}

#[tokio::test]
async fn duration_max_acquire_timeout_does_not_panic() {
    let (db, handle) =
        setup_kv_db(TursoConnectOptions::in_memory().tx_acquire_timeout(Duration::MAX)).await;
    handle
        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
            txn.execute_unprepared("INSERT INTO kv (k, v) VALUES ('max_dur', 'ok')")
                .await?;
            Ok((txn, ()))
        })
        .await
        .expect("tx with Duration::MAX");
    assert_eq!(list_keys(&db).await, vec!["max_dur"]);
}

#[tokio::test]
async fn cancelling_waiting_begin_does_not_roll_back_holders_transaction() {
    let (db, _handle) =
        setup_kv_db(TursoConnectOptions::in_memory().tx_acquire_timeout(Duration::from_secs(5)))
            .await;

    let (started_tx, started_rx) = oneshot::channel::<()>();
    let (commit_tx, commit_rx) = oneshot::channel::<()>();

    // Task A starts a transaction and inserts a row, holding the slot open.
    let db_holder = db.clone();
    let holder = tokio::spawn(async move {
        let txn_a = db_holder.begin().await.expect("holder begin");
        txn_a
            .execute_unprepared("INSERT INTO kv (k, v) VALUES ('holder_safe', 'yes')")
            .await
            .expect("holder insert");
        let _ = started_tx.send(());
        let _ = commit_rx.await;
        txn_a.commit().await.expect("holder commit");
    });

    started_rx.await.expect("holder started");

    // Task B calls db.begin() while A holds the tx, and cancels the waiting future BEFORE
    // tx_acquire_timeout expires. Dropping Task B's uncommitted DatabaseTransaction MUST NOT
    // roll back Task A's active transaction!
    let db_waiter = db.clone();
    let waiter = tokio::spawn(async move {
        let res = tokio::time::timeout(Duration::from_millis(30), db_waiter.begin()).await;
        assert!(res.is_err(), "waiting begin should be cancelled by timeout");
    });
    waiter.await.expect("waiter join");

    let _ = commit_tx.send(());
    holder.await.expect("holder join");

    assert_eq!(list_keys(&db).await, vec!["holder_safe"]);
}

#[tokio::test]
async fn raw_manual_tx_control_sql_is_rejected_and_upsert_does_not_return_stale_rowid() {
    let (db, _handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;

    for raw_tx_sql in [
        "BEGIN",
        "BEGIN IMMEDIATE",
        "COMMIT",
        "ROLLBACK",
        "SAVEPOINT s1",
        "RELEASE SAVEPOINT s1",
    ] {
        let err = db
            .execute_unprepared(raw_tx_sql)
            .await
            .expect_err("manual tx-control SQL must be rejected");
        assert!(
            err.to_string().contains("Manual transaction-control SQL"),
            "unexpected error for {raw_tx_sql}: {err}"
        );
    }

    // Verify upsert (ON CONFLICT DO UPDATE) does not report a stale previous insert's rowid.
    db.execute_unprepared(
        "CREATE TABLE items_upsert (id INTEGER PRIMARY KEY AUTOINCREMENT, code TEXT UNIQUE NOT NULL, val TEXT NOT NULL)",
    )
    .await
    .expect("create items_upsert");

    let ins1 = db
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            "INSERT INTO items_upsert (code, val) VALUES ('k1', 'v1')".to_string(),
        ))
        .await
        .expect("insert 1");
    assert_eq!(ins1.last_insert_id(), 1);

    let ins2 = db
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            "INSERT INTO items_upsert (code, val) VALUES ('k2', 'v2')".to_string(),
        ))
        .await
        .expect("insert 2");
    assert_eq!(ins2.last_insert_id(), 2);

    // Upsert hits conflict on 'k1' and runs DO UPDATE; must NOT report stale last_insert_id 2!
    let upsert_update = db
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            "INSERT INTO items_upsert (code, val) VALUES ('k1', 'v1_updated') ON CONFLICT(code) DO UPDATE SET val = excluded.val".to_string(),
        ))
        .await
        .expect("upsert update");
    assert_eq!(upsert_update.rows_affected(), 1);
    assert_eq!(upsert_update.last_insert_id(), 0);

    // Upsert without conflict actually inserts a new row and reports its newly assigned rowid.
    let upsert_insert = db
        .execute_raw(Statement::from_string(
            DbBackend::Sqlite,
            "INSERT INTO items_upsert (code, val) VALUES ('k3', 'v3') ON CONFLICT(code) DO UPDATE SET val = excluded.val".to_string(),
        ))
        .await
        .expect("upsert insert");
    assert_eq!(upsert_insert.rows_affected(), 1);
    let k3_row = db
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT id FROM items_upsert WHERE code = 'k3'".to_string(),
        ))
        .await
        .expect("select k3")
        .expect("k3 exists");
    let actual_k3_id: i32 = k3_row.try_get("", "id").expect("k3 id");
    assert_eq!(upsert_insert.last_insert_id(), actual_k3_id as u64);
}

#[tokio::test]
async fn multi_statement_with_params_and_multi_statement_query_are_rejected() {
    let (db, _handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;

    let exec_err = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO kv (k, v) VALUES (?1, 'a'); INSERT INTO kv (k, v) VALUES ('b', '2')",
            ["k1".into()],
        ))
        .await
        .expect_err("multi-statement execute with params must fail");
    assert!(
        exec_err
            .to_string()
            .contains("Multi-statement SQL with bound parameters"),
        "unexpected error: {exec_err}"
    );

    let query_err = db
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT 1; SELECT 2".to_string(),
        ))
        .await
        .expect_err("multi-statement query must fail");
    assert!(
        query_err
            .to_string()
            .contains("Multi-statement SQL is not supported in query"),
        "unexpected error: {query_err}"
    );
}

#[tokio::test]
async fn cancelled_nested_begin_still_commits_outer_transaction_cleanly() {
    let (db, handle) = setup_kv_db(TursoConnectOptions::in_memory()).await;

    let outer = db.begin().await.expect("outer begin");
    outer
        .execute_unprepared("INSERT INTO kv (k, v) VALUES ('outer_ok', '1')")
        .await
        .expect("outer insert");

    // Attempt a nested begin wrapped in an immediately-expiring timeout; whether it finishes
    // or gets cancelled mid-flight, outer commit MUST still persist 'outer_ok' and release depth.
    if let Ok(Ok(inner)) = tokio::time::timeout(Duration::from_nanos(1), outer.begin()).await {
        drop(inner);
    }

    outer.commit().await.expect("outer commit");
    assert_eq!(handle.active_tx_depth(), 0);
    assert_eq!(list_keys(&db).await, vec!["outer_ok"]);
}

#[tokio::test]
async fn wal_read_pool_in_tx_reads_stay_on_writer_and_routing_preserves_metadata() {
    use sea_orm_turso_driver::ReadConsistency;

    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("routing.db");
    let opts = TursoConnectOptions::from(&db_path)
        .read_consistency(ReadConsistency::WalReadPool { max_readers: 4 });
    let (db, handle) = TursoDatabase::connect_with_handle(opts)
        .await
        .expect("connect file wal");

    db.execute_unprepared(
        "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE);
         CREATE TABLE audit_log (msg TEXT NOT NULL);",
    )
    .await
    .expect("create schema");

    // Pre-seed 3 rows in `audit_log` so `audit_log` rowids (4, 5, ...) are strictly distinct
    // from `items` rowids (1, 2, ...), ensuring trigger inserts cannot mask rowid pollution.
    db.execute_unprepared(
        "INSERT INTO audit_log (msg) VALUES ('seed-1');
         INSERT INTO audit_log (msg) VALUES ('seed-2');
         INSERT INTO audit_log (msg) VALUES ('seed-3');",
    )
    .await
    .expect("seed audit_log");

    // Single-statement CREATE TRIGGER with nested CASE..END must execute cleanly (not rejected as manual tx).
    db.execute_unprepared(
        "CREATE TRIGGER items_audit AFTER INSERT ON items
         BEGIN
             INSERT INTO audit_log (msg)
             VALUES (CASE WHEN NEW.name = 'vip' THEN 'vip' ELSE 'std' END);
         END;",
    )
    .await
    .expect("create trigger with nested case");

    // Single INSERT preserves exact rows_affected and last_insert_id (1, NOT audit_log rowid 4).
    let ins = db
        .execute_raw(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO items (name) VALUES (?1)",
            ["vip".into()],
        ))
        .await
        .expect("insert vip");
    assert_eq!(ins.rows_affected(), 1);
    assert_eq!(ins.last_insert_id(), 1);

    // Manual tx control MUST be rejected before param conversion / routing.
    let manual_tx = db
        .query_all_raw(Statement::from_string(
            DbBackend::Sqlite,
            "BEGIN IMMEDIATE".to_string(),
        ))
        .await
        .expect_err("manual BEGIN must be rejected");
    assert!(manual_tx.to_string().contains("Manual transaction-control"));

    // Inside a transaction on a WalReadPool connection, SELECT must stay on the writer
    // so uncommitted writes are immediately visible (never routed to a WAL reader).
    let seen_inside_tx = handle
        .with_transaction::<_, sea_orm::DbErr, _, _>(|txn| async move {
            txn.execute_raw(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO items (name) VALUES (?1)",
                ["uncommitted".into()],
            ))
            .await?;

            let rows = txn
                .query_all_raw(Statement::from_string(
                    DbBackend::Sqlite,
                    "SELECT name FROM items ORDER BY id ASC".to_string(),
                ))
                .await?;
            let names: Vec<String> = rows
                .into_iter()
                .map(|r| r.try_get::<String>("", "name").expect("name"))
                .collect();
            Ok((txn, names))
        })
        .await
        .expect("tx commit");
    assert_eq!(seen_inside_tx, vec!["vip", "uncommitted"]);

    // After commit, WAL readers also observe both trigger rows (3 seeded + 2 triggered = 5).
    let audit = db
        .query_one_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT COUNT(*) AS cnt FROM audit_log".to_string(),
        ))
        .await
        .expect("query audit")
        .expect("audit row");
    assert_eq!(audit.try_get::<i64>("", "cnt").expect("cnt"), 5);
}
