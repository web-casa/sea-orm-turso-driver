# sea-orm-turso-driver

An embedded, pure-Rust **Turso (Limbo)** driver for **Sea-ORM `2.0`**, built on `sea_orm::ProxyDatabaseTrait` with **zero `[patch.crates-io]`**, **zero `libsqlite3-sys`**, **zero `mimalloc` global-allocator hijack**, and **zero `sqlx` / `rustls`** in default features.

Maintained by the [**Web.Casa**](https://web.casa) community under the **MIT License**.

## Features

- **Drop-in `sea_orm::DatabaseConnection`**: Connect in one line via `TursoDatabase::connect(...)` and use `DeriveEntityModel`, `ActiveModel`, `INSERT/UPDATE ... RETURNING`, `Paginator`, and `sea-orm-migration 2.0`.
- **Clean dependency tree**: `turso` is imported with `default-features = false` (no `mimalloc` `#[global_allocator]` conflict, no C99 `simsimd` build by default) and `sea-orm` enables only `proxy`.
- **Exact `sea-query 1.0` SQLite DDL type decoding**: Maps `datetime_text`, `timestamp_with_timezone_text`, `json_text`, `uuid_text`, `real_decimal`, `real(p, s)`, `varbinary_blob`, `enum_text`, `F32_BLOB(N)`, and includes built-in `seaql_migrations.applied_at -> i64` support plus per-column `ColumnValueKind` hints.
- **Safe transaction & concurrency state machine**:
  - Nested `SAVEPOINT` transactions with deferred `Drop` rollback (`pending_savepoint_rollbacks`).
  - Generation-tagged top-level `Drop` rollback (safe even when dropped outside a Tokio runtime).
  - Non-transactional writes wait for active transactions to finish so unrelated writes never interleave into an open transaction.
  - Optional WAL read pool (`ReadConsistency::WalReadPool`) with a strict lexical read-only whitelist (so `INSERT/UPDATE/DELETE ... RETURNING` always routes to the writer).
- **Turso native `F32_BLOB(N)` vector helpers** (`vector` feature, enabled by default): `VectorF32` validation (`NaN`/`Inf`/dimension guards), L2 normalization, zero-overhead binary blob binding (`into_sea_value()`), `vector32(...)` literal formatting, validated `vector_distance_cos` / `vector_distance_l2` SQL builders, and hybrid scoring.
- **Zero-`sqlx` schema introspection** (`schema::{has_table, has_column, has_index}`): Works in `sea-orm-migration` without pulling in `sqlx-sqlite` (and built-in boolean decoding for `sea-schema`'s `sqlite_master` / `pragma_table_info` probe queries).
- **Constraint error classification (`classify_sql_err`)**: Best-effort mapping of Turso `UNIQUE` / `PRIMARY KEY` / `FOREIGN KEY` errors into `sea_orm::SqlErr`, compensating for upstream `DbErr::sql_err()` returning `None` on `ProxyDatabaseTrait`.

## Quick Start

```toml
[dependencies]
sea-orm = { version = "2.0", default-features = false, features = ["proxy", "macros"] }
sea-orm-turso-driver = "0.1"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

```rust,no_run
use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let db = TursoDatabase::connect(TursoConnectOptions::new("sqlite:///tmp/app.db")).await?;
    db.ping().await?;
    Ok(())
}
```

### Checked Transactions (`TursoHandle` — Recommended)

Because `sea_orm::ProxyDatabaseTrait::begin(&self)` / `commit(&self)` / `rollback(&self)` return `()`, raw `db.begin()` and `txn.commit()` cannot return `BEGIN`/`COMMIT`-phase database errors directly. Always prefer `connect_with_handle` + `handle.with_transaction(...)` for production transactions so lifecycle failures are guaranteed to surface as `Result::Err`:

```rust,no_run
use sea_orm::ConnectionTrait;
use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};

# async fn demo() -> Result<(), sea_orm::DbErr> {
let (db, handle) = TursoDatabase::connect_with_handle(TursoConnectOptions::in_memory()).await?;
handle
    .with_transaction(|txn| async move {
        txn.execute_unprepared("CREATE TABLE kv (k TEXT PRIMARY KEY)").await?;
        Ok((txn, ()))
    })
    .await?;
# Ok(())
# }
```

### Turso `F32_BLOB(N)` Vector Search

```rust,no_run
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use sea_orm_turso_driver::{
    cosine_distance_to_similarity, vector_distance_cos_sql, TursoConnectOptions, TursoDatabase,
    VectorF32,
};

