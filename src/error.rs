//! Typed errors for `sea-orm-turso-driver`.

use sea_orm::{DbErr, RuntimeErr};
use thiserror::Error;

/// Errors produced when configuring, opening, or operating the Turso Sea-ORM driver.
#[derive(Debug, Error)]
pub enum TursoDriverError {
    /// Invalid connection URL, filesystem path, or configuration option.
    #[error("Invalid Turso driver configuration ({field}): {reason}")]
    InvalidConfig { field: &'static str, reason: String },

    /// Failed to create parent directory for a file-backed database.
    #[error("Failed to create parent directory '{path}': {source}")]
    CreateDir {
        path: String,
        #[source]
        source: std::io::Error,
    },

    /// Underlying Turso database or connection error.
    #[error("Turso database error during '{operation}': {reason}")]
    Turso {
        operation: &'static str,
        reason: String,
    },

    /// Timed out waiting for the active write transaction slot to be released.
    #[error("Timed out after {timeout_ms}ms waiting for active Turso transaction slot")]
    TransactionAcquireTimeout { timeout_ms: u64 },

    /// A transaction lifecycle error (`BEGIN`, `SAVEPOINT`, `COMMIT`, or `ROLLBACK`).
    #[error("Turso transaction error during '{operation}': {reason}")]
    Transaction {
        operation: &'static str,
        reason: String,
    },

    /// Type conversion failure between `sea_query::Value` and `turso::Value`.
    #[error("Type conversion error for column '{column}': {reason}")]
    TypeConversion { column: String, reason: String },

    /// Sea-ORM error returned when wrapping or operating on the proxy connection.
    #[error("Sea-ORM error: {0}")]
    SeaOrm(#[from] DbErr),
}

impl From<TursoDriverError> for DbErr {
    fn from(err: TursoDriverError) -> Self {
        match err {
            TursoDriverError::SeaOrm(db_err) => db_err,
            TursoDriverError::TypeConversion { column, reason } => {
                DbErr::Type(format!("column '{column}': {reason}"))
            }
            TursoDriverError::InvalidConfig { .. } | TursoDriverError::CreateDir { .. } => {
                DbErr::Conn(RuntimeErr::Internal(err.to_string()))
            }
            TursoDriverError::TransactionAcquireTimeout { .. }
            | TursoDriverError::Transaction { .. }
            | TursoDriverError::Turso { .. } => DbErr::Exec(RuntimeErr::Internal(err.to_string())),
        }
    }
}
