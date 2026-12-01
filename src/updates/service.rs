//! The background updater owned by the primary instance.
//!
//! It makes no request until the user opts in. Enabling runs one check at
//! once, then at most one scheduled check per 24 hours; disabling cancels the
//! check or download in flight and stops further requests.
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::apply::{self, ApplyMode, Installer, Plan};
use super::store::{Journal, Store, StoreError};
use super::transport::Transport;
use super::updater::{CheckError, Outcome, check_once};
use super::{RootPolicy, Target, Version};
use crate::platform::instance::Primary;

const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// The owner-verified production trust root (public keys only, 2-of-3 offline
/// root threshold + 1-of-1 release key).
#[cfg(not(feature = "qa-offline-update"))]
const PRODUCTION_ROOT: &[u8] = include_bytes!("production-root-v1.json");

/// The trusted root policy this build ships with.
pub fn embedded_root() -> Option<RootPolicy> {
    // QA builds only (#52): the public test root, with offline checks.
    #[cfg(feature = "qa-offline-update")]
    return Some(super::qa::test_root());
    #[cfg(not(feature = "qa-offline-update"))]
    Some(RootPolicy::from_json(PRODUCTION_ROOT).expect("embedded production root is valid"))
}

/// Why updates cannot run at all, as opposed to one check failing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unavailable {
    /// This build embeds no release signing root.
    NoTrustRoot,
    /// No published artifact exists for this platform.
    UnsupportedPlatform,
    /// No per-user directory is available for the update state.
    NoStateDirectory,
    /// The update state file is damaged and is not reset automatically.
    CorruptState,
    /// Another Token Ashtray process owns the update state.
    LockedElsewhere,
}

/// Why one check failed; the next scheduled check tries again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    /// The HTTPS client could not be set up.
    Connection,
    /// The update folders could not be opened or written.
    Storage,
    /// The release channel could not be reached or answered with an error.
    Network,
    /// The release metadata or artifact did not verify.
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateStatus {
    Off,
    Unavailable(Unavailable),
    Checking,
    /// No newer verified release was found.
    UpToDate,
    /// A verified release is downloaded and staged.
    Ready(String),
    Failed(Failure),
    /// The installer started after the last Quit installed this version.
    Installed(String),
    /// The installer started after the last Quit did not install this
    /// version; it is started again after the next Quit.
    InstallFailed {
        version: String,
        attempt: u32,
    },
    /// The installer failed [`apply::MAX_ATTEMPTS`] times for this version, so it
    /// is no longer started automatically.
    InstallStopped(String),
}

/// A check result, told with what the installer started after the last Quit
/// did: an up-to-date app that it updated, or the staged release it failed
/// to install. The journal is settled at the next Quit.
/// `last` is the journal with its failed starts.
fn explain(status: UpdateStatus, last: Option<(Journal, u32)>, installed: Version) -> UpdateStatus {
    let Some((journal, failed)) = last else {
        return status;
    };
    match status {
        UpdateStatus::UpToDate if journal.version == installed.to_string() => {
            UpdateStatus::Installed(journal.version)
        }
        // Starts that another running setup refused are not failures.
        UpdateStatus::Ready(ready) if ready == journal.version && failed > 0 => {
            if apply::exhausted(failed) {
                UpdateStatus::InstallStopped(ready)
            } else {
                UpdateStatus::InstallFailed {
                    version: ready,
                    attempt: failed,
                }
            }
        }
        status => status,
    }
}

/// What a check uses. Its fields are private, so the trust root always comes
/// from [`embedded_root`] outside this module's tests.
pub struct UpdaterConfig {
    dirs: Option<(PathBuf, PathBuf)>,
    bootstrap: Option<RootPolicy>,
    target: Option<Target>,
    installed: Version,
    /// Built on the updater thread before the first check, unless supplied.
    transport: Option<Transport>,
}

/// The inputs of a check that can run.
struct Ready<'a> {
    state: &'a Path,
    staging: &'a Path,
    bootstrap: &'a RootPolicy,
    target: Target,
}

impl UpdaterConfig {
    pub fn production() -> Self {
        Self {
            dirs: Store::default_dirs(),
            bootstrap: embedded_root(),
            target: Target::current(),
            installed: Version::parse(env!("CARGO_PKG_VERSION"))
                .expect("the package version is a stable version"),
            transport: None,
        }
    }

    /// A configuration that never makes a request, whatever the setting.
    pub fn inert() -> Self {
        Self {
            bootstrap: None,
            ..Self::production()
        }
    }

