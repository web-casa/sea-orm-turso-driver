//! Connection options, PRAGMA configuration, read-consistency policies, and
//! explicit `ProxyRow` type-disambiguation hints.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::TursoDriverError;

/// SQLite/Turso journal mode applied to file-backed databases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JournalMode {
    /// Write-Ahead Logging (default for file-backed databases).
    #[default]
    Wal,
    Delete,
    Truncate,
    Persist,
    Memory,
    Off,
}

impl JournalMode {
    pub(crate) fn as_pragma_value(self) -> &'static str {
        match self {
            Self::Wal => "WAL",
            Self::Delete => "DELETE",
            Self::Truncate => "TRUNCATE",
            Self::Persist => "PERSIST",
            Self::Memory => "MEMORY",
            Self::Off => "OFF",
        }
    }
}

/// SQLite/Turso `PRAGMA synchronous` durability mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SynchronousMode {
    Off,
    #[default]
    Normal,
    Full,
    Extra,
}

impl SynchronousMode {
    pub(crate) fn as_pragma_value(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Normal => "NORMAL",
            Self::Full => "FULL",
            Self::Extra => "EXTRA",
        }
    }
}

/// Behavior used when starting top-level transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TransactionBehavior {
    /// `BEGIN DEFERRED` (default).
    #[default]
    Deferred,
    /// `BEGIN IMMEDIATE` — recommended for write-heavy workloads to avoid lock-upgrade contention.
    Immediate,
}

impl TransactionBehavior {
    pub(crate) fn begin_sql(self) -> &'static str {
        match self {
            Self::Deferred => "BEGIN",
            Self::Immediate => "BEGIN IMMEDIATE",
        }
    }
}

/// Read-connection routing policy for non-transactional read-only `SELECT` queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReadConsistency {
    /// Route all reads and writes through the serialized primary connection.
    /// Guarantees 100% read-your-own-writes consistency and works for both file and `:memory:` DBs.
    #[default]
    StrictSingleConnection,
    /// Route strictly-whitelisted read-only `SELECT` queries (outside active transactions) to a
    /// pool of dedicated Turso read connections when using a file-backed WAL database.
    /// Automatically falls back to [`Self::StrictSingleConnection`] for `:memory:` databases.
    WalReadPool { max_readers: usize },
}

/// How ambiguous SQLite `INTEGER` columns (`sea-query` emits `integer` for `i32`, `i64`, `u32`, `u64`)
/// are decoded into `sea_query::Value` for `ProxyRow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IntegerMapping {
    /// Decode `INTEGER` columns as `Value::Int(i32)` by default (matches Sea-ORM's default `id: i32`).
    /// Values outside `i32::MIN..=i32::MAX` automatically widen to `Value::BigInt(i64)`.
    #[default]
    I32,
    /// Decode `INTEGER` columns as `Value::BigInt(i64)` by default.
    I64,
}

/// How `timestamp_with_timezone_text` / `timestamptz` columns are decoded into `sea_query::Value`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimestampTzMapping {
    /// `chrono::DateTime<chrono::Utc>` (`Value::ChronoDateTimeUtc`).
    #[cfg(feature = "with-chrono")]
    ChronoUtc,
    /// `chrono::DateTime<chrono::FixedOffset>` (`Value::ChronoDateTimeWithTimeZone` / `sea_orm::prelude::DateTimeWithTimeZone`).
    #[cfg(feature = "with-chrono")]
    ChronoFixedOffset,
    /// `chrono::DateTime<chrono::Local>` (`Value::ChronoDateTimeLocal`).
    #[cfg(feature = "with-chrono")]
    ChronoLocal,
    /// `time::OffsetDateTime` (`Value::TimeDateTimeWithTimeZone`).
    #[cfg(feature = "with-time")]
    TimeOffsetDateTime,
    /// Plain `String` (`Value::String`).
    String,
}

#[allow(
    clippy::derivable_impls,
    reason = "default variant depends on active feature flags"
)]
impl Default for TimestampTzMapping {
    fn default() -> Self {
        #[cfg(feature = "with-chrono")]
        {
            Self::ChronoUtc
        }
        #[cfg(all(not(feature = "with-chrono"), feature = "with-time"))]
        {
            Self::TimeOffsetDateTime
        }
        #[cfg(all(not(feature = "with-chrono"), not(feature = "with-time")))]
        {
            Self::String
        }
    }
}

