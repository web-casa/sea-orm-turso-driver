//! Concurrency-safe transaction ownership & savepoint state machine for `ProxyDatabaseTrait`.
//!
//! Design invariants:
//! 1. `TxSlot` is guarded by a short-lived `std::sync::Mutex` (NEVER held across `.await`),
//!    so synchronous `ProxyDatabaseTrait::start_rollback(&self)` (called from `Drop`) can
//!    always record rollback state without deadlocking or failing `try_lock`.
//! 2. `Notify::notified()` is registered and `.enable()`d BEFORE releasing `std::sync::Mutex<TxSlot>`
//!    to eliminate lost-wakeup deadlocks.
//! 3. Monotonic `tx_gen: u64` prevents ABA double-rollback races between async `Drop` cleanup
//!    and a newly started transaction.
//! 4. Non-transactional writes hold a cancellation-safe RAII [`NonTxOpGuard`] incrementing
//!    `active_non_tx_ops` BEFORE awaiting `writer_conn.lock()`, so cancelling a waiting future
//!    can never leak `active_non_tx_ops` or starve subsequent transactions.
//! 5. Failed/timed-out `begin()` calls are stacked per `TaskKey` in `failed_begins` so the
//!    caller never silently falls back to autocommit, never reads via `WalReadPool`, and never
//!    rolls back another task's transaction.
//! 6. Top-level transaction release is fail-closed: `owner` is only cleared once `COMMIT`/`ROLLBACK`
//!    succeeds or `conn.is_autocommit()` confirms no open transaction remains on the connection.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::error::TursoDriverError;

/// Upper bound on retained per-task transaction error strings to prevent unbounded growth
/// when callers use `TursoDatabase::connect` without draining `TursoHandle::take_last_tx_error`.
const MAX_LAST_TX_ERRORS: usize = 256;

/// Identifies the logical owner of an active `DatabaseTransaction`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TaskKey {
    Tokio(tokio::task::Id),
    Thread(ThreadId),
}

