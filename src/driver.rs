//! Core `ProxyDatabaseTrait` implementation, connection pool management, and [`TursoHandle`].

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use sea_orm::{
    Database, DatabaseConnection, DbBackend, DbErr, ProxyDatabaseTrait, ProxyExecResult, ProxyRow,
    RuntimeErr, Statement, TransactionTrait,
};
use tokio::sync::Mutex as AsyncMutex;
use turso::Value as TursoValue;

use crate::convert::{sea_value_to_turso, turso_row_to_proxy_row, RowDecodeContext};
use crate::error::TursoDriverError;
use crate::options::{DatabaseTarget, ReadConsistency, TursoConnectOptions, TypeMappingConfig};
use crate::sql::{
    contains_manual_tx_control, has_multiple_statements, is_insert_statement,
    is_sqlite_schema_probe_query, is_strictly_read_only_sql, is_upsert_statement,
    mentions_seaql_migrations,
};
use crate::tx::TxCoordinator;

/// Entry point for connecting Sea-ORM 2.0 to an embedded pure-Rust Turso database.
pub struct TursoDatabase;

impl TursoDatabase {
    /// Open a Turso database and return a standard Sea-ORM [`DatabaseConnection`].
    pub async fn connect(
        options: impl Into<TursoConnectOptions>,
    ) -> Result<DatabaseConnection, TursoDriverError> {
        let (db, _handle) = Self::connect_with_handle(options).await?;
        Ok(db)
    }

    /// Open a Turso database and return both the Sea-ORM [`DatabaseConnection`] and a
    /// [`TursoHandle`] for inspecting transaction errors, active depth, or running checked
    /// transactions that surface `COMMIT`-phase failures.
    pub async fn connect_with_handle(
        options: impl Into<TursoConnectOptions>,
    ) -> Result<(DatabaseConnection, TursoHandle), TursoDriverError> {
        let opts = options.into();
        let target = opts.validate()?;

        let turso_db = match &target {
            DatabaseTarget::InMemory => turso::Builder::new_local(":memory:")
                .build()
                .await
                .map_err(|e| TursoDriverError::Turso {
                    operation: "open_in_memory",
                    reason: e.to_string(),
                })?,
            DatabaseTarget::File(path) => {
                opts.ensure_parent_dir(path)?;
                let path_str = path
                    .to_str()
                    .ok_or_else(|| TursoDriverError::InvalidConfig {
                        field: "url",
                        reason: "Database path must be valid UTF-8".to_string(),
                    })?;
                turso::Builder::new_local(path_str)
                    .build()
                    .await
                    .map_err(|e| TursoDriverError::Turso {
                        operation: "open_local_file",
                        reason: e.to_string(),
                    })?
            }
        };

        let is_file_db = matches!(target, DatabaseTarget::File(_));
        let writer_conn = turso_db.connect().map_err(|e| TursoDriverError::Turso {
            operation: "connect_writer",
            reason: e.to_string(),
        })?;
        configure_connection(&writer_conn, &opts, is_file_db, true).await?;

        let readers = match (is_file_db, opts.read_consistency) {
            (true, ReadConsistency::WalReadPool { max_readers }) => {
                let mut pool = Vec::with_capacity(max_readers);
                for _ in 0..max_readers {
                    let rconn = turso_db.connect().map_err(|e| TursoDriverError::Turso {
                        operation: "connect_reader",
                        reason: e.to_string(),
                    })?;
                    configure_connection(&rconn, &opts, true, false).await?;
                    pool.push(AsyncMutex::new(rconn));
                }
                pool
            }
            _ => Vec::new(),
        };

        let coordinator = Arc::new(TxCoordinator::new(
            writer_conn,
            opts.tx_acquire_timeout,
            opts.tx_behavior.begin_sql(),
        ));

        let driver = Arc::new(TursoProxyDriver {
            _db: turso_db,
            coordinator: Arc::clone(&coordinator),
            readers,
            reader_rr: AtomicUsize::new(0),
            type_mapping: opts.type_mapping,
            block_in_place: opts.block_in_place && is_file_db,
        });

        let proxy_box: Box<dyn ProxyDatabaseTrait> = Box::new(SharedDriver(Arc::clone(&driver)));
        let db = Database::connect_proxy(DbBackend::Sqlite, Arc::new(proxy_box)).await?;
        let handle = TursoHandle {
            coordinator,
            db: db.clone(),
        };

        Ok((db, handle))
    }
}

async fn configure_connection(
    conn: &turso::Connection,
    opts: &TursoConnectOptions,
    is_file_db: bool,
    apply_journal_mode: bool,
) -> Result<(), TursoDriverError> {
    conn.busy_timeout(opts.busy_timeout)
        .map_err(|e| TursoDriverError::Turso {
            operation: "set_busy_timeout",
            reason: e.to_string(),
        })?;

    if is_file_db && apply_journal_mode {
        conn.pragma_update("journal_mode", opts.journal_mode.as_pragma_value())
            .await
            .map_err(|e| TursoDriverError::Turso {
                operation: "pragma_journal_mode",
                reason: e.to_string(),
            })?;
    }

    if is_file_db {
        conn.pragma_update("synchronous", opts.synchronous.as_pragma_value())
            .await
            .map_err(|e| TursoDriverError::Turso {
                operation: "pragma_synchronous",
                reason: e.to_string(),
            })?;
    }

    let fk_val = if opts.foreign_keys { "ON" } else { "OFF" };
    conn.pragma_update("foreign_keys", fk_val)
        .await
        .map_err(|e| TursoDriverError::Turso {
            operation: "pragma_foreign_keys",
            reason: e.to_string(),
        })?;

    Ok(())
}

