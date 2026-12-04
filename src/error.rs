//! Typed errors for `sea-orm-turso-driver`.

use sea_orm::{DbErr, RuntimeErr, SqlErr};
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

/// Best-effort SQL constraint error classifier for `ProxyDatabaseTrait` errors.
///
/// Upstream `sea_orm::DbErr::sql_err()` inspects only `RuntimeErr::SqlxError` and
/// `RuntimeErr::Rusqlite`, returning `None` for `ProxyDatabaseTrait` (`RuntimeErr::Internal`).
/// Because `turso::Error::Constraint(String)` (`turso 0.9.x`) exposes constraint text rather
/// than an extended numeric SQLite error code, this helper:
/// 1. Delegates to [`DbErr::sql_err`] first (so native backends continue working unchanged).
/// 2. Matches only known `sea-orm-turso-driver` wrapper prefixes on `DbErr::Exec` / `DbErr::Query`
///    (including query, execute, execute_batch, and `COMMIT` lifecycle wrappers) combined with
///    Turso's canonical `UNIQUE` / `PRIMARY KEY` / `FOREIGN KEY` constraint messages.
/// 3. Returns `None` for `NOT NULL`, `CHECK`, unknown engine errors, or arbitrary text
///    (matching `sea_orm::SqlErr`, which has only `UniqueConstraintViolation` and
///    `ForeignKeyConstraintViolation`).
///
/// # Caveats
/// - Depends on Turso `0.9.x`'s `Constraint` message wording (guarded by live integration tests).
/// - Because Turso currently reports SQLite trigger `RAISE(ABORT, ...)` failures through the same
///   string-based error channel as real constraint failures, a trigger that deliberately raises a
///   canonical message such as `'UNIQUE constraint failed: ...'` cannot be distinguished from a
///   real constraint violation until structured error codes are exposed upstream.
pub fn classify_sql_err(err: &DbErr) -> Option<SqlErr> {
    if let Some(native) = err.sql_err() {
        return Some(native);
    }

    let raw = match err {
        DbErr::Exec(RuntimeErr::Internal(msg)) | DbErr::Query(RuntimeErr::Internal(msg)) => {
            msg.as_str()
        }
        _ => return None,
    };

    const DRIVER_PREFIXES: &[&str] = &[
        "Turso prepare failed for query: ",
        "Turso query failed: ",
        "Turso row iteration failed: ",
        "Turso prepare failed for execute: ",
        "Turso execute failed: ",
        "Turso execute_batch failed: ",
        "Turso transaction error during 'commit': COMMIT failed: ",
        "Turso transaction error during 'commit': ",
        "COMMIT failed: ",
    ];

    let mut inner = DRIVER_PREFIXES
        .iter()
        .find_map(|prefix| raw.strip_prefix(prefix))?;

    // Forward-compatible strict stripping of `batch statement <digits> failed: ` (emitted by
    // Turso's `batch()` / `transactional_batch()` APIs if ever returned through this driver).
    if let Some(rest) = inner.strip_prefix("batch statement ") {
        if let Some((digits, after)) = rest.split_once(" failed: ") {
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                inner = after;
            }
        }
    }

    // Forward-compatible stripping of an optional `Constraint error: ` wrapper.
    let detail = inner
        .strip_prefix("Constraint error: ")
        .unwrap_or(inner)
        .trim();

    if detail == "UNIQUE constraint failed"
        || detail.starts_with("UNIQUE constraint failed: ")
        || detail == "PRIMARY KEY constraint failed"
        || detail.starts_with("PRIMARY KEY constraint failed: ")
    {
        return Some(SqlErr::UniqueConstraintViolation(detail.to_string()));
    }
    if detail == "FOREIGN KEY constraint failed"
        || detail.starts_with("FOREIGN KEY constraint failed: ")
    {
        return Some(SqlErr::ForeignKeyConstraintViolation(detail.to_string()));
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_known_turso_unique_pk_and_fk_constraints() {
        let unique_returning = DbErr::Query(RuntimeErr::Internal(
            "Turso row iteration failed: UNIQUE constraint failed: users.email".to_string(),
        ));
        assert!(matches!(
            classify_sql_err(&unique_returning),
            Some(SqlErr::UniqueConstraintViolation(_))
        ));

        let pk_exec = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute failed: PRIMARY KEY constraint failed: users.id".to_string(),
        ));
        assert!(matches!(
            classify_sql_err(&pk_exec),
            Some(SqlErr::UniqueConstraintViolation(_))
        ));

        let fk_returning = DbErr::Query(RuntimeErr::Internal(
            "Turso row iteration failed: FOREIGN KEY constraint failed".to_string(),
        ));
        assert!(matches!(
            classify_sql_err(&fk_returning),
            Some(SqlErr::ForeignKeyConstraintViolation(_))
        ));

        let commit_fk = DbErr::Exec(RuntimeErr::Internal(
            "COMMIT failed: FOREIGN KEY constraint failed".to_string(),
        ));
        assert!(matches!(
            classify_sql_err(&commit_fk),
            Some(SqlErr::ForeignKeyConstraintViolation(_))
        ));

        let tx_commit_fk = DbErr::from(TursoDriverError::Transaction {
            operation: "commit",
            reason: "COMMIT failed: FOREIGN KEY constraint failed".to_string(),
        });
        assert!(matches!(
            classify_sql_err(&tx_commit_fk),
            Some(SqlErr::ForeignKeyConstraintViolation(_))
        ));

        let batch_wrapped = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute_batch failed: batch statement 1 failed: UNIQUE constraint failed: users.email"
                .to_string(),
        ));
        assert!(matches!(
            classify_sql_err(&batch_wrapped),
            Some(SqlErr::UniqueConstraintViolation(_))
        ));
    }

    #[test]
    fn rejects_non_matching_constraints_and_unwrapped_strings() {
        let not_null = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute failed: NOT NULL constraint failed: users.email".to_string(),
        ));
        assert!(classify_sql_err(&not_null).is_none());

        let check = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute failed: CHECK constraint failed: score >= 0".to_string(),
        ));
        assert!(classify_sql_err(&check).is_none());

        // Malformed suffixes without canonical `: ` delimiter must NOT match.
        let malformed_fk = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute failed: FOREIGN KEY constraint failed by policy".to_string(),
        ));
        assert!(classify_sql_err(&malformed_fk).is_none());

        let malformed_unique = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute failed: UNIQUE constraint failed without colon".to_string(),
        ));
        assert!(classify_sql_err(&malformed_unique).is_none());

        // Non-numeric batch index must NOT be stripped.
        let bad_batch = DbErr::Exec(RuntimeErr::Internal(
            "Turso execute_batch failed: batch statement abc failed: UNIQUE constraint failed: users.email"
                .to_string(),
        ));
        assert!(classify_sql_err(&bad_batch).is_none());

        // Arbitrary application text without a known driver wrapper must NOT be misclassified.
        let misleading = DbErr::Custom("UNIQUE constraint failed: fake".to_string());
        assert!(classify_sql_err(&misleading).is_none());

        let unwrapped = DbErr::Exec(RuntimeErr::Internal(
            "user note: UNIQUE constraint failed".to_string(),
        ));
        assert!(classify_sql_err(&unwrapped).is_none());
    }
}
