use super::{CancelTarget, Event, LogEvent, LogKind, Runner, Severity, format_duration};
use crate::connector::{Completion, wait_for_completion};
use crate::sync::LockExt as _;
use anyhow::Result;
use std::{
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

impl Runner {
    pub(super) fn idle_disconnect_deferred(&self, refresh: &mut Option<Option<u64>>) -> bool {
        if !self
            .profile
            .as_ref()
            .is_some_and(|profile| profile.lifecycle.keep_alive_seconds == 0)
        {
            return false;
        }
        let active = self
            .idle_guard
            .lock_unpoisoned()
            .as_ref()
            .and_then(|guard| guard());
        // Capture once at the idle deadline. A later refresh must not extend
        // an overdue session, even when there is no gap between refreshes.
        let waiting = refresh.get_or_insert(active);
        waiting.is_some() && *waiting == active
    }

    pub(super) fn idle_interval(&self) -> Option<Duration> {
        self.session.as_ref()?;
        let policy = &self.profile.as_ref()?.lifecycle;
        Some(Duration::from_secs(if policy.keep_alive_seconds == 0 {
            policy.idle_seconds
        } else {
            policy.keep_alive_seconds
        }))
    }

    pub(super) fn maintain(&mut self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let policy = &self.profile.as_ref().unwrap().lifecycle;
        if policy.keep_alive_seconds == 0 {
            self.disconnect();
            self.log(
                None,
                Severity::Info,
                LogKind::Disconnected,
                "Disconnected after idle timeout",
                None,
            );
            self.emit(Event::IdleDisconnected);
            return;
        }
        let sql = policy.keep_alive_sql.clone();
        self.cancelled.store(false, Ordering::SeqCst);
        self.emit(Event::KeepAliveStarted);
        let started = Instant::now();
        let result = self.keep_alive(&sql);
        let duration = started.elapsed();
        if let Err(error) = result {
            // A failed maintenance query must not repeat unattended.
            self.disconnect();
            let reason = crate::connector::error_message(&error);
            let message = format!("Keep-alive failed: {reason}");
            let mut event = LogEvent::new(
                None,
                Severity::Error,
                LogKind::KeepAliveFailed,
                format!(
                    "Keep-alive failed and closed the session: {reason} ({})",
                    format_duration(duration)
                ),
            )
            .with_sql(sql.clone());
            event.duration = Some(duration);
            self.emit_log(event);
            self.emit(Event::Error {
                message,
                disconnected: true,
                sign_in_required: false,
                statement_error: None,
            });
        } else {
            let mut event = LogEvent::new(
                None,
                Severity::Info,
                LogKind::KeepAliveCompleted,
                format!("Keep-alive completed ({})", format_duration(duration)),
            )
            .with_sql(sql);
            event.duration = Some(duration);
            self.emit_log(event);
            self.emit(Event::KeepAliveFinished);
        }
    }

    fn keep_alive(&mut self, sql: &str) -> Result<()> {
        anyhow::ensure!(!self.stopped.load(Ordering::SeqCst), "Disconnect requested");
        if let Some(profile) = &self.profile {
            profile.check_read_only(sql)?;
        }
        let previous_target = {
            let mut state = self.target.lock_unpoisoned();
            state.transport_aborted = false;
            state.target.take()
        };
        let result = (|| -> Result<()> {
            if let Some(transport) = self.session_ref()?.transport_cancellation() {
                let mut state = self.target.lock_unpoisoned();
                if self.cancelled.load(Ordering::SeqCst) || self.stopped.load(Ordering::SeqCst) {
                    state.transport_aborted = true;
                    drop(state);
                    transport.abort_transport();
                    anyhow::bail!("Keep-alive was cancelled");
                }
                state.target = Some(CancelTarget::Transport(transport));
            }
            let cancellation = self.session_mut()?.execute_keep_alive(sql)?;
            let (was_aborted, stop) = {
                let mut state = self.target.lock_unpoisoned();
                let was_aborted = state.transport_aborted;
                state.target = Some(CancelTarget::Operation(cancellation.clone()));
                (
                    was_aborted,
                    self.cancelled.load(Ordering::SeqCst) || self.stopped.load(Ordering::SeqCst),
                )
            };
            if was_aborted {
                anyhow::bail!("Keep-alive was cancelled");
            }
            if stop {
                cancellation.cancel()?;
            }
            match wait_for_completion(self.session_mut()?, None)? {
                Completion::Finished { .. } => Ok(()),
                Completion::Cancelled => anyhow::bail!("Keep-alive was cancelled"),
            }
        })();
        let closed = self.session_mut()?.close_keep_alive();
        let transport_aborted = {
            let mut state = self.target.lock_unpoisoned();
            let aborted = state.transport_aborted;
            state.target = if aborted { None } else { previous_target };
            state.transport_aborted = false;
            aborted
        };
        let result = result.map_err(|error| {
            if transport_aborted || error.is::<crate::export::Cancelled>() {
                anyhow::anyhow!("Keep-alive was cancelled")
            } else {
                error
            }
        });
        result.and(closed)
    }
}
