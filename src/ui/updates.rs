//! Update checks of release builds, their toasts, and Restart to update.
//!
//! A release build checks once a day while **Check Automatically** is on.
//! A copy that installs updates itself downloads and verifies the new
//! version in the background, then offers a restart. Other copies show how
//! to update them. The Updates button of the status bar shows the state and
//! checks on request.

use super::status_dot::DotStatus;
use super::status_tooltip::StatusTooltip;
use super::toast::{self, NotificationType};
use super::*;
use crate::logs::Severity;
use crate::update::{self, Download, Manager, Setup, Updater, Version};
use gpui_kit::assets::IconName as AssetIconName;
use gpui_kit::component::Icon;
use gpui_kit::component::notification::Notification;
use std::rc::Rc;

/// The first automatic check waits until the window has settled.
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
/// How often the timer looks at the time of the last check, so that a
/// change of the settings applies soon.
const TICK: Duration = Duration::from_secs(60);
/// Ticks that a failed check waits before the next try: an hour.
const RETRY_TICKS: u32 = 60;
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The ticks to skip so that the next try comes after `wait`.
fn retry_ticks(wait: Duration) -> u32 {
    let ticks = wait.as_secs().div_ceil(TICK.as_secs());
    u32::try_from(ticks).unwrap_or(u32::MAX).clamp(1, 24 * 60)
}

/// `wait` in whole minutes, rounded up, for example "3 minutes".
fn minutes(wait: Duration) -> String {
    match wait.as_secs().div_ceil(60).max(1) {
        1 => "1 minute".into(),
        count => format!("{count} minutes"),
    }
}

/// The update state of the window.
#[derive(Default)]
pub(super) struct Updates {
    setup: Option<Arc<Setup>>,
    trust: crate::tls::Trust,
    updater: Option<Arc<Updater>>,
    pub(super) status: Status,
    /// Wall-clock time, so that time asleep counts toward the next check.
    last_check: Option<std::time::SystemTime>,
    /// The newest version that a toast announced, so it shows once.
    announced: Option<Version>,
    /// Ticks to skip before the retry of a failed check.
    retry_after: u32,
    /// The last check or download failed; the next due tick tries again.
    failed_since_check: bool,
    /// The other channel that a switch waits for, after a check found no
    /// release of it that is newer than the running build.
    waiting_for: Option<update::Channel>,
    /// Set while Qrow quits to start the installed version.
    pub(super) restarting: bool,
    /// What to do at the exit after an install: restart or run an installer.
    finish: Option<update::Finish>,
    /// The channel of the check that runs or ran last.
    checked_channel: Option<update::Channel>,
    /// The update that the last Restart to update did not install, until the
    /// window reports it.
    failed_install: Option<update::FailedInstall>,
    /// True while startup download cleanup is still running on a background thread.
    cleanup_in_flight: bool,
    /// True when the user triggered a manual check while startup cleanup was running.
    pending_manual_check: bool,
}

#[derive(Clone, Default)]
pub(super) enum Status {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading(Version),
    Ready(Arc<Download>),
    Installing(Version),
    /// The new version is in place and starts at the next launch.
    Installed(Version),
    /// A newer version that another program or the user installs.
    Available(Version),
    Failed(String),
}

impl Updates {
    pub(super) fn new(setup: Option<Arc<Setup>>, trust: &crate::tls::Trust) -> Self {
        Self {
            setup,
            trust: trust.clone(),
            updater: None,
            ..Self::default()
        }
    }

    /// True when this copy can check for updates.
    pub(super) fn enabled(&self) -> bool {
        self.setup.is_some()
    }

    fn busy(&self) -> bool {
        matches!(
            self.status,
            Status::Checking | Status::Downloading(_) | Status::Installing(_)
        )
    }