/// Explicit target value kind for per-column disambiguation when SQLite DDL types are shared
/// across multiple Rust types (e.g. `INTEGER` for `i32`/`i64`/`u32`/`u64`, or `real(p, s)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnValueKind {
    Bool,
    TinyInt,
    SmallInt,
    Int,
    BigInt,
    TinyUnsigned,
    SmallUnsigned,
    Unsigned,
    BigUnsigned,
    Float,
    Double,
    Char,
    String,
    Bytes,
    #[cfg(feature = "with-json")]
    Json,
    #[cfg(feature = "with-uuid")]
    Uuid,
    #[cfg(feature = "with-rust_decimal")]
    Decimal,
    #[cfg(feature = "with-chrono")]
    ChronoDate,
    #[cfg(feature = "with-chrono")]
    ChronoTime,
    #[cfg(feature = "with-chrono")]
    ChronoDateTime,
    #[cfg(feature = "with-chrono")]
    ChronoDateTimeUtc,
    #[cfg(feature = "with-chrono")]
    ChronoDateTimeLocal,
    #[cfg(feature = "with-chrono")]
    ChronoDateTimeWithTimeZone,
    #[cfg(feature = "with-time")]
    TimeDate,
    #[cfg(feature = "with-time")]
    TimeTime,
    #[cfg(feature = "with-time")]
    TimeDateTime,
    #[cfg(feature = "with-time")]
    TimeDateTimeWithTimeZone,
}

/// Shared type-decoding configuration passed into row conversion.
#[derive(Debug, Clone)]
pub struct TypeMappingConfig {
    pub integer_mapping: IntegerMapping,
    pub timestamp_tz_mapping: TimestampTzMapping,
    /// Lowercased column name -> explicit [`ColumnValueKind`] override.
    pub column_hints: HashMap<String, ColumnValueKind>,
    /// Whether to automatically decode `seaql_migrations.applied_at` as `BigInt`.
    pub builtin_seaql_migrations_hint: bool,
}

impl Default for TypeMappingConfig {
    fn default() -> Self {
        Self {
            integer_mapping: IntegerMapping::default(),
            timestamp_tz_mapping: TimestampTzMapping::default(),
            column_hints: HashMap::new(),
            builtin_seaql_migrations_hint: true,
        }
    }
}

/// Resolved target path of a Turso database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseTarget {
    InMemory,
    File(PathBuf),
}

/// Configuration builder for opening a Turso-backed Sea-ORM [`sea_orm::DatabaseConnection`].
#[derive(Debug, Clone)]
pub struct TursoConnectOptions {
    pub(crate) raw_url: String,
    pub(crate) explicit_path: Option<PathBuf>,
    pub(crate) create_dir_if_missing: bool,
    pub(crate) journal_mode: JournalMode,
    pub(crate) synchronous: SynchronousMode,
    pub(crate) foreign_keys: bool,
    pub(crate) busy_timeout: Duration,
    pub(crate) tx_acquire_timeout: Duration,
    pub(crate) tx_behavior: TransactionBehavior,
    pub(crate) read_consistency: ReadConsistency,
    pub(crate) block_in_place: bool,
    pub(crate) type_mapping: TypeMappingConfig,
}

impl TursoConnectOptions {
    /// Create connection options from a URL or file path.
    ///
    /// Accepted forms:
    /// - `:memory:`, `sqlite::memory:`, `turso::memory:`
    /// - `sqlite:///abs/path.db`, `sqlite://relative.db`, `sqlite:relative.db`
    /// - `turso:///abs/path.db`, `turso://relative.db`, `turso:relative.db`
    /// - Bare filesystem path `/path/to/app.db` or `./app.db`
    ///
    /// Optional query parameters such as `?mode=rwc` are stripped cleanly.
    pub fn new(url_or_path: impl Into<String>) -> Self {
        Self {
            raw_url: url_or_path.into(),
            explicit_path: None,
            create_dir_if_missing: true,
            journal_mode: JournalMode::Wal,
            synchronous: SynchronousMode::Normal,
            foreign_keys: true,
            busy_timeout: Duration::from_secs(5),
            tx_acquire_timeout: Duration::from_secs(30),
            tx_behavior: TransactionBehavior::Deferred,
            read_consistency: ReadConsistency::StrictSingleConnection,
            block_in_place: false,
            type_mapping: TypeMappingConfig::default(),
        }
    }

    /// Convenience constructor for an in-memory Turso database.
    pub fn in_memory() -> Self {
        Self::new(":memory:")
    }

    /// Whether to create missing parent directories for file-backed databases (default: `true`).
    pub fn create_dir_if_missing(mut self, create: bool) -> Self {
        self.create_dir_if_missing = create;
        self
    }

    /// Set the SQLite/Turso journal mode for file-backed databases (default: [`JournalMode::Wal`]).
    pub fn journal_mode(mut self, mode: JournalMode) -> Self {
        self.journal_mode = mode;
        self
    }

