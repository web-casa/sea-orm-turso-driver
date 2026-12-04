#![cfg(all(feature = "with-chrono", feature = "with-uuid", feature = "with-json"))]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test helpers"
)]

use chrono::{NaiveDateTime, TimeZone, Utc};
use futures_util::StreamExt;
use sea_orm::entity::prelude::*;
use sea_orm::{
    ConnectionTrait, DbBackend, DbErr, PaginatorTrait, QueryOrder, Set, Statement, StreamTrait,
};
use sea_orm_turso_driver::{ColumnValueKind, ReadConsistency, TursoConnectOptions, TursoDatabase};
use tempfile::TempDir;
use uuid::Uuid;

mod item {
    use chrono::{DateTime, NaiveDateTime, Utc};
    use sea_orm::entity::prelude::*;
    use uuid::Uuid;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "items")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i32,
        pub external_id: Uuid,
        pub name: String,
        pub active: bool,
        pub big_counter: i64,
        pub score: Option<f64>,
        pub payload: Option<Vec<u8>>,
        pub meta: Option<serde_json::Value>,
        pub naive_ts: NaiveDateTime,
        pub created_at: DateTime<Utc>,
        pub deleted_at: Option<DateTime<Utc>>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

async fn create_items_table(db: &DatabaseConnection) {
    // Use `BIGINT` for `big_counter` OR register a `column_type_hint("big_counter", BigInt)`.
    // Here we test `sea-query` exact SQLite DDL column types (`integer`, `boolean`, `double`,
    // `uuid_text`, `json_text`, `datetime_text`, `timestamp_with_timezone_text`, `blob`).
    db.execute_unprepared(
        r#"
        CREATE TABLE items (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            external_id uuid_text NOT NULL,
            name varchar NOT NULL,
            active boolean NOT NULL,
            big_counter integer NOT NULL,
            score double NULL,
            payload blob NULL,
            meta json_text NULL,
            naive_ts datetime_text NOT NULL,
            created_at timestamp_with_timezone_text NOT NULL,
            deleted_at timestamp_with_timezone_text NULL
        );
        "#,
    )
    .await
    .expect("create items table");
}

#[tokio::test]
async fn full_entity_crud_types_options_paginator_and_stream_contract() {
    let opts =
        TursoConnectOptions::in_memory().column_type_hint("big_counter", ColumnValueKind::BigInt);
    let db = TursoDatabase::connect(opts).await.expect("connect");
    db.ping().await.expect("ping");
    create_items_table(&db).await;

    let ext_id = Uuid::new_v4();
    let now = Utc.with_ymd_and_hms(2026, 12, 4, 10, 30, 0).unwrap();
    let naive = NaiveDateTime::parse_from_str("2026-12-04 10:30:00", "%Y-%m-%d %H:%M:%S").unwrap();

    // Insert with RETURNING (sqlite-use-returning-for-3_35 enabled in dev-dependencies)
    let inserted = item::ActiveModel {
        external_id: Set(ext_id),
        name: Set("alpha".to_string()),
        active: Set(true),
        big_counter: Set(42),
        score: Set(Some(0.0)), // Also verified against integer-affinity `0` below
        payload: Set(Some(vec![1, 2, 3, 255])),
        meta: Set(Some(serde_json::json!({"tier": "pro", "retries": 3}))),
        naive_ts: Set(naive),
        created_at: Set(now),
        deleted_at: Set(None),
        ..Default::default()
    }
    .insert(&db)
    .await
    .expect("insert alpha");

    assert_eq!(inserted.id, 1);
    assert_eq!(inserted.external_id, ext_id);
    assert!(inserted.active);
    assert_eq!(inserted.big_counter, 42);
    assert_eq!(inserted.score, Some(0.0));
    assert_eq!(inserted.payload, Some(vec![1, 2, 3, 255]));
    assert_eq!(
        inserted.meta,
        Some(serde_json::json!({"tier": "pro", "retries": 3}))
    );
    assert_eq!(inserted.naive_ts, naive);
    assert_eq!(inserted.created_at, now);
    assert_eq!(inserted.deleted_at, None);

    // Insert a second row via raw SQL storing an INTEGER `0` into the `double` column `score`
    // to prove `Option<f64>` decodes as `Some(0.0)` and is NOT silently swallowed as `None`!
    let ext_id2 = Uuid::new_v4();
    db.execute_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO items (external_id, name, active, big_counter, score, payload, meta, naive_ts, created_at, deleted_at)
         VALUES (?1, 'beta', 0, 9000000000000, 0, NULL, NULL, '2026-12-04 11:00:00', '2026-12-04T11:00:00Z', '2026-12-04T12:00:00Z')",
        [ext_id2.hyphenated().to_string().into()],
    ))
    .await
    .expect("raw insert beta");

    let beta = item::Entity::find_by_id(2)
        .one(&db)
        .await
        .expect("find beta")
        .expect("beta exists");
    assert_eq!(beta.name, "beta");
    assert!(!beta.active);
    assert_eq!(beta.big_counter, 9_000_000_000_000);
    assert_eq!(beta.score, Some(0.0));
    assert_eq!(beta.payload, None);
    assert_eq!(beta.meta, None);
    assert!(beta.deleted_at.is_some());

    // Update
    let mut am: item::ActiveModel = inserted.into();
    am.name = Set("alpha-updated".to_string());
    am.score = Set(Some(98.5));
    let updated = am.update(&db).await.expect("update alpha");
    assert_eq!(updated.name, "alpha-updated");
    assert_eq!(updated.score, Some(98.5));

    // Paginator::count() & fetch_page()
    let paginator = item::Entity::find()
        .order_by_asc(item::Column::Id)
        .paginate(&db, 1);
    assert_eq!(paginator.num_items().await.expect("count"), 2);
    assert_eq!(paginator.num_pages().await.expect("pages"), 2);
    let page0 = paginator.fetch_page(0).await.expect("page 0");
    assert_eq!(page0.len(), 1);
    assert_eq!(page0[0].name, "alpha-updated");

    // Upstream ProxyDatabaseTrait QueryStream contract: stream yields BackendNotSupported when polled
    let mut stream = db
        .stream_raw(Statement::from_string(
            DbBackend::Sqlite,
            "SELECT id FROM items".to_string(),
        ))
        .await
        .expect("stream handle");
    assert!(matches!(
        stream.next().await,
        Some(Err(DbErr::BackendNotSupported { .. }))
    ));

    // Delete
    let del_res = item::Entity::delete_by_id(2)
        .exec(&db)
        .await
        .expect("delete");
    assert_eq!(del_res.rows_affected, 1);
    assert_eq!(
        item::Entity::find().count(&db).await.expect("count after"),
        1
    );
}