    /// The state after the last check, or `None` before any check.
    pub(super) fn summary(&self) -> Option<String> {
        Some(match &self.status {
            Status::Idle => return None,
            Status::Checking => "Checking for updates…".into(),
            Status::UpToDate => match (&self.setup, self.waiting_for) {
                (Some(_), Some(channel)) => format!(
                    "Switches to {} with the next {} release.",
                    channel_name(channel),
                    channel_name(channel).to_lowercase()
                ),
                _ => "Qrow is up to date.".into(),
            },
            Status::Downloading(version) => format!("Downloading Qrow {version}…"),
            Status::Ready(download) => format!("Qrow {} is ready to install.", download.version),
            Status::Installing(version) => format!("Installing Qrow {version}…"),
            Status::Installed(version) => format!("Qrow {version} starts after a restart."),
            Status::Available(version) => format!("Qrow {version} is available."),
            Status::Failed(failure) => failure.clone(),
        })
    }

    /// How to install an available version on this copy.
    pub(super) fn instruction(&self) -> Option<String> {
        let Status::Available(version) = &self.status else {
            return None;
        };
        let install = &self.setup.as_ref()?.install;
        Some(match install {
            update::Install::Managed(Manager::Homebrew { cask }) => {
                format!("Run brew upgrade --cask {cask} to install Qrow {version}.")
            }
            update::Install::Managed(Manager::Scoop { app }) => {
                format!("Run scoop update {app} to install Qrow {version}.")
            }
            update::Install::Managed(Manager::Flatpak) => {
                format!("Update to Qrow {version} with Flatpak.")
            }
            update::Install::Managed(Manager::Snap) => {
                format!("Update to Qrow {version} with Snap.")
            }
            _ => format!("Download Qrow {version} from GitHub."),
        })
    }

    /// The command that updates this copy, for a Copy command action.
    fn command(&self) -> Option<String> {
        match &self.setup.as_ref()?.install {
            update::Install::Managed(Manager::Homebrew { cask }) => {
                Some(format!("brew upgrade --cask {cask}"))
            }
            update::Install::Managed(Manager::Scoop { app }) => Some(format!("scoop update {app}")),
            _ => None,
        }
    }

    pub(super) fn can_restart(&self) -> bool {
        matches!(self.status, Status::Ready(_) | Status::Installed(_))
    }

    /// The dot of the status bar button: news that needs the user.
    pub(super) fn dot(&self) -> Option<DotStatus> {
        match self.status {
            Status::Idle | Status::UpToDate => None,
            Status::Checking | Status::Downloading(_) | Status::Installing(_) => {
                Some(DotStatus::Working)
            }
            Status::Available(_) => Some(DotStatus::Attention),
            Status::Ready(_) | Status::Installed(_) => Some(DotStatus::Ready),
            Status::Failed(_) => Some(DotStatus::Error),
        }
    }

    /// The status line of the tooltip of the Updates button.
    pub(super) fn status_line(&self) -> String {
        self.summary().unwrap_or_else(|| match &self.setup {
            Some(setup) => format!("Qrow {} is installed.", setup.current),
            None => String::new(),
        })
    }
}

pub(super) fn channel_name(channel: update::Channel) -> &'static str {
    match channel {
        update::Channel::Stable => "Stable",
        update::Channel::Nightly => "Nightly",
    }
}

impl Qrow {
    /// The channel that updates follow. Only a copy that installs updates
    /// itself can switch; a package manager decides the channel of others.
    pub(super) fn update_channel(&self) -> update::Channel {
        let Some(setup) = &self.updates.setup else {
            return update::Channel::Stable;
        };
        match self.settings.update_channel {
            Some(channel) if setup.installs_updates() => channel,
            _ => setup.current.channel(),
        }
    }