    /// Set `PRAGMA synchronous` for file-backed databases (default: [`SynchronousMode::Normal`]).
    pub fn synchronous(mut self, mode: SynchronousMode) -> Self {
        self.synchronous = mode;
        self
    }

    /// Toggle `PRAGMA foreign_keys` (default: `true`).
    pub fn foreign_keys(mut self, enabled: bool) -> Self {
        self.foreign_keys = enabled;
        self
    }

    /// Set Turso busy timeout via `Connection::busy_timeout` (default: `5s`).
    pub fn busy_timeout(mut self, timeout: Duration) -> Self {
        self.busy_timeout = timeout;
        self
    }

    /// Maximum time a task waits to acquire the serialized write/transaction slot (default: `30s`).
    pub fn tx_acquire_timeout(mut self, timeout: Duration) -> Self {
        self.tx_acquire_timeout = timeout;
        self
    }

    /// Set top-level transaction start mode (`BEGIN` vs `BEGIN IMMEDIATE`).
    pub fn tx_behavior(mut self, behavior: TransactionBehavior) -> Self {
        self.tx_behavior = behavior;
        self
    }

    /// Configure non-transactional read routing policy (default: [`ReadConsistency::StrictSingleConnection`]).
    pub fn read_consistency(mut self, policy: ReadConsistency) -> Self {
        self.read_consistency = policy;
        self
    }

    /// Optional hint to run file-backed Turso operations inside `tokio::task::block_in_place`
    /// when running on a multi-threaded Tokio runtime (default: `false`).
    ///
    /// Only enable this when profiling confirms local disk I/O is starving Tokio worker threads
    /// on a multi-threaded runtime; it is automatically ignored for in-memory databases and
    /// current-thread runtimes.
    pub fn block_in_place(mut self, enabled: bool) -> Self {
        self.block_in_place = enabled;
        self
    }

    /// Set default mapping for ambiguous `INTEGER` columns (default: [`IntegerMapping::I32`]).
    pub fn integer_mapping(mut self, mapping: IntegerMapping) -> Self {
        self.type_mapping.integer_mapping = mapping;
        self
    }

    /// Set default mapping for `timestamp_with_timezone_text` columns.
    pub fn timestamp_tz_mapping(mut self, mapping: TimestampTzMapping) -> Self {
        self.type_mapping.timestamp_tz_mapping = mapping;
        self
    }

    /// Register a per-column value kind hint (case-insensitive column name).
    ///
    /// Note: because Turso statement metadata does not currently expose source table names,
    /// column hints match by column name across queries on this connection. Prefer distinct
    /// SQLite DDL column types (e.g. `BIGINT`, `DECIMAL(10, 2)`) where possible.
    pub fn column_type_hint(
        mut self,
        column_name: impl Into<String>,
        kind: ColumnValueKind,
    ) -> Self {
        self.type_mapping
            .column_hints
            .insert(column_name.into().to_ascii_lowercase(), kind);
        self
    }

    /// Control whether `seaql_migrations.applied_at` is automatically decoded as `i64` (default: `true`).
    pub fn builtin_seaql_migrations_hint(mut self, enabled: bool) -> Self {
        self.type_mapping.builtin_seaql_migrations_hint = enabled;
        self
    }