/// Companion handle returned by [`TursoDatabase::connect_with_handle`] for inspecting
/// transaction lifecycle errors and running checked transactions.
///
/// # Task Affinity
/// Because Sea-ORM's `ProxyDatabaseTrait` does not pass a per-transaction handle token, an open
/// `DatabaseTransaction` is bound to the Tokio task (`tokio::task::try_id()`) that started it.
/// Always keep a transaction within the task that opened it—do not move an open
/// `DatabaseTransaction` across `tokio::spawn`.
#[derive(Clone, Debug)]
pub struct TursoHandle {
    coordinator: Arc<TxCoordinator>,
    db: DatabaseConnection,
}

impl TursoHandle {
    /// Take and clear the most recent transaction lifecycle error (`BEGIN`/`COMMIT`/`ROLLBACK`)
    /// recorded for the calling task, if any.
    pub fn take_last_tx_error(&self) -> Option<String> {
        self.coordinator.take_last_tx_error()
    }

    /// Return the current active transaction nesting depth (`0` = no active transaction).
    pub fn active_tx_depth(&self) -> u32 {
        self.coordinator.active_tx_depth()
    }

    /// Verify connectivity to the underlying Turso database.
    pub async fn ping(&self) -> Result<(), DbErr> {
        self.db.ping().await
    }

    /// Execute `f` inside a Sea-ORM transaction and ALSO check for any `COMMIT`-phase error
    /// that `ProxyDatabaseTrait::commit(&self) -> ()` cannot return directly.
    pub async fn with_transaction<T, E, F, Fut>(&self, f: F) -> Result<T, E>
    where
        F: FnOnce(sea_orm::DatabaseTransaction) -> Fut,
        Fut: Future<Output = Result<(sea_orm::DatabaseTransaction, T), E>>,
        E: From<DbErr>,
    {
        let _ = self.take_last_tx_error();
        let txn = self.db.begin().await?;
        if let Some(err) = self.take_last_tx_error() {
            return Err(E::from(DbErr::Exec(RuntimeErr::Internal(err))));
        }

        let (txn, value) = f(txn).await?;
        let _ = self.take_last_tx_error();
        txn.commit().await?;
        if let Some(err) = self.take_last_tx_error() {
            return Err(E::from(DbErr::Exec(RuntimeErr::Internal(err))));
        }
        Ok(value)
    }
}

/// Inner driver owning the Turso database, serialized writer/transaction coordinator, and optional
/// WAL read pool.
#[derive(Debug)]
pub struct TursoProxyDriver {
    _db: turso::Database,
    coordinator: Arc<TxCoordinator>,
    readers: Vec<AsyncMutex<turso::Connection>>,
    reader_rr: AtomicUsize,
    type_mapping: TypeMappingConfig,
    block_in_place: bool,
}

#[derive(Debug)]
struct SharedDriver(Arc<TursoProxyDriver>);

impl TursoProxyDriver {
    fn convert_params(statement: &Statement) -> Result<Vec<TursoValue>, DbErr> {
        match &statement.values {
            Some(values) => values.iter().map(sea_value_to_turso).collect(),
            None => Ok(Vec::new()),
        }
    }