    /// Follows `channel` from the next check, which comes within a minute.
    pub(super) fn set_update_channel(&mut self, channel: update::Channel, cx: &mut Context<Self>) {
        if self.update_channel() == channel {
            return;
        }
        self.settings.update_channel = Some(channel);
        self.updates.last_check = None;
        self.updates.announced = None;
        self.updates.waiting_for = None;
        // An update of the other channel is not wanted any more. Files that
        // an install already replaced stay: the restart starts them. A
        // check or download that runs now is ignored when it ends.
        let other = |version: &Version| version.channel() != channel;
        let discard = match &self.updates.status {
            Status::Idle | Status::UpToDate | Status::Failed(_) => true,
            Status::Ready(download) => other(&download.version),
            Status::Available(version) => other(version),
            Status::Installed(version) => {
                other(version) && matches!(self.updates.finish, Some(update::Finish::Run(_)))
            }
            Status::Checking | Status::Downloading(_) | Status::Installing(_) => false,
        };
        if discard {
            self.updates.status = Status::Idle;
            self.updates.finish = None;
        }
        self.changed(cx);
    }

    /// True when this copy can choose its channel.
    pub(super) fn can_switch_channel(&self) -> bool {
        self.updates
            .setup
            .as_ref()
            .is_some_and(|setup| setup.installs_updates())
    }

