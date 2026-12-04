//! Lightweight SQLite/Turso schema introspection helpers (`has_table`, `has_column`, `has_index`).
//!
//! Because upstream `sea-orm-migration`'s `SchemaManager::has_table/has_column/has_index`
//! are gated behind `#[cfg(feature = "sqlx-sqlite")]`, these helpers let migration scripts
//! inspect Turso schema metadata without pulling in `sqlx` or `libsqlite3-sys`.

use sea_orm::{ConnectionTrait, DbBackend, DbErr, Statement};

/// Validate a SQLite table/column/index identifier before interpolating into `PRAGMA`.
fn validate_identifier(name: &str) -> Result<&str, DbErr> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err(DbErr::Custom(format!(
            "Invalid SQLite identifier '{name}': must be 1..=128 characters"
        )));
    }
    let valid = trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid || trimmed.as_bytes()[0].is_ascii_digit() {
        return Err(DbErr::Custom(format!(
            "Invalid SQLite identifier '{name}': must start with letter/underscore and contain only [A-Za-z0-9_]"
        )));
    }
    Ok(trimmed)
}

/// Returns `true` if a table named `table` exists in `sqlite_master` (case-insensitive per SQLite).
pub async fn has_table<C: ConnectionTrait>(db: &C, table: &str) -> Result<bool, DbErr> {
    let table = validate_identifier(table)?;
    let stmt = Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND LOWER(name) = LOWER(?1) LIMIT 1",
        [table.into()],
    );
    Ok(db.query_one_raw(stmt).await?.is_some())
}

/// Returns `true` if `table` exists and has a column named `column` (case-insensitive per SQLite,
/// including generated columns via `PRAGMA table_xinfo`).
pub async fn has_column<C: ConnectionTrait>(
    db: &C,
    table: &str,
    column: &str,
) -> Result<bool, DbErr> {
    let table = validate_identifier(table)?;
    let column = validate_identifier(column)?;
    let stmt = Statement::from_string(
        DbBackend::Sqlite,
        format!("PRAGMA table_xinfo(\"{table}\")"),
    );
    let rows = db.query_all_raw(stmt).await?;
    for row in rows {
        let name = row.try_get::<String>("", "name")?;
        if name.eq_ignore_ascii_case(column) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns `true` if an index named `index` exists on `table` in `sqlite_master` (case-insensitive).
pub async fn has_index<C: ConnectionTrait>(
    db: &C,
    table: &str,
    index: &str,
) -> Result<bool, DbErr> {
    let table = validate_identifier(table)?;
    let index = validate_identifier(index)?;
    let stmt = Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT name FROM sqlite_master WHERE type = 'index' AND LOWER(tbl_name) = LOWER(?1) AND LOWER(name) = LOWER(?2) LIMIT 1",
        [table.into(), index.into()],
    );
    Ok(db.query_one_raw(stmt).await?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifier_validation_rejects_injection_attempts() {
        assert!(validate_identifier("users").is_ok());
        assert!(validate_identifier("user_events_2").is_ok());
        assert!(validate_identifier("").is_err());
        assert!(validate_identifier("1bad").is_err());
        assert!(validate_identifier("users; DROP TABLE users").is_err());
        assert!(validate_identifier("users\"--").is_err());
    }
}