    /// The check inputs, or why updates cannot run, before any request.
    fn ready(&self) -> Result<Ready<'_>, Unavailable> {
        let bootstrap = self.bootstrap.as_ref().ok_or(Unavailable::NoTrustRoot)?;
        let target = self.target.ok_or(Unavailable::UnsupportedPlatform)?;
        let (state, staging) = self.dirs.as_ref().ok_or(Unavailable::NoStateDirectory)?;
        Ok(Ready {
            state,
            staging,
            bootstrap,
            target,
        })
    }

    async fn check(&mut self) -> UpdateStatus {
        if let Err(reason) = self.ready() {
            return UpdateStatus::Unavailable(reason);
        }
        // A QA build never makes a request, so it needs no HTTPS client.
        if cfg!(not(feature = "qa-offline-update")) && self.transport.is_none() {
            self.transport = Transport::new().ok();
        }
        let ready = match self.ready() {
            Ok(ready) => ready,
            Err(reason) => return UpdateStatus::Unavailable(reason),
        };
        let store = match Store::open(ready.state, ready.staging) {
            Ok(Some(store)) => store,
            Ok(None) => return UpdateStatus::Unavailable(Unavailable::LockedElsewhere),
            Err(_) => return UpdateStatus::Failed(Failure::Storage),
        };
        let status = self.check_store(&store, &ready).await;
        let last = store.journal().map(|journal| {
            let failed = store.failed_starts(&journal);
            (journal, failed)
        });
        explain(status, last, self.installed)
    }

    async fn check_store(&self, store: &Store, ready: &Ready<'_>) -> UpdateStatus {
        // QA builds only (#52): what the QA seed staged, without a request.
        #[cfg(feature = "qa-offline-update")]
        return super::qa::offline_check(store, ready.target, self.installed);
        #[cfg(not(feature = "qa-offline-update"))]
        self.download(store, ready).await
    }

    /// Checks the channel and downloads a newer verified release.
    #[cfg_attr(feature = "qa-offline-update", allow(dead_code))]
    async fn download(&self, store: &Store, ready: &Ready<'_>) -> UpdateStatus {
        let Some(transport) = &self.transport else {
            return UpdateStatus::Failed(Failure::Connection);
        };
        let outcome = check_once(
            store,
            transport,
            ready.bootstrap,
            ready.target,
            self.installed,
        )
        .await;
        match outcome {
            Ok(Outcome::NoUpdate) => UpdateStatus::UpToDate,
            Ok(Outcome::Staged { record, .. }) => UpdateStatus::Ready(record.version.to_string()),
            Err(CheckError::Store(StoreError::Corrupt)) => {
                UpdateStatus::Unavailable(Unavailable::CorruptState)
            }
            Err(CheckError::Store(_)) => UpdateStatus::Failed(Failure::Storage),
            Err(CheckError::Fetch(_)) => UpdateStatus::Failed(Failure::Network),
            Err(CheckError::Rejected(_)) => UpdateStatus::Failed(Failure::Rejected),
        }
    }
}