#[tokio::test]
async fn file_backed_wal_read_pool_serves_reads_and_persists_across_reopen() {
    let dir = TempDir::new().expect("tempdir");
    let db_path = dir.path().join("nested/app.db");

    {
        let opts = TursoConnectOptions::from(db_path.as_path())
            .read_consistency(ReadConsistency::WalReadPool { max_readers: 2 })
            .column_type_hint("big_counter", ColumnValueKind::BigInt);
        let db = TursoDatabase::connect(opts).await.expect("open file db");
        create_items_table(&db).await;

        let now = Utc.with_ymd_and_hms(2026, 12, 4, 8, 0, 0).unwrap();
        let naive =
            NaiveDateTime::parse_from_str("2026-12-04 08:00:00", "%Y-%m-%d %H:%M:%S").unwrap();
        item::ActiveModel {
            external_id: Set(Uuid::new_v4()),
            name: Set("persisted".to_string()),
            active: Set(true),
            big_counter: Set(777),
            score: Set(Some(12.5)),
            payload: Set(None),
            meta: Set(None),
            naive_ts: Set(naive),
            created_at: Set(now),
            deleted_at: Set(None),
            ..Default::default()
        }
        .insert(&db)
        .await
        .expect("insert");

        let count = item::Entity::find()
            .count(&db)
            .await
            .expect("wal read count");
        assert_eq!(count, 1);
    }

    // Reopen and verify persistence
    let opts = TursoConnectOptions::from(db_path.as_path())
        .column_type_hint("big_counter", ColumnValueKind::BigInt);
    let db2 = TursoDatabase::connect(opts).await.expect("reopen");
    let rows = item::Entity::find()
        .all(&db2)
        .await
        .expect("read after reopen");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "persisted");
    assert_eq!(rows[0].big_counter, 777);
}