impl TaskKey {
    pub(crate) fn current() -> Self {
        match tokio::task::try_id() {
            Some(id) => Self::Tokio(id),
            None => Self::Thread(std::thread::current().id()),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct TxSlot {
    pub(crate) owner: Option<TaskKey>,
    pub(crate) tx_gen: u64,
    pub(crate) depth: u32,
    pub(crate) pending_savepoint_rollbacks: u32,
    /// Generation ID of a top-level transaction whose handle was dropped without commit/rollback
    /// (or whose rollback failed while the underlying connection was still non-autocommit).
    pub(crate) pending_top_rollback: Option<u64>,
    /// Number of in-flight non-transactional operations currently executing or queued on `writer_conn`.
    pub(crate) active_non_tx_ops: u32,
    /// Per-task stack of failed `begin()` errors (prevents silent autocommit fallback or foreign rollback).
    pub(crate) failed_begins: HashMap<TaskKey, Vec<String>>,
    /// Per-task count of cancelled nested `SAVEPOINT` `begin()` futures.
    /// Consumed ONLY by `start_rollback` so an orphaned cancellation can never short-circuit an outer `COMMIT`.
    pub(crate) cancelled_nested_begins: HashMap<TaskKey, u32>,
    /// Bounded FIFO queue of per-task last transaction lifecycle errors (`BEGIN` / `COMMIT` / `ROLLBACK`).
    pub(crate) last_tx_errors: VecDeque<(TaskKey, String)>,
}

impl TxSlot {
    fn push_failed_begin(&mut self, key: TaskKey, msg: String) {
        self.failed_begins.entry(key).or_default().push(msg);
    }

    fn pop_failed_begin(&mut self, key: TaskKey) -> Option<String> {
        let popped = self.failed_begins.get_mut(&key).and_then(Vec::pop);
        if self.failed_begins.get(&key).is_some_and(Vec::is_empty) {
            self.failed_begins.remove(&key);
        }
        popped
    }

    fn peek_failed_begin(&self, key: TaskKey) -> Option<String> {
        self.failed_begins
            .get(&key)
            .and_then(|stack| stack.last().cloned())
    }

    fn push_cancelled_nested_begin(&mut self, key: TaskKey) {
        *self.cancelled_nested_begins.entry(key).or_insert(0) += 1;
    }

    fn pop_cancelled_nested_begin(&mut self, key: TaskKey) -> bool {
        if let Some(count) = self.cancelled_nested_begins.get_mut(&key) {
            if *count > 0 {
                *count -= 1;
                if *count == 0 {
                    self.cancelled_nested_begins.remove(&key);
                }
                return true;
            }
        }
        false
    }

    fn set_last_tx_error(&mut self, key: TaskKey, msg: String) {
        self.remove_last_tx_error(key);
        if self.last_tx_errors.len() >= MAX_LAST_TX_ERRORS {
            self.last_tx_errors.pop_front();
        }
        self.last_tx_errors.push_back((key, msg));
    }

    fn remove_last_tx_error(&mut self, key: TaskKey) -> Option<String> {
        if let Some(pos) = self.last_tx_errors.iter().position(|(k, _)| *k == key) {
            self.last_tx_errors.remove(pos).map(|(_, msg)| msg)
        } else {
            None
        }
    }
}

/// Shared coordinator managing transaction ownership, savepoints, and writer isolation.
#[derive(Debug)]
pub(crate) struct TxCoordinator {
    pub(crate) slot: Mutex<TxSlot>,
    pub(crate) notify: Notify,
    pub(crate) writer_conn: AsyncMutex<turso::Connection>,
    pub(crate) tx_acquire_timeout: Duration,
    pub(crate) begin_sql: &'static str,
}

impl TxCoordinator {
    pub(crate) fn new(
        writer_conn: turso::Connection,
        tx_acquire_timeout: Duration,
        begin_sql: &'static str,
    ) -> Self {
        Self {
            slot: Mutex::new(TxSlot::default()),
            notify: Notify::new(),
            writer_conn: AsyncMutex::new(writer_conn),
            tx_acquire_timeout,
            begin_sql,
        }
    }

    pub(crate) fn lock_slot(&self) -> std::sync::MutexGuard<'_, TxSlot> {
        self.slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn is_current_task_in_tx(&self) -> bool {
        let key = TaskKey::current();
        let slot = self.lock_slot();
        slot.owner == Some(key) && slot.depth > 0
    }

    pub(crate) fn current_task_failed_begin(&self) -> Option<String> {
        let key = TaskKey::current();
        let slot = self.lock_slot();
        slot.peek_failed_begin(key)
    }

    pub(crate) fn active_tx_depth(&self) -> u32 {
        let slot = self.lock_slot();
        slot.depth
    }

    pub(crate) fn take_last_tx_error(&self) -> Option<String> {
        let key = TaskKey::current();
        let mut slot = self.lock_slot();
        slot.remove_last_tx_error(key)
    }

    pub(crate) fn record_tx_error(&self, key: TaskKey, msg: String) {
        let mut slot = self.lock_slot();
        slot.set_last_tx_error(key, msg);
    }

    fn release_or_keep_dirty(
        &self,
        conn: &turso::Connection,
        key: TaskKey,
        rollback_ok: bool,
        context_op: &'static str,
    ) {
        let is_clean = rollback_ok || conn.is_autocommit().unwrap_or(false);
        {
            let mut slot = self.lock_slot();
            if slot.owner == Some(key) {
                if is_clean {
                    slot.owner = None;
                    slot.depth = 0;
                    slot.pending_savepoint_rollbacks = 0;
                    slot.pending_top_rollback = None;
                    slot.cancelled_nested_begins.remove(&key);
                } else {
                    // Fail-closed: keep `pending_top_rollback` armed so no other caller can
                    // acquire a connection that still has an open transaction.
                    slot.pending_top_rollback = Some(slot.tx_gen);
                    slot.set_last_tx_error(
                        key,
                        format!(
                            "{context_op} left underlying Turso connection in an open transaction; retry rollback required"
                        ),
                    );
                }
            }
        }
        if is_clean {
            self.notify.notify_waiters();
        }
    }

    /// Flush a pending top-level `ROLLBACK` for `expected_gen` (if still matching).
    ///
    /// Fail-closed: if `ROLLBACK` fails and `conn.is_autocommit()` is still `false`,
    /// `pending_top_rollback` remains set and an error is returned rather than handing
    /// a dirty transaction connection to another caller.
    pub(crate) async fn flush_pending_top_rollback_if_needed(
        &self,
    ) -> Result<(), TursoDriverError> {
        let maybe_gen = {
            let slot = self.lock_slot();
            slot.pending_top_rollback
        };
        let Some(target_gen) = maybe_gen else {
            return Ok(());
        };

        let conn = self.writer_conn.lock().await;
        // Re-check generation under slot lock so we never roll back a newer transaction (ABA guard).
        let still_matches = {
            let slot = self.lock_slot();
            slot.pending_top_rollback == Some(target_gen)
        };
        if !still_matches {
            return Ok(());
        }

        let rollback_res = conn.execute("ROLLBACK", ()).await;
        let is_clean = rollback_res.is_ok() || conn.is_autocommit().unwrap_or(false);
        if let Err(err) = rollback_res {
            if is_clean {
                tracing::warn!(
                    %err,
                    tx_gen = target_gen,
                    "Turso top-level drop rollback reported error but connection is back in autocommit"
                );
            } else {
                tracing::error!(
                    %err,
                    tx_gen = target_gen,
                    "Turso top-level drop rollback failed and connection remains in transaction"
                );
                return Err(TursoDriverError::Transaction {
                    operation: "rollback",
                    reason: format!("Pending top-level ROLLBACK failed: {err}"),
                });
            }
        }

        {
            let mut slot = self.lock_slot();
            if slot.pending_top_rollback == Some(target_gen) {
                slot.owner = None;
                slot.depth = 0;
                slot.pending_savepoint_rollbacks = 0;
                slot.pending_top_rollback = None;
            }
        }
        self.notify.notify_waiters();
        Ok(())
    }

    /// Flush any deferred nested `SAVEPOINT` rollbacks on the held `writer_conn` before executing
    /// the next statement inside the current transaction.
    pub(crate) async fn flush_pending_savepoints_on_conn(
        &self,
        conn: &turso::Connection,
        key: TaskKey,
    ) -> Result<(), TursoDriverError> {
        loop {
            let sp_depth = {
                let slot = self.lock_slot();
                if slot.owner != Some(key) || slot.pending_savepoint_rollbacks == 0 {
                    None
                } else {
                    Some(slot.depth)
                }
            };

            let Some(depth) = sp_depth else {
                break;
            };

            if depth <= 1 {
                let mut slot = self.lock_slot();
                if slot.owner == Some(key) {
                    slot.pending_savepoint_rollbacks = 0;
                }
                break;
            }

            let sp = format!("sea_orm_sp_{depth}");
            let r1 = conn
                .execute(&format!("ROLLBACK TO SAVEPOINT {sp}"), ())
                .await;
            let r2 = conn.execute(&format!("RELEASE SAVEPOINT {sp}"), ()).await;

            // Always consume the dropped savepoint level so outer depth stays synchronized
            // with the already-dropped inner `DatabaseTransaction` handle.
            {
                let mut slot = self.lock_slot();
                if slot.owner == Some(key) {
                    slot.depth = slot.depth.saturating_sub(1);
                    slot.pending_savepoint_rollbacks =
                        slot.pending_savepoint_rollbacks.saturating_sub(1);
                }
            }

            r1.map_err(|e| TursoDriverError::Transaction {
                operation: "rollback_to_savepoint",
                reason: e.to_string(),
            })?;
            r2.map_err(|e| TursoDriverError::Transaction {
                operation: "release_savepoint_after_rollback",
                reason: e.to_string(),
            })?;
        }
        Ok(())
    }

    /// Begin a top-level transaction or nested `SAVEPOINT` for the current task.
    pub(crate) async fn begin(&self) {
        let key = TaskKey::current();
        let deadline = Instant::now().checked_add(self.tx_acquire_timeout);
        let mut guard = PendingBeginGuard {
            coordinator: self,
            key,
            claimed_top_gen: None,
            nested_in_progress: false,
            completed: false,
        };

        loop {
            if let Err(err) = self.flush_pending_top_rollback_if_needed().await {
                let msg = err.to_string();
                let mut slot = self.lock_slot();
                slot.push_failed_begin(key, msg.clone());
                slot.set_last_tx_error(key, msg);
                guard.completed = true;
                return;
            }

            enum Action {
                FlushTopRollback,
                StartTopLevel(u64),
                StartNested,
                Wait,
            }

            let notified = self.notify.notified();
            tokio::pin!(notified);

            let action = {
                let mut slot = self.lock_slot();
                if slot.pending_top_rollback.is_some() {
                    Action::FlushTopRollback
                } else if slot.owner == Some(key) {
                    Action::StartNested
                } else if slot.owner.is_none() && slot.active_non_tx_ops == 0 {
                    slot.tx_gen = slot.tx_gen.wrapping_add(1).max(1);
                    let gen_id = slot.tx_gen;
                    slot.owner = Some(key);
                    slot.depth = 1;
                    slot.pending_savepoint_rollbacks = 0;
                    slot.cancelled_nested_begins.remove(&key);
                    slot.remove_last_tx_error(key);
                    Action::StartTopLevel(gen_id)
                } else {
                    // Register wakeup BEFORE dropping std::sync::Mutex to prevent lost wakeups.
                    notified.as_mut().enable();
                    Action::Wait
                }
            };

            match action {
                Action::FlushTopRollback => {
                    continue;
                }
                Action::StartTopLevel(gen_id) => {
                    guard.claimed_top_gen = Some(gen_id);
                    let conn = self.writer_conn.lock().await;
                    if let Err(err) = conn.execute(self.begin_sql, ()).await {
                        let msg = format!("BEGIN failed: {err}");
                        tracing::error!(%err, "Turso top-level BEGIN failed");
                        {
                            let mut slot = self.lock_slot();
                            if slot.owner == Some(key) && slot.tx_gen == gen_id {
                                slot.owner = None;
                                slot.depth = 0;
                            }
                            slot.push_failed_begin(key, msg.clone());
                            slot.set_last_tx_error(key, msg);
                        }
                        self.notify.notify_waiters();
                    }
                    guard.completed = true;
                    return;
                }
                Action::StartNested => {
                    guard.nested_in_progress = true;
                    let conn = self.writer_conn.lock().await;
                    if let Err(err) = self.flush_pending_savepoints_on_conn(&conn, key).await {
                        let msg = err.to_string();
                        let mut slot = self.lock_slot();
                        slot.push_failed_begin(key, msg.clone());
                        slot.set_last_tx_error(key, msg);
                        guard.completed = true;
                        return;
                    }
                    let next_depth = {
                        let slot = self.lock_slot();
                        slot.depth + 1
                    };
                    let sp = format!("sea_orm_sp_{next_depth}");
                    if let Err(err) = conn.execute(&format!("SAVEPOINT {sp}"), ()).await {
                        let msg = format!("SAVEPOINT {sp} failed: {err}");
                        tracing::error!(%err, savepoint = %sp, "Turso SAVEPOINT failed");
                        let mut slot = self.lock_slot();
                        slot.push_failed_begin(key, msg.clone());
                        slot.set_last_tx_error(key, msg);
                    } else {
                        let mut slot = self.lock_slot();
                        if slot.owner == Some(key) {
                            slot.depth = next_depth;
                        }
                    }
                    guard.completed = true;
                    return;
                }
                Action::Wait => {
                    if let Some(dl) = deadline {
                        let now = Instant::now();
                        if now >= dl {
                            let msg = TursoDriverError::TransactionAcquireTimeout {
                                timeout_ms: self.tx_acquire_timeout.as_millis() as u64,
                            }
                            .to_string();
                            tracing::error!(
                                timeout_ms = self.tx_acquire_timeout.as_millis() as u64,
                                "Timed out waiting for Turso transaction slot"
                            );
                            let mut slot = self.lock_slot();
                            slot.push_failed_begin(key, msg.clone());
                            slot.set_last_tx_error(key, msg);
                            guard.completed = true;
                            return;
                        }
                        let _ = tokio::time::timeout(dl - now, notified).await;
                    } else {
                        notified.await;
                    }
                }
            }
        }
    }

    /// Commit the current task's transaction or release its innermost `SAVEPOINT`.
    pub(crate) async fn commit(&self) {
        let key = TaskKey::current();
        {
            let mut slot = self.lock_slot();
            if slot.pop_failed_begin(key).is_some() {
                // This task's begin() failed; do NOT touch another task's transaction.
                return;
            }
            if slot.owner != Some(key) || slot.depth == 0 {
                return;
            }
            // Clear any earlier unrelated tx error so `with_transaction` only sees errors
            // produced by THIS commit lifecycle call.
            slot.remove_last_tx_error(key);
        }

        let conn = self.writer_conn.lock().await;
        let flush_err = self
            .flush_pending_savepoints_on_conn(&conn, key)
            .await
            .err();

        let current_depth = {
            let slot = self.lock_slot();
            if slot.owner != Some(key) {
                return;
            }
            slot.depth
        };

        if let Some(err) = flush_err {
            let msg = err.to_string();
            self.record_tx_error(key, msg);
            if current_depth > 1 {
                let mut slot = self.lock_slot();
                if slot.owner == Some(key) {
                    slot.depth = slot.depth.saturating_sub(1);
                }
            } else {
                let rb_ok = conn.execute("ROLLBACK", ()).await.is_ok();
                self.release_or_keep_dirty(&conn, key, rb_ok, "COMMIT savepoint-flush cleanup");
            }
            return;
        }

        if current_depth > 1 {
            let sp = format!("sea_orm_sp_{current_depth}");
            if let Err(err) = conn.execute(&format!("RELEASE SAVEPOINT {sp}"), ()).await {
                let msg = format!("RELEASE SAVEPOINT {sp} failed: {err}");
                tracing::error!(%err, savepoint = %sp, "Turso RELEASE SAVEPOINT failed");
                let _ = conn
                    .execute(&format!("ROLLBACK TO SAVEPOINT {sp}"), ())
                    .await;
                let _ = conn.execute(&format!("RELEASE SAVEPOINT {sp}"), ()).await;
                self.record_tx_error(key, msg);
            }
            // Sea-ORM's `DatabaseTransaction::commit(mut self)` always consumes `self`, so
            // decrement depth unconditionally to keep the nesting stack synchronized.
            let mut slot = self.lock_slot();
            if slot.owner == Some(key) {
                slot.depth = slot.depth.saturating_sub(1);
            }
        } else {
            let commit_res = conn.execute("COMMIT", ()).await;
            let clean = match commit_res {
                Ok(_) => true,
                Err(err) => {
                    let msg = format!("COMMIT failed: {err}");
                    tracing::error!(%err, "Turso COMMIT failed; attempting ROLLBACK cleanup");
                    self.record_tx_error(key, msg);
                    conn.execute("ROLLBACK", ()).await.is_ok()
                }
            };
            self.release_or_keep_dirty(&conn, key, clean, "COMMIT");
        }
    }

    /// Explicitly roll back the current task's transaction or innermost `SAVEPOINT`.
    pub(crate) async fn rollback(&self) {
        let key = TaskKey::current();
        {
            let mut slot = self.lock_slot();
            if slot.pop_failed_begin(key).is_some() {
                return;
            }
            if slot.owner != Some(key) || slot.depth == 0 {
                return;
            }
            slot.remove_last_tx_error(key);
        }

        let conn = self.writer_conn.lock().await;
        if let Err(err) = self.flush_pending_savepoints_on_conn(&conn, key).await {
            self.record_tx_error(key, err.to_string());
        }

        let current_depth = {
            let slot = self.lock_slot();
            if slot.owner != Some(key) {
                return;
            }
            slot.depth
        };

        if current_depth > 1 {
            let sp = format!("sea_orm_sp_{current_depth}");
            let r1 = conn
                .execute(&format!("ROLLBACK TO SAVEPOINT {sp}"), ())
                .await;
            let r2 = conn.execute(&format!("RELEASE SAVEPOINT {sp}"), ()).await;
            if let Err(err) = r1.and(r2) {
                let msg = format!("ROLLBACK SAVEPOINT {sp} failed: {err}");
                tracing::error!(%err, savepoint = %sp, "Turso nested rollback failed");
                self.record_tx_error(key, msg);
            }
            // Sea-ORM's `DatabaseTransaction::rollback(mut self)` always consumes `self`.
            let mut slot = self.lock_slot();
            if slot.owner == Some(key) {
                slot.depth = slot.depth.saturating_sub(1);
            }
        } else {
            let rb_res = conn.execute("ROLLBACK", ()).await;
            let rb_ok = match rb_res {
                Ok(_) => true,
                Err(err) => {
                    let msg = format!("ROLLBACK failed: {err}");
                    tracing::error!(%err, "Turso top-level ROLLBACK failed");
                    self.record_tx_error(key, msg);
                    false
                }
            };
            self.release_or_keep_dirty(&conn, key, rb_ok, "ROLLBACK");
        }
    }

    /// Synchronous drop hook called by `DatabaseTransaction::drop`.
    /// Never panics even when dropped outside a Tokio runtime.
    pub(crate) fn start_rollback(self: &Arc<Self>) {
        let key = TaskKey::current();
        let spawn_top_rollback = {
            let mut slot = self.lock_slot();
            if slot.pop_cancelled_nested_begin(key) {
                return;
            }
            if slot.pop_failed_begin(key).is_some() {
                return;
            }
            if slot.owner.is_none() || slot.depth == 0 {
                return;
            }
            // Only allow rollback from the owning task, OR from a non-Tokio OS thread when
            // no OS-thread failed-begin handle could collide with this drop. Never let another
            // Tokio task (e.g. one whose `db.begin()` future was cancelled while waiting) roll
            // back the current owner's active transaction.
            if slot.owner != Some(key) {
                let foreign_thread_drop_is_unambiguous = matches!(key, TaskKey::Thread(_))
                    && !slot
                        .failed_begins
                        .keys()
                        .any(|k| matches!(k, TaskKey::Thread(_)));
                if !foreign_thread_drop_is_unambiguous {
                    tracing::debug!(
                        ?key,
                        owner = ?slot.owner,
                        "Ignoring DatabaseTransaction::drop from non-owning Tokio task"
                    );
                    return;
                }
            }
            let effective_depth = slot.depth.saturating_sub(slot.pending_savepoint_rollbacks);
            if effective_depth > 1 {
                slot.pending_savepoint_rollbacks += 1;
                false
            } else {
                slot.pending_top_rollback = Some(slot.tx_gen);
                true
            }
        };

        if spawn_top_rollback {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let coordinator = Arc::clone(self);
                handle.spawn(async move {
                    let _ = coordinator.flush_pending_top_rollback_if_needed().await;
                });
            } else {
                // Dropped outside a Tokio runtime: wake any waiting `begin()` / writer callers
                // immediately so they flush `pending_top_rollback` instead of waiting for timeout.
                self.notify.notify_waiters();
            }
        }
    }

    /// Acquire exclusive writer-connection access for either:
    /// - an active transaction belonging to the current task, OR
    /// - a non-transactional operation (waiting until any foreign transaction finishes so writes
    ///   never interleave into an open transaction).
    pub(crate) async fn acquire_writer_lease<'a>(
        &'a self,
    ) -> Result<WriterLease<'a>, TursoDriverError> {
        let key = TaskKey::current();
        let deadline = Instant::now().checked_add(self.tx_acquire_timeout);

        loop {
            self.flush_pending_top_rollback_if_needed().await?;

            let notified = self.notify.notified();
            tokio::pin!(notified);

            enum LeaseMode<'a> {
                FlushTopRollback,
                InOwnTx,
                NonTx(NonTxOpGuard<'a>),
                FailedBegin(String),
                Wait,
            }

            let mode = {
                let mut slot = self.lock_slot();
                if let Some(err_msg) = slot.peek_failed_begin(key) {
                    LeaseMode::FailedBegin(err_msg)
                } else if slot.pending_top_rollback.is_some() {
                    LeaseMode::FlushTopRollback
                } else if slot.owner == Some(key) {
                    LeaseMode::InOwnTx
                } else if slot.owner.is_none() {
                    slot.active_non_tx_ops += 1;
                    // Construct RAII guard BEFORE dropping `slot` and BEFORE any `.await`
                    // so cancelling `writer_conn.lock().await` can never leak `active_non_tx_ops`.
                    LeaseMode::NonTx(NonTxOpGuard { coordinator: self })
                } else {
                    notified.as_mut().enable();
                    LeaseMode::Wait
                }
            };

            match mode {
                LeaseMode::FlushTopRollback => {
                    continue;
                }
                LeaseMode::FailedBegin(reason) => {
                    return Err(TursoDriverError::Transaction {
                        operation: "begin",
                        reason,
                    });
                }
                LeaseMode::InOwnTx => {
                    let conn = self.writer_conn.lock().await;
                    self.flush_pending_savepoints_on_conn(&conn, key).await?;
                    return Ok(WriterLease {
                        conn,
                        _non_tx_guard: None,
                    });
                }
                LeaseMode::NonTx(guard) => {
                    let conn = self.writer_conn.lock().await;
                    return Ok(WriterLease {
                        conn,
                        _non_tx_guard: Some(guard),
                    });
                }
                LeaseMode::Wait => {
                    if let Some(dl) = deadline {
                        let now = Instant::now();
                        if now >= dl {
                            return Err(TursoDriverError::TransactionAcquireTimeout {
                                timeout_ms: self.tx_acquire_timeout.as_millis() as u64,
                            });
                        }
                        let _ = tokio::time::timeout(dl - now, notified).await;
                    } else {
                        notified.await;
                    }
                }
            }
        }
    }
}

