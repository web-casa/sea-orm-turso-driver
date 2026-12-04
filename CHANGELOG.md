# Changelog

## 0.1.0 (Unreleased)

- Initial release of `sea-orm-turso-driver` for Sea-ORM `2.0.4` and embedded pure-Rust `turso 0.9.0-pre.8`.
- Full `sea-query 1.0` SQLite DDL type decoding with `integer_mapping`, `timestamp_tz_mapping`, `column_type_hint`, and built-in `seaql_migrations.applied_at -> i64` support.
- Concurrency-safe transaction coordinator with nested `SAVEPOINT`s, generation-guarded `Drop` rollback, non-transactional writer isolation, and `TursoHandle::with_transaction(...)`.
- Optional `ReadConsistency::WalReadPool` backed by a strict lexical read-only SQL whitelist.
- Turso native `F32_BLOB(N)` `vector` helpers (`VectorF32`, binary blob binding, `vector32` literal, `vector_distance_cos`/`l2` SQL builders, hybrid scoring).
- Zero-`sqlx` `schema::{has_table, has_column, has_index}` helpers for `sea-orm-migration`.
