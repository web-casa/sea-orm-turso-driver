# Changelog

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
