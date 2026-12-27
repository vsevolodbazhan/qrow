//! The window as the host of the MCP [`Service`]: it supplies connections,
//! sign-ins and cached metadata, and shows what clients do.
use super::*;
use crate::{
    activity::ActivityEntry,
    mcp::{Host, Metadata, Service, StartedRefresh, Wake},
};
use serde_json::Value;
use std::path::Path;

struct WindowHost<'a, 'b> {
    qrow: &'a mut Qrow,
    cx: &'a mut Context<'b, Qrow>,
}

impl Host for WindowHost<'_, '_> {
    fn profiles(&self) -> &[Profile] {
        &self.qrow.profiles
    }

    fn wake(&self) -> Wake {
        let wake = self.qrow.wake.clone();
        Arc::new(move || {
            let _ = wake.try_send(());
        })
    }

    fn worker(&self) -> Worker {
        Worker::with_connector(
            self.wake(),
            self.qrow.connector.clone(),
            self.qrow.credential_provider(),
        )
    }

    fn sign_in_pending(&self, sign_in: Uuid) -> bool {
        self.qrow.sign_in_changing(sign_in) || self.qrow.sign_in_needs_browser(sign_in)
    }

    fn metadata(
        &mut self,
        tool: &str,
        arguments: &Value,
        started: Option<&StartedRefresh>,
    ) -> Metadata {
        self.qrow.mcp_metadata(tool, arguments, started, self.cx)
    }

    fn record(&mut self, connection: Uuid, entry: ActivityEntry) {
        self.qrow.record_activity(connection, entry, self.cx);
    }

    fn changed(&mut self) {
        self.cx.notify();
    }
}

impl Qrow {
    /// Runs `f` with the service and the window as its host. The window has a
    /// default service during the call, so a [`Host`] method must not use it.
    fn with_mcp<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Service, &mut WindowHost) -> R,
    ) -> R {
        let mut service = std::mem::take(&mut self.mcp);
        let result = f(&mut service, &mut WindowHost { qrow: self, cx });
        self.mcp = service;
        result
    }

    pub(super) fn restore_mcp(&mut self, local: Option<&Path>, cx: &mut Context<Self>) {
        self.with_mcp(cx, |service, host| service.restore(local, host));
    }

    pub(super) fn set_mcp(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.with_mcp(cx, |service, host| service.set_enabled(enabled, host));
    }

    pub(super) fn allow_mcp(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.with_mcp(cx, |service, host| service.allow(id, host));
    }

    pub(super) fn revoke_mcp(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.with_mcp(cx, |service, host| service.revoke(id, host));
    }

    /// Deletes what MCP clients did on the connection from this computer.
    pub(super) fn forget_mcp_history(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.with_mcp(cx, |service, host| service.forget_history(id, host));
    }

    /// Starts or fails MCP queries waiting on the OIDC browser sign-in `id`.
    pub(super) fn finish_mcp_sign_in_waits(
        &mut self,
        id: Uuid,
        ended: &Result<(), Option<String>>,
        cx: &mut Context<Self>,
    ) {
        self.with_mcp(cx, |service, host| service.finish_sign_in(id, ended, host));
    }

    pub(super) fn tick_mcp(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        self.with_mcp(cx, |service, host| service.tick(host))
    }
}
