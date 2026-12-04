//! Embedded pure-Rust Turso (Limbo) driver for Sea-ORM 2.0 via [`sea_orm::ProxyDatabaseTrait`].
//!
//! # Quick Start
//! ```rust,no_run
//! use sea_orm_turso_driver::{TursoConnectOptions, TursoDatabase};
//!
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! let db = TursoDatabase::connect(TursoConnectOptions::in_memory()).await?;
//! db.ping().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Design Highlights
//! - Zero `[patch.crates-io]` required: returns a standard [`sea_orm::DatabaseConnection`].
//! - Default features pull **zero** `libsqlite3-sys`, `mimalloc`, `sqlx`, or `rustls`.
//! - Covers `sea-query 1.0` SQLite DDL type names, with explicit [`ColumnValueKind`] hints and
//!   built-in `seaql_migrations.applied_at -> i64` support.
//! - Includes optional `vector` helpers for Turso native `F32_BLOB(N)` similarity search and
//!   lightweight `schema` introspection helpers (`has_table`, `has_column`, `has_index`).
//!
//! # Transaction Guidance
//! - Prefer [`TursoDatabase::connect_with_handle`] + [`TursoHandle::with_transaction`] so
//!   `BEGIN`/`COMMIT` errors are always surfaced as `Result::Err`.
//! - Keep every open `DatabaseTransaction` on the Tokio task that started it (do not move an
//!   open transaction across `tokio::spawn`).

pub mod convert;
pub mod driver;
pub mod error;
pub mod options;
pub mod schema;
mod sql;
mod tx;
#[cfg(feature = "vector")]
pub mod vector;

pub use driver::{TursoDatabase, TursoHandle, TursoProxyDriver};
pub use error::{classify_sql_err, TursoDriverError};
pub use options::{
    ColumnValueKind, DatabaseTarget, IntegerMapping, JournalMode, ReadConsistency, SynchronousMode,
    TimestampTzMapping, TransactionBehavior, TursoConnectOptions, TypeMappingConfig,
};
#[cfg(feature = "vector")]
pub use vector::{
    cosine_distance_to_similarity, f32_blob_column_type, hybrid_score, validate_sql_identifier,
    vector_distance_cos_sql, vector_distance_l2_sql, VectorError, VectorF32,
};