# async fn demo() -> Result<(), Box<dyn std::error::Error>> {
let db = TursoDatabase::connect(TursoConnectOptions::in_memory()).await?;
let query = VectorF32::with_dim(vec![1.0, 0.0, 0.0], 3)?.into_normalized()?;
let dist_expr = vector_distance_cos_sql("embedding", 1)?;
let sql = format!(
    "SELECT id, {dist_expr} AS dist FROM docs WHERE embedding IS NOT NULL ORDER BY dist ASC LIMIT 5"
);
let rows = db
    .query_all_raw(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        [query.into_sea_value()],
    ))
    .await?;
for row in rows {
    let dist: f64 = row.try_get("", "dist")?;
    println!("similarity = {:.4}", cosine_distance_to_similarity(dist));
}
# Ok(())
# }
```

> **Note**: In Turso, `vector_distance_cos(NULL, ?)` raises a `ConversionError` instead of returning `NULL`. Always filter nullable vector columns with `WHERE <col> IS NOT NULL`.

## Feature Flags

| Feature | Default | Description |
| :--- | :---: | :--- |
| `vector` | Yes | `VectorF32`, `F32_BLOB(N)` binary/literal helpers, `vector_distance_cos`/`l2` SQL helpers, hybrid scoring |
| `with-chrono` | Yes | `chrono` `NaiveDate` / `NaiveTime` / `NaiveDateTime` / `DateTime<Utc/Local/FixedOffset>` support |
| `with-json` | Yes | `serde_json::Value` support (`json_text` / `jsonb_text` / `json`) |
| `with-uuid` | Yes | `uuid::Uuid` support (`uuid_text` / `uuid`, text or 16-byte blob) |
| `with-time` | No | `time` crate `Date` / `Time` / `PrimitiveDateTime` / `OffsetDateTime` support |
| `with-rust_decimal` | No | `rust_decimal::Decimal` support (`real_decimal` / `real(p, s)` / `decimal`) |
| `fts` | No | Enables `turso/fts` full-text search extension *(excluded from default docs.rs builds)* |
| `simd` | No | Enables `turso/simd` vector SIMD acceleration (compiles C99 `simsimd`; *excluded from default docs.rs builds*) |

## Benchmarks

Reproducible `criterion` benchmarks are included under `benches/` (exercising only the public driver API):

```sh
cargo bench --bench turso_driver
cargo bench --bench turso_vector --features vector
```

Single-host reference results on Linux `x86_64` (`rustc 1.96.0`, `sea-orm 2.0.4`, `turso 0.9.0-pre.8`, release profile, default features without `simd`; each read arm runs on its own isolated WAL database file and write arms reset their table between iterations):

| Workload | Mode / Setup | Point Estimate (Slope) | Throughput |
| :--- | :--- | :---: | :---: |
| Point lookup (1,000-row WAL file DB, sequential) | `StrictSingleConnection` | `9.8 µs` | `~102.3k ops/s` |
| Point lookup (1,000-row WAL file DB, sequential) | `WalReadPool { max_readers: 4 }` | `9.9 µs` | `~101.4k ops/s` |
| Point lookup (1,000-row WAL file DB, 8 concurrent tasks) | `StrictSingleConnection` | `127.7 µs / 8` | `~62.7k ops/s` |
| Point lookup (1,000-row WAL file DB, 8 concurrent tasks) | `WalReadPool { max_readers: 4 }` | `89.1 µs / 8` | `~89.8k ops/s` (`+43%`) |
| `INSERT ... RETURNING id` (in-memory, 50 auto-commit ops) | Writer connection | `719.0 µs / 50` | `~69.5k rows/s` |
| `with_transaction` 100-row batch insert (in-memory) | Writer connection | `851.0 µs / 100` | `~117.5k rows/s` |
| `F32_BLOB(384)` cosine Top-10 scan (1,000 vectors) | Pure-Rust `vector` | `496.1 µs` | `~2.0k queries/s` |

## Known Limitations (Upstream `ProxyDatabaseTrait` Boundaries)

This crate is built on Sea-ORM `2.0`'s public `ProxyDatabaseTrait` so it works with stock `sea-orm` without patching. The following upstream boundaries apply:

1. **No `QueryStream` / `TransactionStream`**: Sea-ORM's `InnerConnection::Proxy` returns `DbErr::BackendNotSupported`. Use `Paginator` (`paginate(...)`) instead.
2. **Upstream `sea-orm 2.0.4` `proxy` + `sqlx-*` feature conflict**: In `sea-orm 2.0.4`, enabling `sea-orm/proxy` together with any `sea-orm/sqlx-{sqlite,postgres,mysql}` feature in the same Cargo workspace fails to compile inside `sea-orm`'s `src/driver/sqlx_*.rs` due to stale `.map(Box::new)` calls under `#[cfg(feature = "proxy")]`. Disable `sqlx-*` features across your workspace when using `sea-orm-turso-driver` until upstream releases a fix.
3. **`sea-orm-migration` `fresh()` & `SchemaManager::has_*`**: Upstream gates `Migrator::fresh()` and `SchemaManager::has_table/has_column/has_index` behind `#[cfg(feature = "sqlx-sqlite")]`. Use `Migrator::up/down/refresh/reset/status` together with `sea_orm_turso_driver::schema::{has_table, has_column, has_index}`.
4. **`DbErr::sql_err()` returns `None` on `Proxy`**: Upstream `DbErr::sql_err()` inspects only `RuntimeErr::SqlxError` and `RuntimeErr::Rusqlite`. Use `sea_orm_turso_driver::classify_sql_err(&err)` for best-effort `UniqueConstraintViolation` / `ForeignKeyConstraintViolation` classification (`NOT NULL` and `CHECK` return `None`, matching `sea_orm::SqlErr`'s two variants; note that a trigger raising a canonical message like `RAISE(ABORT, 'UNIQUE constraint failed: ...')` cannot be distinguished from a real constraint error until Turso exposes structured extended error codes).
5. **Strict `ProxyRow` typing & `Option<T>`**:
   - Under default `sea-query` features (without `option-sqlite-exact-column-type`), `sea-query` emits `"integer"` for `i32`, `i64`, `u32`, and `u64`, `"smallint"` for `i16` and `u16`, `"tinyint"` for `i8` and `u8`, and `"timestamp_with_timezone_text"` for `DateTime<Utc>`, `DateTime<FixedOffset>`, `DateTime<Local>`, and `OffsetDateTime`. When mixing types that share the same SQLite DDL name, either use distinct DDL types (e.g. `BIGINT`, `DECIMAL(10, 2)`) or configure `TursoConnectOptions::integer_mapping(...)`, `timestamp_tz_mapping(...)`, or `column_type_hint(...)` (for example `column_type_hint("port", ColumnValueKind::SmallUnsigned)` for `u16` on default `smallint` columns).
   - Upstream `QueryResultRow::Proxy` maps `ProxyRow::try_get` errors to `TryGetError::Null`, meaning a type mismatch on an `Option<T>` field decodes as `Ok(None)` rather than an error. Always test non-null `Option<T>` round-trips.
   - `ProxyRow.values` is a `BTreeMap<String, Value>` (alphabetical key order). Prefer named `FromQueryResult` structs and explicit `AS` aliases over positional `into_tuple::<(...)>()` when column names are not already in alphabetical order.
6. **Transaction task affinity & lifecycle checking**:
   - A `DatabaseTransaction` is bound to the Tokio task that started it (`tokio::task::try_id()`). Do not move an open `DatabaseTransaction` across `tokio::spawn`, and avoid opening two independent top-level transactions concurrently within the same task via `tokio::join!`.
   - Prefer `TursoHandle::with_transaction(...)` over raw `db.begin()` / `txn.commit()` because `ProxyDatabaseTrait::commit` returns `()`.
   - For `INSERT ... ON CONFLICT DO UPDATE` upserts without `RETURNING`, `last_insert_id()` relies on observing a changed SQLite `last_insert_rowid()`; if a newly inserted row reuses the exact rowid of the immediately preceding insert after deletion, prefer `RETURNING id` (Sea-ORM's `sqlite-use-returning-for-3_35` feature).
7. **MSRV**: Rust `1.94+` (required by upstream `sea-orm 2.0.4`).

## Roadmap

Once the driver and vector layer stabilize across real-world workloads, we plan to propose a first-class native `turso` backend directly upstream to `SeaQL/sea-orm` to lift all `ProxyDatabaseTrait` limitations (`QueryStream`, zero-copy row decoding, independent per-transaction handles).

## License

[MIT](./LICENSE) © [Web.Casa](https://web.casa) Contributors

## Sponsors

Sponsored by [aat.ee](https://aat.ee) and [hicyou.com](https://hicyou.com).
