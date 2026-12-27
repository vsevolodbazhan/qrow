//! The window as the host of the MCP [`Service`]: it supplies connections,
//! sign-ins and cached metadata, and shows what clients do.
use super::*;
use crate::{
    activity::ActivityEntry,
    mcp::{Error, Host, Metadata, NewTab, Service, StartedRefresh, Wake},
};
use serde_json::Value;
use std::path::Path;

/// More tabs than a user opens. It stops a client that opens tabs in a loop.
const MAX_CONNECTION_TABS: usize = 100;

/// The toast about the last tab of a client. A new one replaces it.
struct TabNotice;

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

    fn open_tab(&mut self, tab: NewTab) -> Result<(), Error> {
        let open = self
            .qrow
            .tabs
            .iter()
            .filter_map(|open| open.saved.profile)
            .chain(self.qrow.mcp_tabs.iter().map(|waiting| waiting.connection))
            .filter(|connection| *connection == tab.connection)
            .count();
        if open >= MAX_CONNECTION_TABS {
            return Err(
                "The connection has too many query tabs. Ask the user to close some.".into(),
            );
        }
        self.qrow.mcp_tabs.push(tab);
        Ok(())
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

    pub(super) fn tick_mcp(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Duration> {
        let delay = self.with_mcp(cx, |service, host| service.tick(host));
        for tab in std::mem::take(&mut self.mcp_tabs) {
            self.add_mcp_tab(tab, window, cx);
        }
        delay
    }

    /// Adds the tab of a client behind the selected tab, so that the user can
    /// continue to type. A toast tells about it.
    fn add_mcp_tab(&mut self, tab: NewTab, window: &mut Window, cx: &mut Context<Self>) {
        let title = tab.title.as_deref().unwrap_or_default();
        let index = self.add_titled_tab(tab.connection, title, tab.sql, window, cx);
        self.changed(cx);
        let saved = &self.tabs[index].saved;
        let id = saved.id;
        let owner = cx.weak_entity();
        let show = toast::ToastAction {
            id: "show-mcp-tab",
            label: "Show tab",
            primary: false,
            on_click: std::rc::Rc::new(move |window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if !this.dialog_open() {
                        this.activity_event(
                            &activity_view::ActivityViewEvent::ShowTab(id),
                            window,
                            cx,
                        );
                    }
                });
            }),
        };
        let client = tab.client.as_deref().unwrap_or("An MCP client");
        window.push_notification(
            toast::notice_with_actions(
                toast::NotificationType::Info,
                "mcp-tab-opened",
                format!("{client} opened a query tab"),
                None,
                Some(saved.title.clone().into()),
                vec![show],
            )
            .id::<TabNotice>(),
            cx,
        );
    }
}