#[tokio::test]
async fn classify_sql_err_handles_live_turso_constraints() {
    use sea_orm::{DatabaseBackend, SqlErr, Statement};
    use sea_orm_turso_driver::classify_sql_err;

    let db = TursoDatabase::connect(TursoConnectOptions::in_memory().foreign_keys(true))
        .await
        .expect("connect");

    db.execute_unprepared(
        "CREATE TABLE parents (
            id INTEGER PRIMARY KEY,
            email TEXT NOT NULL UNIQUE,
            score INTEGER NOT NULL CHECK (score >= 0)
        );
        CREATE TABLE children (
            id INTEGER PRIMARY KEY,
            parent_id INTEGER NOT NULL REFERENCES parents(id)
        );",
    )
    .await
    .expect("create schema");

    db.execute_unprepared("INSERT INTO parents (id, email, score) VALUES (1, 'a@example.com', 10)")
        .await
        .expect("seed parent");

    // 1. UNIQUE via execute
    let uniq_exec = db
        .execute_unprepared("INSERT INTO parents (id, email, score) VALUES (2, 'a@example.com', 5)")
        .await
        .expect_err("duplicate email must fail");
    assert!(
        matches!(
            classify_sql_err(&uniq_exec),
            Some(SqlErr::UniqueConstraintViolation(_))
        ),
        "expected UniqueConstraintViolation, got: {uniq_exec}"
    );

    // 2. UNIQUE via RETURNING query path
    let uniq_returning = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Sqlite,
            "INSERT INTO parents (id, email, score) VALUES (3, 'a@example.com', 5) RETURNING id",
        ))
        .await
        .expect_err("duplicate email RETURNING must fail");
    assert!(
        matches!(
            classify_sql_err(&uniq_returning),
            Some(SqlErr::UniqueConstraintViolation(_))
        ),
        "expected UniqueConstraintViolation on RETURNING, got: {uniq_returning}"
    );

    // 3. PRIMARY KEY violation
    let pk_err = db
        .execute_unprepared("INSERT INTO parents (id, email, score) VALUES (1, 'b@example.com', 5)")
        .await
        .expect_err("duplicate pk must fail");
    assert!(
        matches!(
            classify_sql_err(&pk_err),
            Some(SqlErr::UniqueConstraintViolation(_))
        ),
        "expected UniqueConstraintViolation on PK, got: {pk_err}"
    );

    // 4. FOREIGN KEY violation
    let fk_err = db
        .execute_unprepared("INSERT INTO children (id, parent_id) VALUES (1, 999)")
        .await
        .expect_err("missing parent fk must fail");
    assert!(
        matches!(
            classify_sql_err(&fk_err),
            Some(SqlErr::ForeignKeyConstraintViolation(_))
        ),
        "expected ForeignKeyConstraintViolation, got: {fk_err}"
    );

    // 5. NOT NULL and CHECK must return None (not misclassified as unique/fk)
    let not_null_err = db
        .execute_unprepared("INSERT INTO parents (id, email, score) VALUES (4, NULL, 5)")
        .await
        .expect_err("null email must fail");
    assert!(classify_sql_err(&not_null_err).is_none());

    let check_err = db
        .execute_unprepared(
            "INSERT INTO parents (id, email, score) VALUES (5, 'c@example.com', -1)",
        )
        .await
        .expect_err("negative score must fail");
    assert!(classify_sql_err(&check_err).is_none());

    // 6. Multi-statement execute_batch hitting UNIQUE constraint
    let batch_err = db
        .execute_unprepared(
            "INSERT INTO parents (id, email, score) VALUES (10, 'batch1@example.com', 1);
             INSERT INTO parents (id, email, score) VALUES (11, 'a@example.com', 1);",
        )
        .await
        .expect_err("batch duplicate email must fail");
    assert!(
        matches!(
            classify_sql_err(&batch_err),
            Some(SqlErr::UniqueConstraintViolation(_))
        ),
        "expected UniqueConstraintViolation on batch execute, got: {batch_err}"
    );

    // 7. Custom trigger RAISE(ABORT, ...) must NOT be misclassified as Unique/FK
    db.execute_unprepared(
        "CREATE TRIGGER block_reserved_email BEFORE INSERT ON parents
         WHEN NEW.email = 'forbidden@example.com'
         BEGIN
             SELECT RAISE(ABORT, 'custom domain policy rejected email');
         END;",
    )
    .await
    .expect("create trigger");
    let trigger_err = db
        .execute_unprepared(
            "INSERT INTO parents (id, email, score) VALUES (12, 'forbidden@example.com', 5)",
        )
        .await
        .expect_err("trigger policy must abort");
    assert!(
        classify_sql_err(&trigger_err).is_none(),
        "custom trigger RAISE must return None, got: {trigger_err}"
    );
}