    /// Parse and validate the configured URL/path into a [`DatabaseTarget`].
    pub fn resolve_target(&self) -> Result<DatabaseTarget, TursoDriverError> {
        if let Some(path) = &self.explicit_path {
            if path.as_os_str().is_empty() {
                return Err(TursoDriverError::InvalidConfig {
                    field: "url",
                    reason: "Database path must not be empty".to_string(),
                });
            }
            let Some(path_str) = path.to_str() else {
                return Err(TursoDriverError::InvalidConfig {
                    field: "url",
                    reason: "Database path must be valid UTF-8".to_string(),
                });
            };
            if path_str == ":memory:" {
                return Ok(DatabaseTarget::InMemory);
            }
            return Ok(DatabaseTarget::File(path.clone()));
        }

        let trimmed = self.raw_url.trim();
        if trimmed.is_empty() {
            return Err(TursoDriverError::InvalidConfig {
                field: "url",
                reason: "Database URL/path must not be empty".to_string(),
            });
        }

        // Reject unsupported remote/network schemes immediately rather than silently creating
        // a local file with the same name.
        if let Some(scheme_end) = trimmed.find("://") {
            let scheme = &trimmed[..scheme_end];
            if !scheme.eq_ignore_ascii_case("sqlite")
                && !scheme.eq_ignore_ascii_case("turso")
                && !scheme.eq_ignore_ascii_case("file")
            {
                return Err(TursoDriverError::InvalidConfig {
                    field: "url",
                    reason: format!(
                        "Unsupported database URL scheme '{scheme}://': sea-orm-turso-driver is an embedded local Turso driver and does not accept remote URLs"
                    ),
                });
            }
        }

        let has_scheme = trimmed.contains("://")
            || trimmed.starts_with("sqlite:")
            || trimmed.starts_with("turso:")
            || trimmed.starts_with("file:")
            || trimmed.starts_with(":memory:");

        // Only split URI query strings (?mode=memory&cache=shared) for URL-style inputs so
        // bare filesystem paths containing '?' are not silently truncated.
        let (without_query, query_str) = if has_scheme {
            match trimmed.split_once('?') {
                Some((base, q)) => (base.trim(), Some(q)),
                None => (trimmed, None),
            }
        } else {
            (trimmed, None)
        };

        let is_mode_memory = query_str.is_some_and(|q| {
            q.split('&')
                .any(|kv| kv.trim().eq_ignore_ascii_case("mode=memory"))
        });

        let (scheme_prefix, normalized) =
            if let Some(rest) = without_query.strip_prefix("sqlite://") {
                (Some("sqlite://"), rest)
            } else if let Some(rest) = without_query.strip_prefix("turso://") {
                (Some("turso://"), rest)
            } else if let Some(rest) = without_query.strip_prefix("file://") {
                (Some("file://"), rest)
            } else if let Some(rest) = without_query.strip_prefix("sqlite:") {
                (Some("sqlite:"), rest)
            } else if let Some(rest) = without_query.strip_prefix("turso:") {
                (Some("turso:"), rest)
            } else if let Some(rest) = without_query.strip_prefix("file:") {
                (Some("file:"), rest)
            } else {
                (None, without_query)
            };

        if is_mode_memory || normalized.eq_ignore_ascii_case(":memory:") {
            return Ok(DatabaseTarget::InMemory);
        }

        if normalized.is_empty() {
            return Err(TursoDriverError::InvalidConfig {
                field: "url",
                reason: format!("Database URL '{}' does not contain a path", self.raw_url),
            });
        }

        // Guard against remote host-like authorities such as `turso://my-db.turso.io`,
        // `turso://user@host/db`, or `turso://host:8080/db` being treated as a local filename.
        if matches!(scheme_prefix, Some("turso://" | "sqlite://" | "file://")) {
            let looks_like_remote = normalized.contains("://")
                || normalized.contains('@')
                || (!normalized.starts_with('/')
                    && !normalized.starts_with('.')
                    && (normalized.contains(':')
                        || normalized.to_ascii_lowercase().contains(".turso.io")));
            if looks_like_remote {
                return Err(TursoDriverError::InvalidConfig {
                    field: "url",
                    reason: format!(
                        "Remote Turso/SQLite URL '{}' is not supported by this embedded local driver; use a local path such as 'sqlite:///path/to/db.sqlite' or ':memory:'",
                        self.raw_url
                    ),
                });
            }
        }

        Ok(DatabaseTarget::File(PathBuf::from(normalized)))
    }

    pub(crate) fn validate(&self) -> Result<DatabaseTarget, TursoDriverError> {
        let target = self.resolve_target()?;
        if let ReadConsistency::WalReadPool { max_readers } = self.read_consistency {
            if max_readers == 0 || max_readers > 64 {
                return Err(TursoDriverError::InvalidConfig {
                    field: "read_consistency.max_readers",
                    reason: format!("max_readers must be between 1 and 64, got {max_readers}"),
                });
            }
            if !matches!(self.journal_mode, JournalMode::Wal) {
                return Err(TursoDriverError::InvalidConfig {
                    field: "read_consistency",
                    reason: format!(
                        "ReadConsistency::WalReadPool requires JournalMode::Wal (got {:?})",
                        self.journal_mode
                    ),
                });
            }
        }
        if self.tx_acquire_timeout.is_zero() {
            return Err(TursoDriverError::InvalidConfig {
                field: "tx_acquire_timeout",
                reason: "tx_acquire_timeout must be greater than zero".to_string(),
            });
        }
        Ok(target)
    }

    pub(crate) fn ensure_parent_dir(&self, path: &Path) -> Result<(), TursoDriverError> {
        if !self.create_dir_if_missing {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent).map_err(|source| TursoDriverError::CreateDir {
                    path: parent.display().to_string(),
                    source,
                })?;
            }
        }
        Ok(())
    }
}

