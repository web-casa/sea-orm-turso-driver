# Changelog

## 0.1.4 (2026-12-07)

- **Rust `1.100+` Clippy compatibility**:
  - Updated `VectorF32::from_f32_blob` in `src/vector.rs` to use `slice::as_chunks::<4>()` instead of `chunks_exact(4)` to satisfy `clippy::chunks_exact_to_as_chunks`.
- **Documentation**:
  - Linked `Web.Casa` to `https://web.casa` and added the `Sponsors` section in `README.md`.

## 0.1.3 (2026-12-07)

- **Single-tokenization SQL classification (`TokenizedSql`)**:
  - Refactored `src/sql.rs` and `src/driver.rs` so each `query()` / `execute()` call lexically tokenizes SQL once into `TokenizedSql`, caches `has_multiple_statements`, short-circuits `is_sqlite_schema_probe` on its fixed 7-token prefix, and avoids redundant `is_insert` / `Vec<&str>` scans.
  - Added edge-case classification tests (`CREATE TEMP TRIGGER` with nested `CASE ... END`, escaped/unclosed literals, empty/semicolon-only inputs), deterministic WAL reader-pool dispatch tests, and end-to-end WAL transaction-isolation / trigger rowid integration tests.
- **Public API `criterion` benchmarks**:
  - Added `benches/turso_driver.rs` (isolated-file sequential and 8-way concurrent point lookups on `StrictSingleConnection` vs `WalReadPool`, bounded `INSERT ... RETURNING` auto-commit writes, and bounded 100-row `with_transaction` batch writes) and `benches/turso_vector.rs` (384-dim `F32_BLOB` cosine top-10 search, gated on `required-features = ["vector"]`).
- **crates.io & docs.rs release readiness**:
  - Added `documentation`, `exclude = [".github/"]`, and pure-Rust `[package.metadata.docs.rs]` configuration (excluding optional C99 `simd` and `fts` extensions from docs.rs builds).
  - Upgraded `.github/workflows/ci.yml` and added `.github/workflows/release.yml` (OIDC Trusted Publishing with SHA-pinned GitHub Actions, `concurrency` guard, strict `200`/`404`/fail-fast idempotency lookup, full feature matrix, `cargo doc -D warnings`, `cargo bench --no-run`, and `cargo publish --dry-run`).

## 0.1.2 (2026-12-05)

- **Added `classify_sql_err(&DbErr) -> Option<SqlErr>`**:
  - Best-effort classification of Turso `UNIQUE`, `PRIMARY KEY`, and `FOREIGN KEY` constraint failures into `sea_orm::SqlErr` (delegating to `DbErr::sql_err()` first, and handling query, execute, `execute_batch`, and `COMMIT` transaction wrappers with strict canonical delimiter checks).
- **Built-in `sea-schema` SQLite probe boolean decoding**:
  - Automatically decodes `0`/`1` results from `sea-schema`'s `SELECT COUNT(*) > 0 AS "has_table" | "has_column" | "has_index"` catalog probe queries as `Value::Bool`, while rejecting compound queries, CTEs, `JOIN`s, implicit comma joins, and non-`0`/`1` values.
  - Tightened the built-in `seaql_migrations.applied_at -> BigInt` hint so it never coerces declared non-integer columns or typeless non-integer expressions.
- **Connection options ergonomics & path safety**:
  - Implemented `From<&String>` and `From<&PathBuf>` for `TursoConnectOptions`.
  - Validated UTF-8 paths strictly in `resolve_target()` / `TursoDatabase::connect()` (removing lossy path conversion) and normalized `PathBuf::from(":memory:")` to `DatabaseTarget::InMemory`.
- **Metadata & documentation**:
  - Removed redundant `homepage` field from `Cargo.toml` for Rust `1.100+` lint cleanliness.
  - Documented upstream `sea-orm 2.0.4` `proxy + sqlx-*` feature conflict, `smallint`/`u16` column type hints, `ProxyRow` `BTreeMap` key ordering, and `classify_sql_err` scope in `README.md`.

## 0.1.1 (2026-12-04)

- **Hardened URL/path parsing (`TursoConnectOptions::resolve_target`)**:
  - Explicitly reject remote URL schemes and host-like authorities (`libsql://`, `https://`, `wss://`, `turso://*.turso.io`, `user@host`, etc.) instead of silently opening a local file.
  - Treat only `:memory:` and `?mode=memory` as in-memory databases (a bare filename `memory` now opens a real file).
  - Preserve exact OS paths in `From<&Path>` / `From<PathBuf>` without URL query truncation or lossy UTF-8 conversion.
- **Hardened multi-statement execution**: explicitly reject multi-statement SQL with bound parameters in `execute()` and multi-statement SQL in `query()` instead of silently executing only the first statement.
- **Hardened `TxCoordinator` bookkeeping**:
  - Decoupled cancelled nested `SAVEPOINT` tracking from `failed_begins` so an orphaned cancellation can never short-circuit an outer `COMMIT` or `query()`.
  - Changed `last_tx_errors` eviction to bounded FIFO (`VecDeque`) so overflowing the 256-entry cap evicts only the oldest entry instead of clearing other tasks' unread errors.
- **Exact lexical `seaql_migrations` detection**: replaced substring matching with lexical identifier scanning so comments, string literals, and unrelated tables containing `seaql_migrations` do not affect `applied_at` decoding.
- **Documentation**: added crate-level and rustdoc guidance on transaction task affinity, global per-column hints, and `block_in_place` usage.

## 0.1.0 (2026-12-04)

- Initial release of `sea-orm-turso-driver` for Sea-ORM `2.0.4` and embedded pure-Rust `turso 0.9.0-pre.8`.
- Full `sea-query 1.0` SQLite DDL type decoding with `integer_mapping`, `timestamp_tz_mapping`, `column_type_hint`, and built-in `seaql_migrations.applied_at -> i64` support.
- Concurrency-safe transaction coordinator with nested `SAVEPOINT`s, generation-guarded `Drop` rollback, non-transactional writer isolation, and `TursoHandle::with_transaction(...)`.
- Optional `ReadConsistency::WalReadPool` backed by a strict lexical read-only SQL whitelist.
- Turso native `F32_BLOB(N)` `vector` helpers (`VectorF32`, binary blob binding, `vector32` literal, `vector_distance_cos`/`l2` SQL builders, hybrid scoring).
- Zero-`sqlx` `schema::{has_table, has_column, has_index}` helpers for `sea-orm-migration`.