/// Cancellation-safe RAII guard for an in-flight `TxCoordinator::begin()` future.
struct PendingBeginGuard<'a> {
    coordinator: &'a TxCoordinator,
    key: TaskKey,
    claimed_top_gen: Option<u64>,
    nested_in_progress: bool,
    completed: bool,
}

impl Drop for PendingBeginGuard<'_> {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let should_notify = {
            let mut slot = self.coordinator.lock_slot();
            if let Some(gen_id) = self.claimed_top_gen {
                if slot.owner == Some(self.key) && slot.tx_gen == gen_id {
                    // Arm pending top-level rollback so any partially executed BEGIN is cleanly
                    // rolled back (or cleared via is_autocommit() if BEGIN never ran).
                    slot.pending_top_rollback = Some(gen_id);
                    true
                } else {
                    false
                }
            } else if self.nested_in_progress {
                // Track in a dedicated `start_rollback`-only counter so the immediately following
                // inner DatabaseTransaction::drop does not roll back the outer transaction, while
                // guaranteeing an orphaned entry can NEVER short-circuit an outer COMMIT or query.
                slot.push_cancelled_nested_begin(self.key);
                false
            } else {
                false
            }
        };
        if should_notify {
            self.coordinator.notify.notify_waiters();
        }
    }
}

/// Cancellation-safe RAII reservation for `TxSlot::active_non_tx_ops`.
pub(crate) struct NonTxOpGuard<'a> {
    coordinator: &'a TxCoordinator,
}

impl Drop for NonTxOpGuard<'_> {
    fn drop(&mut self) {
        let should_notify = {
            let mut slot = self.coordinator.lock_slot();
            slot.active_non_tx_ops = slot.active_non_tx_ops.saturating_sub(1);
            slot.active_non_tx_ops == 0
        };
        if should_notify {
            self.coordinator.notify.notify_waiters();
        }
    }
}

/// RAII guard holding the serialized Turso writer connection and releasing `active_non_tx_ops`
/// on drop for non-transactional operations.
pub(crate) struct WriterLease<'a> {
    pub(crate) conn: tokio::sync::MutexGuard<'a, turso::Connection>,
    _non_tx_guard: Option<NonTxOpGuard<'a>>,
}