/// What the step after Quit needs from a configuration that can run.
struct QuitInputs {
    state: PathBuf,
    staging: PathBuf,
    target: Target,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Control {
    enabled: bool,
    manual_check: u64,
}

/// Runs checks on its own thread while enabled or when manually requested.
/// Dropping it stops the thread and cancels any check in flight.
pub struct Updater {
    control: watch::Sender<Control>,
    status: Arc<RwLock<UpdateStatus>>,
    thread: std::thread::JoinHandle<()>,
    /// `None` when updates cannot run.
    quit: Option<QuitInputs>,
    installed: Version,
    apply_on_restart: AtomicBool,
}

impl Updater {
    /// Requires the instance guard, so a UI child, which never holds one,
    /// cannot own an updater. When the guard is unavailable and the app runs
    /// unguarded, the store lock still lets only one process check at a time.
    /// `notify` runs after every status change.
    pub fn start(
        _owner: &Primary,
        config: UpdaterConfig,
        enabled: bool,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (sender, receiver) = watch::channel(Control {
            enabled,
            manual_check: 0,
        });
        let status = Arc::new(RwLock::new(UpdateStatus::Off));
        let quit = config.ready().ok().map(|ready| QuitInputs {
            state: ready.state.to_owned(),
            staging: ready.staging.to_owned(),
            target: ready.target,
        });
        let installed = config.installed;
        let shared = Arc::clone(&status);
        let thread = std::thread::Builder::new()
            .name("token-ashtray-updater".into())
            .spawn(move || {
                let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                else {
                    return;
                };
                let publish = |next: UpdateStatus| {
                    *shared.write().expect("update status lock") = next;
                    notify();
                };
                runtime.block_on(run(config, receiver, publish));
                // Abandon blocking DNS work instead of waiting for it.
                runtime.shutdown_background();
            })
            .expect("spawn the updater thread");
        Self {
            control: sender,
            status,
            thread,
            quit,
            installed,
            apply_on_restart: AtomicBool::new(false),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.control.send_if_modified(|current| {
            let changed = current.enabled != enabled;
            current.enabled = enabled;
            changed
        });
    }

    /// Runs a single update check now, whether or not automatic background
    /// checks are enabled. Duplicate calls while a check is already running
    /// do not cancel the check in flight.
    pub fn check_now(&self) {
        self.control.send_modify(|current| {
            current.manual_check = current.manual_check.wrapping_add(1);
        });
    }

    /// Marks the upcoming exit as an explicit "Update & restart", so
    /// [`Self::after_exit`] applies the verified staged release and asks the
    /// installer to relaunch Token Ashtray even when automatic checks are off.
    pub fn request_apply_and_restart(&self) {
        self.apply_on_restart.store(true, Ordering::Release);
    }

    /// Whether the user chose "Update & restart" for this exit.
    pub fn restart_requested(&self) -> bool {
        self.apply_on_restart.load(Ordering::Acquire)
    }

    pub fn status(&self) -> UpdateStatus {
        self.status.read().expect("update status lock").clone()
    }

    /// The step after the app quits. It first stops the updater thread, so a
    /// check in flight is cancelled and releases the store. Then it
    /// re-verifies the pending release offline and hands its staged installer
    /// to `installer` while updates are on (or when [`Self::request_apply_and_restart`]
    /// was called), or clears staging when they are off. `running` is this
    /// executable.
    pub fn after_exit(self, installer: &dyn Installer, running: &Path) -> io::Result<Plan> {
        let mode = if self.restart_requested() {
            ApplyMode::UpdateAndRestart
        } else {
            ApplyMode::OnQuit
        };
        self.finish(installer, running, mode)
    }

    pub fn finish(
        self,
        installer: &dyn Installer,
        running: &Path,
        mode: ApplyMode,
    ) -> io::Result<Plan> {
        let enabled = self.control.borrow().enabled;
        let Self {
            control: sender,
            thread,
            quit,
            installed,
            ..
        } = self;
        drop(sender);
        let _ = thread.join();
        let Some(quit) = quit else {
            return Ok(Plan::Skip(apply::Skip::Unavailable));
        };
        if mode == ApplyMode::OnQuit && !enabled && !quit.staging.exists() {
            // Never opted in: nothing to clear, so create no update files.
            return Ok(Plan::Skip(apply::Skip::Disabled));
        }
        let Some(store) = Store::open(&quit.state, &quit.staging)? else {
            return Ok(Plan::Skip(apply::Skip::Unavailable));
        };
        apply::after_exit_with_mode(
            &store,
            enabled,
            quit.target,
            installed,
            running,
            installer,
            mode,
        )
    }
}

/// Waits for a control change; `None` once the [`Updater`] is dropped.
async fn wait_control(control: &mut watch::Receiver<Control>) -> Option<Control> {
    control.changed().await.ok()?;
    Some(*control.borrow_and_update())
}

async fn run(
    mut config: UpdaterConfig,
    mut control: watch::Receiver<Control>,
    publish: impl Fn(UpdateStatus),
) {
    let mut state = *control.borrow_and_update();
    // `manual_check` starts at 0 in `Updater::start`; starting at 0 ensures a
    // `check_now()` issued before the thread reaches `run` is never lost.
    let mut seen_manual = 0;
    let mut was_enabled = state.enabled;
    if !state.enabled {
        publish(UpdateStatus::Off);
    }
    loop {
        let manual = state.manual_check != seen_manual;
        if !state.enabled && !manual {
            if was_enabled {
                publish(UpdateStatus::Off);
                was_enabled = false;
            }
            let Some(next) = wait_control(&mut control).await else {
                return;
            };
            state = next;
            continue;
        }
        seen_manual = state.manual_check;
        was_enabled = state.enabled;
        if config.ready().is_ok() {
            publish(UpdateStatus::Checking);
        }
        // Opting out cancels an in-flight check/download; dropping the Updater
        // stops the thread. A duplicate check_now() while checking is ignored.
        let mut check = std::pin::pin!(config.check());
        let outcome = loop {
            tokio::select! {
                status = &mut check => break Some(status),
                next = wait_control(&mut control) => {
                    let Some(next) = next else {
                        return;
                    };
                    let turned_off = was_enabled && !next.enabled;
                    let turned_on = !was_enabled && next.enabled;
                    state = next;
                    seen_manual = state.manual_check;
                    if turned_off {
                        break None;
                    }
                    if turned_on {
                        was_enabled = true;
                    }
                }
            }
        };
        let Some(status) = outcome else {
            continue;
        };
        publish(status);
        if !state.enabled {
            let Some(next) = wait_control(&mut control).await else {
                return;
            };
            state = next;
            continue;
        }
        tokio::select! {
            () = tokio::time::sleep(CHECK_INTERVAL) => {}
            next = wait_control(&mut control) => {
                let Some(next) = next else {
                    return;
                };
                state = next;
            }
        }
    }
}

#[cfg(test)]
mod tests;