impl From<&str> for TursoConnectOptions {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for TursoConnectOptions {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&String> for TursoConnectOptions {
    fn from(value: &String) -> Self {
        Self::new(value.as_str())
    }
}

impl From<&Path> for TursoConnectOptions {
    fn from(value: &Path) -> Self {
        Self::from(value.to_path_buf())
    }
}

impl From<PathBuf> for TursoConnectOptions {
    fn from(value: PathBuf) -> Self {
        let mut opts = Self::new(String::new());
        opts.explicit_path = Some(value);
        opts
    }
}

impl From<&PathBuf> for TursoConnectOptions {
    fn from(value: &PathBuf) -> Self {
        Self::from(value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_memory_and_file_urls() {
        for mem in [
            ":memory:",
            "sqlite::memory:",
            "turso::memory:",
            "sqlite::memory:?cache=shared",
            "file:shared_mem?mode=memory&cache=shared",
        ] {
            assert_eq!(
                TursoConnectOptions::new(mem)
                    .resolve_target()
                    .expect("memory"),
                DatabaseTarget::InMemory
            );
        }

        // Bare filename "memory" must be treated as a real file, NOT an in-memory database.
        assert_eq!(
            TursoConnectOptions::new("memory")
                .resolve_target()
                .expect("file named memory"),
            DatabaseTarget::File(PathBuf::from("memory"))
        );

        // PathBuf preserves exact filesystem paths without URL/query stripping.
        assert_eq!(
            TursoConnectOptions::from(PathBuf::from("/tmp/data?v1.db"))
                .resolve_target()
                .expect("exact pathbuf"),
            DatabaseTarget::File(PathBuf::from("/tmp/data?v1.db"))
        );

        // Remote URLs must be rejected explicitly rather than creating a local file.
        for remote in [
            "libsql://my-db-org.turso.io",
            "https://my-db-org.turso.io",
            "wss://my-db-org.turso.io",
            "turso://my-db-org.turso.io",
            "turso://user:pass@localhost:8080/db",
            "postgres://localhost/app",
        ] {
            assert!(
                TursoConnectOptions::new(remote).resolve_target().is_err(),
                "remote URL '{remote}' must be rejected"
            );
        }

        assert_eq!(
            TursoConnectOptions::new("sqlite:///tmp/example.db?mode=rwc")
                .resolve_target()
                .expect("abs sqlite"),
            DatabaseTarget::File(PathBuf::from("/tmp/example.db"))
        );
        assert_eq!(
            TursoConnectOptions::new("turso:///var/lib/app/data.db")
                .resolve_target()
                .expect("abs turso"),
            DatabaseTarget::File(PathBuf::from("/var/lib/app/data.db"))
        );
        assert_eq!(
            TursoConnectOptions::new("./local.db")
                .resolve_target()
                .expect("relative"),
            DatabaseTarget::File(PathBuf::from("./local.db"))
        );
    }

    #[test]
    fn rejects_empty_url_and_invalid_reader_count() {
        assert!(TursoConnectOptions::new("   ").validate().is_err());
        assert!(TursoConnectOptions::new("sqlite://").validate().is_err());
        assert!(TursoConnectOptions::in_memory()
            .read_consistency(ReadConsistency::WalReadPool { max_readers: 0 })
            .validate()
            .is_err());
        assert!(TursoConnectOptions::in_memory()
            .journal_mode(JournalMode::Delete)
            .read_consistency(ReadConsistency::WalReadPool { max_readers: 2 })
            .validate()
            .is_err());
        assert!(TursoConnectOptions::in_memory()
            .tx_acquire_timeout(Duration::ZERO)
            .validate()
            .is_err());
    }

    #[test]
    fn converts_borrowed_string_and_pathbuf_refs() {
        let url = String::from("sqlite:///tmp/ref_example.db");
        let from_str_ref = TursoConnectOptions::from(&url);
        assert_eq!(
            from_str_ref.resolve_target().expect("borrowed String"),
            DatabaseTarget::File(PathBuf::from("/tmp/ref_example.db"))
        );

        let path = PathBuf::from("/tmp/ref_path?v2.db");
        let from_path_ref = TursoConnectOptions::from(&path);
        assert_eq!(
            from_path_ref.resolve_target().expect("borrowed PathBuf"),
            DatabaseTarget::File(PathBuf::from("/tmp/ref_path?v2.db"))
        );

        let mem_path = PathBuf::from(":memory:");
        assert_eq!(
            TursoConnectOptions::from(&mem_path)
                .resolve_target()
                .expect(":memory: PathBuf"),
            DatabaseTarget::InMemory
        );
    }
}