    async fn run_query_on_conn(
        &self,
        conn: &turso::Connection,
        sql: &str,
        params: Vec<TursoValue>,
    ) -> Result<Vec<ProxyRow>, DbErr> {
        if has_multiple_statements(sql) {
            return Err(DbErr::Custom(
                "Multi-statement SQL is not supported in query(); execute statements individually"
                    .to_string(),
            ));
        }
        let decode_ctx = RowDecodeContext {
            is_seaql_migrations: mentions_seaql_migrations(sql),
            is_schema_probe: is_sqlite_schema_probe_query(sql),
        };
        let mut stmt = conn.prepare(sql).await.map_err(|e| {
            DbErr::Query(RuntimeErr::Internal(format!(
                "Turso prepare failed for query: {e}"
            )))
        })?;
        let columns = stmt.columns();
        let mut rows = stmt
            .query(params)
            .await
            .map_err(|e| DbErr::Query(RuntimeErr::Internal(format!("Turso query failed: {e}"))))?;

        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| {
            DbErr::Query(RuntimeErr::Internal(format!(
                "Turso row iteration failed: {e}"
            )))
        })? {
            out.push(turso_row_to_proxy_row(
                &columns,
                &row,
                &self.type_mapping,
                decode_ctx,
            )?);
        }
        Ok(out)
    }

    async fn run_execute_on_conn(
        &self,
        conn: &turso::Connection,
        sql: &str,
        params: Vec<TursoValue>,
    ) -> Result<ProxyExecResult, DbErr> {
        if has_multiple_statements(sql) {
            if !params.is_empty() {
                return Err(DbErr::Custom(
                    "Multi-statement SQL with bound parameters is not supported; execute statements individually".to_string(),
                ));
            }
            conn.execute_batch(sql).await.map_err(|e| {
                DbErr::Exec(RuntimeErr::Internal(format!(
                    "Turso execute_batch failed: {e}"
                )))
            })?;
            return Ok(ProxyExecResult::new(0, 0));
        }

        let before_rowid = conn.last_insert_rowid();
        let mut stmt = conn.prepare(sql).await.map_err(|e| {
            DbErr::Exec(RuntimeErr::Internal(format!(
                "Turso prepare failed for execute: {e}"
            )))
        })?;
        let rows_affected = stmt
            .execute(params)
            .await
            .map_err(|e| DbErr::Exec(RuntimeErr::Internal(format!("Turso execute failed: {e}"))))?;
        let after_rowid = conn.last_insert_rowid();

        let last_insert_id = if after_rowid > 0
            && (after_rowid != before_rowid
                || (rows_affected > 0 && is_insert_statement(sql) && !is_upsert_statement(sql)))
        {
            after_rowid as u64
        } else {
            0
        };

        Ok(ProxyExecResult::new(last_insert_id, rows_affected))
    }

    async fn maybe_offload<F, Fut, T>(&self, f: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = T>,
    {
        if self.block_in_place {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                    return tokio::task::block_in_place(|| handle.block_on(f()));
                }
            }
        }
        f().await
    }
}

#[async_trait]
impl ProxyDatabaseTrait for SharedDriver {
    async fn query(&self, statement: Statement) -> Result<Vec<ProxyRow>, DbErr> {
        if contains_manual_tx_control(&statement.sql) {
            return Err(DbErr::Custom(
                "Manual transaction-control SQL (BEGIN/COMMIT/ROLLBACK/SAVEPOINT/RELEASE) is not permitted via raw query; use TursoHandle::with_transaction(...) or Sea-ORM's TransactionTrait instead".to_string(),
            ));
        }

        let driver = &self.0;
        let params = TursoProxyDriver::convert_params(&statement)?;

        // Never route a task whose `begin()` failed to a WAL reader outside the transaction.
        if let Some(reason) = driver.coordinator.current_task_failed_begin() {
            return Err(DbErr::from(TursoDriverError::Transaction {
                operation: "begin",
                reason,
            }));
        }

        // Route strictly whitelisted read-only SELECTs to the WAL read pool ONLY when
        // the calling task is not inside an active transaction and readers are configured.
        if !driver.readers.is_empty()
            && !driver.coordinator.is_current_task_in_tx()
            && is_strictly_read_only_sql(&statement.sql)
        {
            let idx = driver.reader_rr.fetch_add(1, Ordering::Relaxed) % driver.readers.len();
            let reader = driver.readers[idx].lock().await;
            return driver
                .maybe_offload(|| driver.run_query_on_conn(&reader, &statement.sql, params))
                .await;
        }

        let lease = driver
            .coordinator
            .acquire_writer_lease()
            .await
            .map_err(DbErr::from)?;
        driver
            .maybe_offload(|| driver.run_query_on_conn(&lease.conn, &statement.sql, params))
            .await
    }

    async fn execute(&self, statement: Statement) -> Result<ProxyExecResult, DbErr> {
        if contains_manual_tx_control(&statement.sql) {
            return Err(DbErr::Custom(
                "Manual transaction-control SQL (BEGIN/COMMIT/ROLLBACK/SAVEPOINT/RELEASE) is not permitted via raw execute; use TursoHandle::with_transaction(...) or Sea-ORM's TransactionTrait instead".to_string(),
            ));
        }

        let driver = &self.0;
        let params = TursoProxyDriver::convert_params(&statement)?;
        let lease = driver
            .coordinator
            .acquire_writer_lease()
            .await
            .map_err(DbErr::from)?;
        driver
            .maybe_offload(|| driver.run_execute_on_conn(&lease.conn, &statement.sql, params))
            .await
    }

    async fn begin(&self) {
        self.0.coordinator.begin().await;
    }

    async fn commit(&self) {
        self.0.coordinator.commit().await;
    }

    async fn rollback(&self) {
        self.0.coordinator.rollback().await;
    }

    fn start_rollback(&self) {
        self.0.coordinator.start_rollback();
    }

    async fn ping(&self) -> Result<(), DbErr> {
        let driver = &self.0;
        let lease = driver
            .coordinator
            .acquire_writer_lease()
            .await
            .map_err(DbErr::from)?;
        let rows = driver
            .run_query_on_conn(&lease.conn, "SELECT 1 AS ok", Vec::new())
            .await?;
        if rows.len() == 1 {
            Ok(())
        } else {
            Err(DbErr::Conn(RuntimeErr::Internal(
                "Turso ping returned unexpected row count".to_string(),
            )))
        }
    }
}