    /// Starts the daily check. The timer runs for the life of the window and
    /// reads the setting at each tick, so the switch applies at once.
    pub(super) fn start_update_checks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.updates.setup.clone() else {
            return;
        };
        self.updates.cleanup_in_flight = true;
        let cleanup = cx
            .background_executor()
            .spawn(async move { setup.clean_downloads() });
        cx.spawn_in(window, async move |weak, cx| {
            let failed = cleanup.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.updates.cleanup_in_flight = false;
                if let Some(failed) = failed {
                    if matches!(this.updates.status, Status::Idle) {
                        this.updates.status =
                            Status::Failed(format!("Qrow {} did not install.", failed.version));
                    }
                    this.updates.failed_install = Some(failed);
                    this.report_failed_install(window, cx);
                    cx.notify();
                }
                if std::mem::take(&mut this.updates.pending_manual_check) {
                    this.check_for_updates(true, window, cx);
                }
            });
            cx.background_executor().timer(FIRST_CHECK_DELAY).await;
            loop {
                let checked = weak.update_in(cx, |this, window, cx| {
                    // A failed check waits some ticks. A clock set back also
                    // makes a check due.
                    let waiting = this.updates.retry_after > 0;
                    this.updates.retry_after = this.updates.retry_after.saturating_sub(1);
                    let old = this
                        .updates
                        .last_check
                        .is_none_or(|last| match last.elapsed() {
                            Ok(age) => age >= CHECK_INTERVAL,
                            Err(_) => true,
                        });
                    let due = !waiting && (old || this.updates.failed_since_check);
                    if this.settings.check_for_updates && due {
                        this.check_for_updates(false, window, cx);
                    }
                });
                if checked.is_err() {
                    break;
                }
                cx.background_executor().timer(TICK).await;
            }
        })
        .detach();
    }

    /// Looks for a newer release. A manual check reports its result in a
    /// toast; an automatic check only shows a toast when there is news.
    pub(super) fn check_for_updates(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(setup) = self.updates.setup.clone() else {
            return;
        };
        if self.updates.cleanup_in_flight {
            if manual {
                self.updates.pending_manual_check = true;
            }
            return;
        }
        // A found update stays until the restart; a later check would only
        // download it again.
        if self.updates.busy() || (!manual && self.updates.can_restart()) {
            return;
        }
        if manual && self.updates.can_restart() {
            cx.notify();
            return;
        }
        self.updates.status = Status::Checking;
        self.updates.last_check = Some(std::time::SystemTime::now());
        self.updates.failed_since_check = false;
        cx.notify();
        let current = setup.current.clone();
        let channel = self.update_channel();
        self.updates.checked_channel = Some(channel);
        let existing_updater = self.updates.updater.clone();
        let trust = self.updates.trust.clone();
        let check = cx.background_executor().spawn(async move {
            let updater = match existing_updater {
                Some(updater) => updater,
                None => match Updater::new(setup.source.clone(), &trust) {
                    Ok(updater) => Arc::new(updater),
                    Err(error) => {
                        eprintln!("Update checks are off: {error:#}");
                        return (None, Err(error));
                    }
                },
            };
            let result = updater.check(&current, channel);
            (Some(updater), result)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (updater, result) = check.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                if let Some(updater) = updater {
                    this.updates.updater = Some(updater);
                    this.finish_update_check(result, manual, window, cx);
                } else {
                    this.updates.setup = None;
                    this.updates.status = Status::Idle;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn finish_update_check(
        &mut self,
        result: anyhow::Result<Option<update::Candidate>>,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(setup), Some(updater)) =
            (self.updates.setup.clone(), self.updates.updater.clone())
        else {
            return;
        };
        // The channel changed during the check: the next tick checks again.
        if self.updates.checked_channel != Some(self.update_channel()) {
            self.updates.status = Status::Idle;
            self.updates.last_check = None;
            cx.notify();
            return;
        }
        match result {
            Ok(None) => {
                self.updates.status = Status::UpToDate;
                let channel = self.update_channel();
                // A switch to the other channel waits for a release of it
                // that is newer than this build.
                self.updates.waiting_for = (channel != setup.current.channel()).then_some(channel);
                let text = match self.updates.waiting_for {
                    Some(channel) => format!(
                        "No {} release is newer than Qrow {} yet",
                        channel_name(channel),
                        setup.current
                    ),
                    None => format!("Qrow {} is up to date", setup.current),
                };
                // A toast answers a check that the user asked for.
                if manual {
                    let (kind, detail) = match self.updates.waiting_for {
                        Some(_) => (NotificationType::Info, format!("{text}.")),
                        None => (
                            NotificationType::Success,
                            format!("Qrow {} is the latest version.", setup.current),
                        ),
                    };
                    window.push_notification(
                        toast::notice(kind, "update-up-to-date", "Up to date", Some(detail.into()))
                            .id::<UpdateNotice>(),
                        cx,
                    );
                }
                self.log_update(Severity::Info, text, cx);
            }
            Ok(Some(candidate)) if setup.installs_updates() => {
                self.updates.waiting_for = None;
                self.updates.status = Status::Downloading(candidate.version.clone());
                if let Some(toast) = manual
                    .then(|| progress_toast(&self.updates.status))
                    .flatten()
                {
                    window.push_notification(toast, cx);
                }
                self.log_update(
                    Severity::Info,
                    format!("Downloading Qrow {}", candidate.version),
                    cx,
                );
                let download = cx.background_executor().spawn(async move {
                    updater.download(&candidate, &setup.install, &setup.arch, &setup.downloads)
                });
                cx.spawn_in(window, async move |weak, cx| {
                    let result = download.await;
                    let _ = weak.update_in(cx, |this, window, cx| {
                        this.finish_update_download(result, manual, window, cx)
                    });
                })
                .detach();
            }
            Ok(Some(candidate)) => {
                let version = candidate.version;
                self.updates.status = Status::Available(version.clone());
                let instruction = self.updates.instruction().unwrap_or_default();
                self.log_update(
                    Severity::Info,
                    format!("Update available. {instruction}"),
                    cx,
                );
                if manual {
                    // Answer the request even if a toast already announced it.
                    self.updates.announced = None;
                }
                self.announce_update(&version, &setup, window, cx);
            }
            Err(error) if error.is::<update::RateLimited>() => {
                // Other programs on this network can use up GitHub's limit.
                // Nothing is wrong with Qrow, so this is not an error; the
                // next try waits until GitHub accepts requests again.
                let wait = error
                    .downcast_ref::<update::RateLimited>()
                    .and_then(|limited| limited.retry_in);
                eprintln!("Update check failed: {error:#}");
                let again = match wait {
                    Some(wait) => format!("Try again in {}.", minutes(wait)),
                    None => "Try again later.".into(),
                };
                self.log_update(
                    Severity::Info,
                    format!("Could not check for updates: {error:#}. {again}"),
                    cx,
                );
                self.updates.retry_after = wait.map_or(RETRY_TICKS, retry_ticks);
                self.updates.failed_since_check = true;
                self.updates.status = if manual {
                    window.push_notification(
                        toast::notice(
                            NotificationType::Warning,
                            "update-check-rate-limited",
                            "Could not check for updates",
                            Some(
                                format!("GitHub limits requests from this network. {again}").into(),
                            ),
                        )
                        .id::<UpdateNotice>(),
                        cx,
                    );
                    Status::Failed(
                        "GitHub limits requests from this network. Try again later.".into(),
                    )
                } else {
                    Status::Idle
                };
            }
            Err(error) => {
                // An automatic check fails quietly, for example offline, and
                // runs again at the next tick instead of the next day.
                eprintln!("Update check failed: {error:#}");
                // A failed automatic check is not an unseen error: offline,
                // it would come back every hour.
                let severity = if manual {
                    Severity::Error
                } else {
                    Severity::Info
                };
                self.log_update(
                    severity,
                    format!("Could not check for updates: {error:#}"),
                    cx,
                );
                self.updates.retry_after = RETRY_TICKS;
                self.updates.failed_since_check = true;
                self.updates.status = if manual {
                    window.push_notification(
                        toast::error(
                            "update-check-failed",
                            "Could not check for updates",
                            "Check the network connection and try again.",
                        )
                        .id::<UpdateNotice>(),
                        cx,
                    );
                    Status::Failed("Could not check for updates. Try again later.".into())
                } else {
                    Status::Idle
                };
            }
        }
        cx.notify();
    }

    /// Ends a download. After a manual check, a toast replaces the progress
    /// toast with the result.
    fn finish_update_download(
        &mut self,
        result: anyhow::Result<Download>,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The channel changed during the download: drop it.
        if let Ok(download) = &result
            && download.version.channel() != self.update_channel()
        {
            self.updates.status = Status::Idle;
            self.updates.last_check = None;
            cx.notify();
            return;
        }
        match result {
            Ok(download) => {
                let version = download.version.clone();
                self.log_update(
                    Severity::Info,
                    format!("Downloaded and verified Qrow {version}"),
                    cx,
                );
                self.updates.status = Status::Ready(Arc::new(download));
                if manual || self.updates.announced.as_ref() != Some(&version) {
                    self.updates.announced = Some(version.clone());
                    window.push_notification(ready_toast(&version, cx.weak_entity()), cx);
                }
            }
            Err(error) => {
                eprintln!("Update download failed: {error:#}");
                self.log_update(
                    Severity::Error,
                    format!("Could not download the update: {error:#}"),
                    cx,
                );
                self.updates.retry_after = RETRY_TICKS;
                self.updates.failed_since_check = true;
                self.updates.status =
                    Status::Failed("Could not download the update. Try again later.".into());
                if manual {
                    window.push_notification(
                        toast::error(
                            "update-download-failed",
                            "Could not download the update",
                            "Check the network connection and try again.",
                        )
                        .id::<UpdateNotice>(),
                        cx,
                    );
                }
            }
        }
        cx.notify();
    }

    fn announce_update(
        &mut self,
        version: &Version,
        setup: &Setup,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.updates.announced.as_ref() == Some(version) {
            return;
        }
        self.updates.announced = Some(version.clone());
        let detail = self.updates.instruction().map(SharedString::from);
        let action = match self.updates.command() {
            Some(command) => toast::ToastAction {
                id: "update-copy-command",
                label: "Copy command",
                primary: false,
                on_click: Rc::new(move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(command.clone()))
                }),
            },
            None => {
                let page = setup.release_page(version);
                toast::ToastAction {
                    id: "update-open-release",
                    label: "Open release",
                    primary: false,
                    on_click: Rc::new(move |_, cx| cx.open_url(&page)),
                }
            }
        };
        let toast = toast::notice_with_actions(
            NotificationType::Info,
            "update-available",
            "Update available",
            None,
            detail,
            vec![action],
        );
        window.push_notification(toast.id::<UpdateNotice>().autohide(true), cx);
    }

    /// Reports an update that the last Restart to update did not install: the
    /// Windows installer quit before it replaced Qrow.
    fn report_failed_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(failed), Some(setup)) = (
            self.updates.failed_install.take(),
            self.updates.setup.clone(),
        ) else {
            return;
        };
        let version = failed.version;
        let text = format!(
            "Qrow {version} did not install. The installer quit before it replaced Qrow {}.",
            setup.current
        );
        let logged = match &failed.log {
            Some(log) => format!("{text} Installer log: {}", log.display()),
            None => text.clone(),
        };
        self.log_update(Severity::Error, logged, cx);
        let actions = failed
            .log
            .map(|log| toast::ToastAction {
                id: "update-install-log",
                label: toast::REVEAL_LABEL,
                primary: false,
                on_click: Rc::new(move |_, cx| cx.reveal_path(&log)),
            })
            .into_iter()
            .collect();
        let toast = toast::notice_with_actions(
            NotificationType::Error,
            "update-install-failed",
            "Update did not install",
            None,
            Some(text.into()),
            actions,
        );
        window.push_notification(toast.id::<UpdateNotice>().autohide(true), cx);
        cx.notify();
    }

    /// Installs a downloaded update and quits to start it.
    pub(super) fn restart_to_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.updates.setup.clone() else {
            return;
        };
        match self.updates.status.clone() {
            Status::Installed(_) => self.quit_to_restart(window, cx),
            Status::Ready(download) => {
                let version = download.version.clone();
                self.updates.status = Status::Installing(version.clone());
                cx.notify();
                let install = setup.install.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { update::apply(&download, &install) });
                cx.spawn_in(window, async move |weak, cx| {
                    let result = task.await;
                    let _ = weak.update_in(cx, |this, window, cx| match result {
                        Ok(finish) => {
                            let text = match finish {
                                update::Finish::Restart => {
                                    format!("Installed Qrow {version}. It starts after the restart.")
                                }
                                update::Finish::Run(_) => format!(
                                    "Prepared the installer of Qrow {version}. It runs when Qrow quits."
                                ),
                            };
                            this.log_update(Severity::Info, text, cx);
                            this.updates.finish = Some(finish);
                            this.updates.status = Status::Installed(version);
                            this.quit_to_restart(window, cx);
                        }
                        Err(error) => {
                            let error = format!("{error:#}");
                            eprintln!("Update install failed: {error}");
                            this.log_update(
                                Severity::Error,
                                format!("Could not install Qrow {version}: {error}"),
                                cx,
                            );
                            this.updates.status =
                                Status::Failed("Could not install the update.".into());
                            // The next download of this version announces
                            // it again.
                            this.updates.announced = None;
                            // Activity has the error of the installer.
                            let show_activity = toast::show_activity(
                                "update-failed-activity",
                                cx.entity().downgrade(),
                                crate::activity::APPLICATION,
                            );
                            window.push_notification(
                                toast::notice_with_actions(
                                    NotificationType::Error,
                                    "update-failed",
                                    "Could not install the update",
                                    None,
                                    None,
                                    vec![show_activity],
                                )
                                .id::<UpdateNotice>(),
                                cx,
                            );
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
            _ => {}
        }
    }

    /// Quits and starts the installed version. Quit can still stop for
    /// running work or a failed save; their retry buttons keep the restart,
    /// and a later Quit from the user replaces it.
    fn quit_to_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.updates.restarting = true;
        self.request_quit(window, cx);
        cx.notify();
    }

    /// Writes an update event to the Qrow log of Activity.
    fn log_update(&self, severity: Severity, text: String, cx: &mut Context<Self>) {
        let entry = crate::activity::ActivityEntry::new(severity, text).with_source("Updates");
        self.record_activity(crate::activity::APPLICATION, entry, cx);
    }

    /// Ends the application: restarts into an installed update, or quits.
    pub(super) fn exit(&mut self, cx: &mut Context<Self>) {
        if self.updates.restarting {
            match self.updates.finish.take() {
                // The installer closes nothing that is still open: Qrow quits
                // right after it starts. It starts Qrow when it is done.
                Some(update::Finish::Run(mut installer)) => {
                    if let Err(error) = installer.spawn() {
                        eprintln!("Could not start the update installer: {error}");
                    }
                }
                _ => {
                    if let Some(path) = self.updates.setup.as_ref().and_then(|s| s.restart_path()) {
                        cx.set_restart_path(path);
                    }
                    cx.restart();
                }
            }
        }
        // The platform quits after it starts the new process. If it could not
        // start it, Qrow still quits; the new version starts at the next launch.
        cx.quit();
    }
}

impl Qrow {
    /// The Updates button of the status bar: a dot for news, the state in
    /// its tooltip, and a toast with the action that fits the state on click.
    pub(super) fn update_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let label = format!("Updates, {}", self.updates.status_line());
        let button = Button::new("update-button")
            .ghost()
            .small()
            .icon(Icon::new(AssetIconName::CircleFadingArrowUp).small())
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, window, cx| this.show_update_state(window, cx)));
        div()
            .id("update-tooltip-trigger")
            .tooltip(StatusTooltip::live(
                cx.entity().downgrade(),
                None,
                |qrow, _| Some(StatusTooltip::new("Updates", qrow.updates.status_line())),
            ))
            .child(DotStatus::on_button(self.updates.dot(), button, cx))
            .into_any_element()
    }

    /// Answers a click on the Updates button. Without news it checks, and a
    /// toast reports the result. With news it shows the toast of the news
    /// again, so its action is back after the toast hid.
    fn show_update_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.updates.setup.clone() else {
            return;
        };
        match self.updates.status.clone() {
            Status::Idle | Status::UpToDate | Status::Failed(_) => {
                self.check_for_updates(true, window, cx)
            }
            Status::Checking | Status::Downloading(_) | Status::Installing(_) => {
                if let Some(toast) = progress_toast(&self.updates.status) {
                    window.push_notification(toast, cx);
                }
            }
            Status::Available(version) => {
                self.updates.announced = None;
                self.announce_update(&version, &setup, window, cx);
            }
            Status::Ready(download) => {
                window.push_notification(ready_toast(&download.version, cx.weak_entity()), cx)
            }
            Status::Installed(version) => {
                window.push_notification(ready_toast(&version, cx.weak_entity()), cx)
            }
        }
    }
}

/// The ID that all update toasts share: a new one replaces the one on screen.
struct UpdateNotice;

/// The toast of a check, a download, or an install that runs.
fn progress_toast(status: &Status) -> Option<Notification> {
    let (title, detail) = match status {
        Status::Checking => ("Checking for updates", None),
        Status::Downloading(version) => (
            "Downloading update",
            Some(format!(
                "Qrow {version} is ready to install after the download."
            )),
        ),
        Status::Installing(version) => (
            "Installing update",
            Some(format!("Qrow {version} starts after the install.")),
        ),
        _ => return None,
    };
    let detail = detail.map(SharedString::from);
    Some(
        toast::notice(NotificationType::Info, "update-progress", title, detail)
            .id::<UpdateNotice>()
            .autohide(true),
    )
}

/// The toast of a downloaded update, with **Restart to update**.
fn ready_toast(version: &Version, owner: WeakEntity<Qrow>) -> Notification {
    let restart = toast::ToastAction {
        id: "update-restart",
        label: "Restart to update",
        primary: true,
        on_click: Rc::new(move |window, cx| {
            let _ = owner.update(cx, |this, cx| this.restart_to_update(window, cx));
        }),
    };
    toast::notice_with_actions(
        NotificationType::Info,
        "update-ready",
        "Update ready",
        None,
        Some(format!("Qrow {version} starts after a restart.").into()),
        vec![restart],
    )
    .id::<UpdateNotice>()
    .autohide(true)
}
