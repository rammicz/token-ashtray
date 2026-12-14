//! Persistent tray owner. The only scheduler and credential access live here.
use crate::{
    config::{BoardPreferences, ConfigStore, Preferences},
    ipc::{ChildMessage, ChildProcess, ParentMessage},
    platform::{self, TrayAction, TrayProvider, TraySnapshot, instance::Listener},
    preference_writer::PreferenceWriter,
};
use std::{
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use token_ashtray::{
    model::{ProviderCard, Status, reset_countdown_label},
    poll::{PollSettings, Poller, SharedBoard, initial_board},
    updates::Updater,
};

fn settings(preferences: &BoardPreferences) -> PollSettings {
    PollSettings {
        interval_secs: preferences.refresh_secs.max(60),
        hidden: preferences.hidden.iter().cloned().collect(),
    }
}
fn snapshot(board: &SharedBoard, preferences: &BoardPreferences) -> TraySnapshot {
    let board = board.read().expect("board lock");
    let used = |card: &ProviderCard| {
        (!preferences.hidden.contains(&card.id)
            && card.effective_status(preferences.refresh_secs.max(60)) == Status::Live)
            .then(|| card.used())
            .flatten()
    };
    let primary = preferences
        .primary
        .as_ref()
        .and_then(|id| board.get(id))
        .or_else(|| board.values().find(|card| used(card).is_some()));
    TraySnapshot {
        providers: board
            .values()
            .map(|card| TrayProvider {
                name: card.short_name.clone(),
                used: used(card),
                reset: card
                    .tightest_meter()
                    .and_then(|meter| meter.resets_at)
                    .map(|at| reset_countdown_label(at, time::OffsetDateTime::now_utc())),
            })
            .collect(),
        quota_display_mode: preferences.quota_display_mode,
        primary_remaining: primary.and_then(used).map(|used| 100.0 - used),
        any_readable: board.values().any(|card| used(card).is_some()),
    }
}

/// Child saves update the cached tray, without waking provider loops
/// unless a scheduling preference changed. The update opt-in reaches the
/// host's updater here; its trust floors stay in the updater's own store.
/// The file write is queued on `writer`; a failure comes back from
/// `PreferenceWriter::failures` for the child to show.
fn apply_preferences(
    message: ChildMessage,
    preferences: &mut BoardPreferences,
    writer: &PreferenceWriter,
    dirty: &AtomicBool,
    updater: Option<&Updater>,
    update_polling: impl FnOnce(&BoardPreferences),
) {
    let ChildMessage::SavePreferences(next) = message else {
        unreachable!("only preference messages are handled here");
    };
    preferences.replace(next.board.clone(), update_polling);
    if let Some(updater) = updater {
        updater.set_enabled(preferences.updates_enabled);
    }
    dirty.store(true, Ordering::Release);
    writer.submit(next);
}

fn accept_restart(
    next: Preferences,
    preferences: &mut BoardPreferences,
    writer: &PreferenceWriter,
    dirty: &AtomicBool,
    updater: Option<&Updater>,
) {
    apply_preferences(
        ChildMessage::SavePreferences(next),
        preferences,
        writer,
        dirty,
        updater,
        |_| {},
    );
    if let Some(updater) = updater {
        updater.request_apply_and_restart();
    }
}

/// Drains the board's final messages on Quit or after it has exited. The
/// host's preference writer still receives the final save (#21).
fn close_board(
    ui: &mut ChildProcess,
    preferences: &mut BoardPreferences,
    writer: &PreferenceWriter,
    dirty: &AtomicBool,
    updater: Option<&Updater>,
    update_polling: impl FnOnce(&BoardPreferences),
) -> bool {
    if let Some(next) = ui.stop(|next| accept_restart(next, preferences, writer, dirty, updater)) {
        apply_preferences(
            ChildMessage::SavePreferences(next),
            preferences,
            writer,
            dirty,
            updater,
            update_polling,
        );
    }
    ui.restart_accepted()
}

// A successful UI exit is terminal only without the close-to-tray handshake.
fn child_exit_quits_host(closing_to_tray: bool, success: bool) -> bool {
    !closing_to_tray && success
}

#[derive(Default)]
struct PendingBoardActions {
    update_dialog: bool,
    other: Option<TrayAction>,
}

impl PendingBoardActions {
    fn deliver(&mut self, send: impl FnOnce(TrayAction) -> bool) {
        if self.update_dialog {
            self.update_dialog = !send(TrayAction::CheckForUpdates);
        } else if let Some(action) = self.other
            && send(action)
        {
            self.other = None;
        }
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn tray_check_dialog_survives_a_busy_board_queue_and_another_action() {
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let deliver = |action| sender.try_send(action).is_ok();
        sender.try_send(TrayAction::OpenBoard).unwrap();
        let mut pending = PendingBoardActions {
            update_dialog: true,
            ..Default::default()
        };
        pending.deliver(deliver);
        pending.other = Some(TrayAction::About);
        assert_eq!(receiver.try_recv().unwrap(), TrayAction::OpenBoard);
        pending.deliver(deliver);
        assert_eq!(receiver.try_recv().unwrap(), TrayAction::CheckForUpdates);
        pending.deliver(deliver);
        assert_eq!(receiver.try_recv().unwrap(), TrayAction::About);
        pending.deliver(deliver);
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn acknowledged_close_to_tray_keeps_host_alive_after_child_exit() {
        assert!(!child_exit_quits_host(true, true));
        assert!(!child_exit_quits_host(true, false));
        assert!(child_exit_quits_host(false, true));
        assert!(!child_exit_quits_host(false, false));
    }
}

/// Returns the startup error when no tray host exists, so main opens the standalone UI.
/// `updater` belongs to the primary instance; main applies its result after Quit.
pub fn run(
    start_minimized: bool,
    activation: Option<&Listener>,
    updater: &Updater,
) -> Result<Option<String>, String> {
    run_with_poller(
        start_minimized,
        ConfigStore::load(),
        Poller::start,
        activation,
        Some(updater),
    )
}

// The native probe exercises this host with synthetic providers and private config.
pub(crate) fn run_with_poller(
    start_minimized: bool,
    store: ConfigStore,
    start_poller: impl FnOnce(
        SharedBoard,
        PollSettings,
        Arc<dyn Fn() + Send + Sync>,
    ) -> Result<Poller, String>,
    activation: Option<&Listener>,
    updater: Option<&Updater>,
) -> Result<Option<String>, String> {
    let shared_tray = Arc::new(RwLock::new(TraySnapshot::default()));
    let tray = match platform::Tray::new(eframe::egui::Context::default(), shared_tray.clone()) {
        Ok(tray) => tray,
        Err(error) => {
            eprintln!("Token Ashtray: {error}; opening the board without a tray icon.");
            return Ok(Some(error));
        }
    };
    let mut preferences = store.preferences().board.clone();
    // Joined on drop, so every return below flushes the last accepted save.
    let writer = PreferenceWriter::start(store);
    let board = initial_board();
    let dirty = Arc::new(AtomicBool::new(true));
    let wake = dirty.clone();
    let poller = start_poller(
        board.clone(),
        settings(&preferences),
        Arc::new(move || {
            wake.store(true, Ordering::Release);
        }),
    )?;
    // The status last delivered to the current UI child.
    let mut sent_status = None;
    let mut child = None::<ChildProcess>;
    let mut allow_startup_cues = !start_minimized;
    let mut pending = PendingBoardActions {
        other: (!start_minimized).then_some(TrayAction::OpenBoard),
        ..Default::default()
    };
    let mut quitting = false;
    let mut last_tooltip = Instant::now();
    'host: while !quitting {
        // Windows tray HWNDs belong to this main thread, even with no UI child.
        platform::pump_events();
        if let Some(ui) = child.as_mut() {
            ui.retry_close_acknowledgment();
            while let Some(message) = ui.receive() {
                match message {
                    ChildMessage::Refresh { request } => {
                        let result = poller.refresh();
                        if !ui.send(ParentMessage::RefreshAccepted { request, result }) {
                            eprintln!("Token Ashtray: refresh acknowledgment could not be sent");
                        }
                    }
                    message @ ChildMessage::SavePreferences(_) => apply_preferences(
                        message,
                        &mut preferences,
                        &writer,
                        &dirty,
                        updater,
                        |next| poller.set_settings(settings(next)),
                    ),
                    ChildMessage::CheckForUpdates => {
                        if let Some(updater) = updater {
                            updater.check_now();
                        }
                    }
                    ChildMessage::ApplyUpdateAndRestart {
                        request,
                        preferences: next,
                    } => {
                        accept_restart(next, &mut preferences, &writer, &dirty, updater);
                        ui.acknowledge_restart(request);
                        break 'host;
                    }
                    ChildMessage::Closed { quit } => {
                        ui.closing_to_tray = !quit;
                        quitting |= quit;
                        ui.acknowledge_close();
                    }
                }
            }
            if let Some(status) = ui.process.try_wait().map_err(|error| error.to_string())? {
                // The pipe reader can still have buffered messages after the process exits.
                let restart_accepted =
                    close_board(ui, &mut preferences, &writer, &dirty, updater, |next| {
                        poller.set_settings(settings(next));
                    });
                quitting |= child_exit_quits_host(ui.closing_to_tray, status.success());
                if !status.success() && !restart_accepted {
                    eprintln!(
                        "Token Ashtray: native UI exited unexpectedly; use Open board to reopen it."
                    );
                }
                child = None;
                if restart_accepted {
                    break 'host;
                }
            }
        }
        for error in writer.failures() {
            eprintln!("Token Ashtray: could not save preferences: {error}");
            if let Some(ui) = &child {
                ui.send(ParentMessage::PreferencesSaveFailed(error.to_string()));
            }
        }
        let changed = dirty.swap(false, Ordering::AcqRel);
        if changed || last_tooltip.elapsed() >= Duration::from_secs(1) {
            *shared_tray.write().expect("tray snapshot lock") = snapshot(&board, &preferences);
            tray.sync();
            last_tooltip = Instant::now();
        }
        if let (Some(ui), Some(updater)) = (&child, updater) {
            let status = updater.status();
            if sent_status.as_ref() != Some(&status)
                && ui.send(ParentMessage::UpdateStatus(status.clone()))
            {
                sent_status = Some(status);
            }
        }
        if changed && let Some(ui) = &child {
            let feedback_sent = ui.send(ParentMessage::RefreshState {
                snapshot: poller.feedback(),
                baseline: false,
            });
            let board_sent = ui.send(ParentMessage::Snapshot(
                board.read().expect("board lock").clone(),
            ));
            if !feedback_sent || !board_sent {
                dirty.store(true, Ordering::Release);
            }
        }
        loop {
            let action = tray.poll();
            if action == TrayAction::None {
                break;
            }
            match action {
                TrayAction::Refresh => {
                    if let Err(error) = poller.refresh() {
                        eprintln!("Token Ashtray: {error}");
                    }
                }
                TrayAction::Quit => {
                    quitting = true;
                    break;
                }
                TrayAction::ToggleAutostart => {
                    if let Err(error) = platform::set_autostart(!platform::autostart_enabled()) {
                        eprintln!("Token Ashtray: could not change autostart: {error}");
                    }
                    tray.sync();
                }
                TrayAction::CheckForUpdates => {
                    if let Some(updater) = updater {
                        updater.check_now();
                    }
                    pending.update_dialog = true;
                }
                action => pending.other = Some(action),
            }
        }
        if quitting {
            break;
        }
        // A later launch opens the board like the tray does. The acknowledgement
        // waits for this loop, so a launch during Quit is not swallowed.
        while let Some(request) = activation.and_then(Listener::try_next) {
            request.acknowledge();
            pending.other = Some(TrayAction::OpenBoard);
        }
        pending.deliver(|action| match child.as_ref() {
            Some(ui) if ui.closing_to_tray => false,
            Some(ui) => ui.send(ParentMessage::Action(action)),
            None => {
                match ChildProcess::spawn(
                    board.read().expect("board lock").clone(),
                    action,
                    poller.feedback(),
                    allow_startup_cues,
                ) {
                    Ok(ui) => {
                        child = Some(ui);
                        allow_startup_cues = false;
                        sent_status = None;
                    }
                    Err(error) => {
                        eprintln!("Token Ashtray: could not open native board: {error}")
                    }
                }
                true
            }
        });
        std::thread::sleep(Duration::from_millis(30));
    }
    if let Some(mut ui) = child {
        close_board(&mut ui, &mut preferences, &writer, &dirty, updater, |_| {});
    }
    // main may start an installer or relaunch next; the last save lands first.
    drop(writer);
    drop(poller); // Bounded OAuth refresh persistence completes before exit.
    Ok(None)
}

#[cfg(test)]
mod quota_display_tests {
    use super::*;
    use crate::config::{Preferences, QuotaDisplayMode};
    use token_ashtray::model::Meter;
    use token_ashtray::{platform::instance::Primary, updates::UpdaterConfig};

    fn cached_board() -> SharedBoard {
        let card = ProviderCard {
            id: "fixture".into(),
            short_name: "Fixture".into(),
            plan: None,
            price: None,
            meters: vec![Meter {
                label: "Weekly".into(),
                used_percent: 25.0,
                resets_at: None,
            }],
            usage_breakdown: vec![],
            breakdown_window: None,
            extra_credit: None,
            status: Status::Live,
            detail: String::new(),
            link: String::new(),
            fetched_at: Some(time::OffsetDateTime::now_utc()),
        };
        Arc::new(RwLock::new([(card.id.clone(), card)].into()))
    }

    #[test]
    fn child_saved_update_opt_in_reaches_the_host_updater_but_no_floors() {
        use crate::test_wait::until;
        use token_ashtray::updates::{Unavailable, UpdateStatus};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut preferences = BoardPreferences::default();
        // An inert updater reports why it cannot run and stays silent.
        let config = UpdaterConfig::inert();
        let updater = Updater::start(&Primary::unguarded(), config, false, Arc::new(|| {}));
        until("the updater starts off", || {
            updater.status() == UpdateStatus::Off
        });
        for (enabled, expected) in [
            (true, UpdateStatus::Unavailable(Unavailable::NoTrustRoot)),
            (false, UpdateStatus::Off),
        ] {
            let message = ChildMessage::SavePreferences(Preferences {
                board: BoardPreferences {
                    updates_enabled: enabled,
                    ..preferences.clone()
                },
                ..Default::default()
            });
            let wire = serde_json::to_vec(&message).unwrap();
            let writer = PreferenceWriter::start(ConfigStore::load_from(path.clone()));
            apply_preferences(
                serde_json::from_slice(&wire).unwrap(),
                &mut preferences,
                &writer,
                &AtomicBool::new(false),
                Some(&updater),
                |_| panic!("the update opt-in must not reschedule providers"),
            );
            assert!(writer.finish().is_empty());
            until("the updater follows the opt-in", || {
                updater.status() == expected
            });
            let saved = ConfigStore::load_from(path.clone());
            assert_eq!(saved.preferences().board.updates_enabled, enabled);
            let text = std::fs::read_to_string(&path).unwrap();
            for floor in ["root", "sequence", "digest", "pending"] {
                assert!(!text.contains(floor), "{floor} leaked into config: {text}");
            }
        }
    }

    #[test]
    fn failed_child_save_is_returned_for_the_child_to_show() {
        use crate::test_wait::until;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // An unreadable file blocks saves, like any other write failure.
        std::fs::write(&path, "[board\n").unwrap();
        let writer = PreferenceWriter::start(ConfigStore::load_from(path.clone()));
        let mut preferences = BoardPreferences::default();
        let dirty = AtomicBool::new(false);
        let message = ChildMessage::SavePreferences(Preferences {
            board: BoardPreferences {
                quota_display_mode: QuotaDisplayMode::Used,
                ..preferences.clone()
            },
            ..Default::default()
        });
        apply_preferences(message, &mut preferences, &writer, &dirty, None, |_| {});
        // The host loop drains these into PreferencesSaveFailed for the child.
        let mut errors = Vec::new();
        until("the failed save is reported", || {
            errors.extend(writer.failures());
            !errors.is_empty()
        });
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0]
                .to_string()
                .contains("Settings could not be loaded")
        );
        assert!(writer.finish().is_empty());
        // The running host still follows the choice; the file is untouched.
        assert_eq!(preferences.quota_display_mode, QuotaDisplayMode::Used);
        assert!(dirty.load(Ordering::Acquire));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[board\n");
    }

    #[test]
    fn child_save_persist_mode_and_dirty_cached_tray_without_poll_events() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let writer = PreferenceWriter::start(ConfigStore::load_from(path.clone()));
        let mut preferences = BoardPreferences::default();
        let board = cached_board();
        let before = snapshot(&board, &preferences);
        assert_eq!(before.description(), "Fixture 75% Remaining");
        let dirty = AtomicBool::new(false);
        let mut poll_events = 0;
        let next = BoardPreferences {
            quota_display_mode: QuotaDisplayMode::Used,
            ..preferences.clone()
        };
        let message = ChildMessage::SavePreferences(Preferences {
            board: next,
            ..Default::default()
        });
        // Exercise the serialized child protocol, not just assignment to host RAM.
        let wire = serde_json::to_vec(&message).unwrap();
        apply_preferences(
            serde_json::from_slice(&wire).unwrap(),
            &mut preferences,
            &writer,
            &dirty,
            None,
            |_| poll_events += 1,
        );
        assert!(
            dirty.load(Ordering::Acquire),
            "mode-only save must invalidate tray"
        );
        assert_eq!(
            poll_events, 0,
            "presentation change must not reschedule polling"
        );
        assert!(writer.finish().is_empty());
        assert_eq!(
            ConfigStore::load_from(path.clone())
                .preferences()
                .board
                .quota_display_mode,
            QuotaDisplayMode::Used
        );
        let after = snapshot(&board, &preferences);
        assert_eq!(after.description(), "Fixture 25% Used");
        assert_eq!(after.primary_remaining, Some(75.0));
        assert_eq!(
            platform::ashtray_rgba(32, before.primary_remaining),
            platform::ashtray_rgba(32, after.primary_remaining)
        );
        assert_eq!(
            board.read().unwrap()["fixture"].meters[0].used_percent,
            25.0
        );
        let scheduling_change = BoardPreferences {
            refresh_secs: 600,
            ..preferences.clone()
        };
        apply_preferences(
            ChildMessage::SavePreferences(Preferences {
                board: scheduling_change,
                ..Default::default()
            }),
            &mut preferences,
            &PreferenceWriter::start(ConfigStore::load_from(path)),
            &dirty,
            None,
            |_| poll_events += 1,
        );
        assert_eq!(
            poll_events, 1,
            "positive control: scheduling edits must notify poller"
        );
    }

    #[test]
    fn appearance_child_save_survive_reopen_and_update_without_polling() {
        use crate::config::ThemePreference;
        {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.toml");
            let mut preferences = BoardPreferences::default();
            let board = cached_board();
            let before = serde_json::to_value(&*board.read().unwrap()).unwrap();
            let dirty = AtomicBool::new(false);
            for theme in [
                ThemePreference::Light,
                ThemePreference::Dark,
                ThemePreference::System,
            ] {
                let next = BoardPreferences {
                    theme_preference: theme,
                    ..preferences.clone()
                };
                let message = ChildMessage::SavePreferences(Preferences {
                    board: next,
                    ..Default::default()
                });
                let wire = serde_json::to_vec(&message).unwrap();
                let writer = PreferenceWriter::start(ConfigStore::load_from(path.clone()));
                apply_preferences(
                    serde_json::from_slice(&wire).unwrap(),
                    &mut preferences,
                    &writer,
                    &dirty,
                    None,
                    |_| panic!("appearance must never notify provider scheduler"),
                );
                assert!(writer.finish().is_empty());
                let reloaded = ConfigStore::load_from(path.clone());
                assert_eq!(reloaded.preferences().board.theme_preference, theme);
                // Reopened/replaced UI binaries deserialize the same saved file.
                let reopened: Preferences =
                    serde_json::from_slice(&serde_json::to_vec(reloaded.preferences()).unwrap())
                        .unwrap();
                assert_eq!(reopened.board.theme_preference, theme);
                assert_eq!(
                    snapshot(&board, &preferences).description(),
                    "Fixture 75% Remaining"
                );
                assert_eq!(
                    serde_json::to_value(&*board.read().unwrap()).unwrap(),
                    before
                );
            }
        }
    }

    #[test]
    fn author_visit_serialized_child_save_persist_without_provider_polling() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "future = 9\n[board]\nrefresh_secs=720\nfuture_board='keep'\n",
        )
        .unwrap();
        let store = ConfigStore::load_from(path.clone());
        let mut preferences = store.preferences().board.clone();
        let writer = PreferenceWriter::start(store);
        let next = BoardPreferences {
            author_youtube_visited: true,
            ..preferences.clone()
        };
        let message = ChildMessage::SavePreferences(Preferences {
            board: next,
            ..Default::default()
        });
        let wire = serde_json::to_vec(&message).unwrap();
        apply_preferences(
            serde_json::from_slice(&wire).unwrap(),
            &mut preferences,
            &writer,
            &AtomicBool::new(false),
            None,
            |_| panic!("author visit must not reschedule providers"),
        );
        assert!(writer.finish().is_empty());
        let reopened = ConfigStore::load_from(path.clone());
        assert!(reopened.preferences().board.author_youtube_visited);
        assert_eq!(reopened.preferences().board.refresh_secs, 720);
        let updated: Preferences =
            serde_json::from_slice(&serde_json::to_vec(reopened.preferences()).unwrap()).unwrap();
        assert!(updated.board.author_youtube_visited);
        let source = std::fs::read_to_string(path).unwrap();
        assert!(source.contains("future = 9"));
        assert_eq!(
            source.parse::<toml_edit::DocumentMut>().unwrap()["board"]["future_board"].as_str(),
            Some("keep")
        );
    }

    #[test]
    fn tray_tooltip_shows_the_same_number_as_the_meter_near_a_tie() {
        let board = cached_board();
        for used in [0.499_999_9_f32, 12.499_998, 50.5, 99.6] {
            board.write().unwrap().get_mut("fixture").unwrap().meters[0].used_percent = used;
            for mode in [QuotaDisplayMode::Used, QuotaDisplayMode::Remaining] {
                let preferences = BoardPreferences {
                    quota_display_mode: mode,
                    ..Default::default()
                };
                let meter = format!("Fixture {} {}", mode.percent_label(used), mode.label());
                assert_eq!(
                    snapshot(&board, &preferences).description(),
                    meter,
                    "{used} {mode:?}"
                );
            }
        }
    }

    #[test]
    fn host_tray_keeps_stale_error_missing_and_hidden_quota_unavailable() {
        let board = cached_board();
        let mut preferences = BoardPreferences {
            quota_display_mode: QuotaDisplayMode::Used,
            ..Default::default()
        };
        for status in [Status::Stale, Status::Error, Status::Reconnect] {
            board.write().unwrap().get_mut("fixture").unwrap().status = status;
            let view = snapshot(&board, &preferences);
            assert_eq!(view.primary_remaining, None);
            assert_eq!(view.providers[0].used, None);
            assert!(!view.description().contains('%'));
        }
        {
            let mut cards = board.write().unwrap();
            let card = cards.get_mut("fixture").unwrap();
            card.status = Status::Live;
            card.fetched_at = Some(time::OffsetDateTime::now_utc() - time::Duration::hours(1));
        }
        assert_eq!(snapshot(&board, &preferences).providers[0].used, None);
        board
            .write()
            .unwrap()
            .get_mut("fixture")
            .unwrap()
            .fetched_at = None;
        preferences.hidden.insert("fixture".into());
        assert_eq!(snapshot(&board, &preferences).providers[0].used, None);
        preferences.hidden.clear();
        board
            .write()
            .unwrap()
            .get_mut("fixture")
            .unwrap()
            .meters
            .clear();
        assert_eq!(snapshot(&board, &preferences).providers[0].used, None);
    }

    #[test]
    fn host_tray_formats_passed_reset_as_resets_soon() {
        let board = cached_board();
        board.write().unwrap().get_mut("fixture").unwrap().meters[0].resets_at =
            Some(time::OffsetDateTime::now_utc() - time::Duration::seconds(5));
        let description = snapshot(&board, &BoardPreferences::default()).description();
        assert_eq!(description, "Fixture 75% Remaining · resets soon");
        assert!(!description.contains("0s"));
        assert!(!description.contains("resets in Resets soon"));
    }
}

/// A held `config.toml` must not stall the tray loop (#19).
#[cfg(test)]
mod preference_writer_tests {
    use super::*;
    use crate::{config::Preferences, test_wait::until};
    use std::sync::{Mutex, mpsc};

    /// Handles a child save that sets only the refresh interval.
    fn save_refresh(
        refresh_secs: u64,
        preferences: &mut BoardPreferences,
        writer: &PreferenceWriter,
        dirty: &AtomicBool,
    ) {
        let message = ChildMessage::SavePreferences(Preferences {
            board: BoardPreferences {
                refresh_secs,
                ..Default::default()
            },
            ..Default::default()
        });
        apply_preferences(message, preferences, writer, dirty, None, |_| {});
    }

    #[test]
    fn blocked_write_leaves_the_host_free_and_writes_only_the_latest_save() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let (entered, writing) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let record = written.clone();
        // Stands in for a config.toml that another process holds.
        let writer = PreferenceWriter::start_with(move |next: Preferences| {
            let refresh_secs = next.board.refresh_secs;
            record.lock().unwrap().push(refresh_secs);
            entered.send(()).unwrap();
            let _ = released.recv();
            match refresh_secs {
                900 => Err(std::io::Error::other("config.toml is held")),
                _ => Ok(()),
            }
        });
        let mut preferences = BoardPreferences::default();
        let dirty = AtomicBool::new(false);
        save_refresh(300, &mut preferences, &writer, &dirty);
        writing.recv_timeout(Duration::from_secs(10)).unwrap();
        for refresh_secs in [600, 900] {
            let started = Instant::now();
            save_refresh(refresh_secs, &mut preferences, &writer, &dirty);
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_millis(100),
                "the save handler waited {elapsed:?} for a blocked write"
            );
            // The host follows the choice before the file has it.
            assert_eq!(preferences.refresh_secs, refresh_secs);
        }
        assert!(dirty.load(Ordering::Acquire));
        assert_eq!(*written.lock().unwrap(), [300]);
        assert_eq!(writer.failures().count(), 0);
        drop(release);
        let mut errors = Vec::new();
        until("the newest save's failure is reported", || {
            errors.extend(writer.failures());
            !errors.is_empty()
        });
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].to_string(), "config.toml is held");
        assert!(writer.finish().is_empty());
        // 600 was superseded while 300 was still being written.
        assert_eq!(*written.lock().unwrap(), [300, 900]);
    }

    #[test]
    fn dropping_the_writer_waits_for_the_accepted_save() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let record = written.clone();
        let writer = PreferenceWriter::start_with(move |next: Preferences| {
            std::thread::sleep(Duration::from_millis(200));
            record.lock().unwrap().push(next.board.refresh_secs);
            Ok(())
        });
        let mut preferences = BoardPreferences::default();
        save_refresh(900, &mut preferences, &writer, &AtomicBool::new(false));
        // Every host return drops the writer before main runs an installer.
        drop(writer);
        assert_eq!(*written.lock().unwrap(), [900]);
    }
}

/// Another process can hold `config.toml` without delete sharing (#19).
#[cfg(all(test, windows))]
mod held_config_tests {
    use super::*;
    use crate::config::Preferences;
    use std::os::windows::fs::OpenOptionsExt;

    /// FILE_SHARE_READ alone refuses delete access, so the rename retries.
    fn exclusive_reader(path: &std::path::Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1)
            .open(path)
            .unwrap()
    }

    #[test]
    fn held_config_save_returns_without_waiting_for_the_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[board]\nrefresh_secs = 720\n").unwrap();
        let holder = exclusive_reader(&path);
        let store = ConfigStore::load_from(path.clone());
        let mut preferences = store.preferences().board.clone();
        let writer = PreferenceWriter::start(store);
        let next = BoardPreferences {
            refresh_secs: 900,
            ..preferences.clone()
        };
        let started = Instant::now();
        apply_preferences(
            ChildMessage::SavePreferences(Preferences {
                board: next,
                ..Default::default()
            }),
            &mut preferences,
            &writer,
            &AtomicBool::new(false),
            None,
            |_| {},
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "the host loop waited {elapsed:?} for a held config"
        );
        assert_eq!(preferences.refresh_secs, 900);
        // The writer's retry lands once the holder lets go.
        drop(holder);
        assert!(writer.finish().is_empty());
        let saved = ConfigStore::load_from(path);
        assert_eq!(saved.preferences().board.refresh_secs, 900);
    }
}

/// Tray Quit closes the board through `ChildProcess::stop` (#21).
#[cfg(test)]
mod board_quit_tests {
    use super::*;
    use crate::{
        config::{Preferences, WindowPreferences},
        ipc::UiConnection,
        test_wait::until,
    };
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    use token_ashtray::{platform::instance::Primary, updates::UpdaterConfig};

    const BOARD_MODE: &str = "TOKEN_ASHTRAY_TEST_BOARD";
    const READY: &str = "stand-in board ready";
    /// The stand-in board's exit codes: whether its close was acknowledged.
    const ACKNOWLEDGED: i32 = 0;
    const UNACKNOWLEDGED: i32 = 3;

    /// A move and resize still inside the board's geometry debounce at Quit.
    fn final_save() -> Preferences {
        Preferences {
            board: BoardPreferences {
                refresh_secs: 900,
                ..Default::default()
            },
            window: WindowPreferences {
                x: Some(40.0),
                y: Some(60.0),
                width: 812.0,
                height: 640.0,
                ..Default::default()
            },
        }
    }

    /// Plays the board, only in a copy of this test binary that `start_board`
    /// started. "quit" answers Shutdown, "restart" sends a racing restart,
    /// "hung" never answers and "gone" exits at once.
    #[test]
    fn stand_in_board() {
        let Ok(mode) = std::env::var(BOARD_MODE) else {
            return;
        };
        println!("\n{READY}");
        match mode.as_str() {
            "exited_restart" => {
                let mut output = std::io::stdout().lock();
                crate::ipc::write_message(
                    &mut output,
                    &ChildMessage::SavePreferences(Preferences::default()),
                )
                .unwrap();
                crate::ipc::write_message(
                    &mut output,
                    &ChildMessage::ApplyUpdateAndRestart {
                        request: 1,
                        preferences: final_save(),
                    },
                )
                .unwrap();
                std::process::exit(UNACKNOWLEDGED);
            }
            "gone" => std::process::exit(ACKNOWLEDGED),
            "hung" => loop {
                std::thread::sleep(Duration::from_secs(60));
            },
            _ => {}
        }
        let board = UiConnection::from_stdio();
        // The connection turns Shutdown into Quit.
        while !matches!(board.action(), Some(TrayAction::Quit)) {
            if board.disconnected() {
                std::process::exit(UNACKNOWLEDGED);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if mode == "restart" {
            board.send(ChildMessage::SavePreferences(Preferences::default()));
            board.try_close_for_update(final_save()).unwrap();
            std::process::exit(ACKNOWLEDGED);
        } else {
            // As send_closed(true): persist, then Closed, which waits for the ack.
            board.send(ChildMessage::SavePreferences(final_save()));
            board.send(ChildMessage::Closed { quit: true });
        }
        std::process::exit(if board.close_acknowledged() {
            ACKNOWLEDGED
        } else {
            UNACKNOWLEDGED
        });
    }

    fn start_board(mode: &str) -> ChildProcess {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args([
                "host::board_quit_tests::stand_in_board",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(BOARD_MODE, mode)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = process.stdin.take().unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        // The test harness prints its own lines first.
        let mut line = String::new();
        while !line.contains(READY) {
            line.clear();
            assert_ne!(
                output.read_line(&mut line).unwrap(),
                0,
                "the stand-in board exited early"
            );
        }
        ChildProcess::attach(process, input, output)
    }

    #[test]
    fn tray_quit_writes_the_board_final_save_and_acknowledges_its_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[window]\nwidth = 600.0\nheight = 500.0\n").unwrap();
        let store = ConfigStore::load_from(path.clone());
        let mut preferences = store.preferences().board.clone();
        let writer = PreferenceWriter::start(store);
        let dirty = AtomicBool::new(false);
        let mut ui = start_board("quit");
        assert!(!close_board(
            &mut ui,
            &mut preferences,
            &writer,
            &dirty,
            None,
            |_| {}
        ));
        // The host joins the writer right after closing the board.
        assert!(writer.finish().is_empty());
        let saved = ConfigStore::load_from(path);
        assert_eq!(saved.preferences().window, final_save().window);
        assert_eq!(saved.preferences().board.refresh_secs, 900);
        // The host follows the final save like any other.
        assert_eq!(preferences.refresh_secs, 900);
        assert!(dirty.load(Ordering::Acquire));
        let status = ui.process.try_wait().unwrap().expect("the board exited");
        assert_eq!(
            status.code(),
            Some(ACKNOWLEDGED),
            "the board waited out its close acknowledgement"
        );
    }

    #[test]
    fn tray_quit_preserves_a_racing_update_and_restart_request() {
        assert_shutdown_honors_restart(start_board("restart"), ACKNOWLEDGED);
    }

    #[test]
    fn shutdown_drains_restart_after_the_board_has_exited() {
        let mut ui = start_board("exited_restart");
        until("the board exits after flushing its request", || {
            ui.process.try_wait().unwrap().is_some()
        });
        assert_shutdown_honors_restart(ui, UNACKNOWLEDGED);
    }

    fn assert_shutdown_honors_restart(mut ui: ChildProcess, exit_code: i32) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let store = ConfigStore::load_from(path.clone());
        let mut preferences = store.preferences().board.clone();
        let writer = PreferenceWriter::start(store);
        let dirty = AtomicBool::new(false);
        let updater = Updater::start(
            &Primary::unguarded(),
            UpdaterConfig::inert(),
            false,
            Arc::new(|| {}),
        );
        assert!(close_board(
            &mut ui,
            &mut preferences,
            &writer,
            &dirty,
            Some(&updater),
            |_| {}
        ));
        assert!(writer.finish().is_empty());
        assert_eq!(
            ConfigStore::load_from(path).preferences().window,
            final_save().window
        );
        assert!(
            updater.restart_requested(),
            "Tray Quit swallowed Update & restart"
        );
        assert_eq!(
            ui.process.try_wait().unwrap().unwrap().code(),
            Some(exit_code)
        );
    }

    /// Closes a board that sends nothing; returns how long Quit waited.
    fn quit_without_a_save(mut ui: ChildProcess) -> Duration {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let store = ConfigStore::load_from(path.clone());
        let mut preferences = store.preferences().board.clone();
        let writer = PreferenceWriter::start(store);
        let dirty = AtomicBool::new(false);
        let started = Instant::now();
        assert!(!close_board(
            &mut ui,
            &mut preferences,
            &writer,
            &dirty,
            None,
            |_| {}
        ));
        let elapsed = started.elapsed();
        assert!(
            ui.process.try_wait().unwrap().is_some(),
            "the board still runs"
        );
        assert!(writer.finish().is_empty());
        assert!(!path.exists());
        assert!(!dirty.load(Ordering::Acquire));
        assert_eq!(preferences, BoardPreferences::default());
        elapsed
    }

    #[test]
    fn tray_quit_kills_a_hung_board_at_the_stop_timeout() {
        let elapsed = quit_without_a_save(start_board("hung"));
        assert!(
            (Duration::from_secs(3)..Duration::from_secs(4)).contains(&elapsed),
            "Quit waited {elapsed:?} for a hung board"
        );
    }

    #[test]
    fn tray_quit_with_the_board_already_gone_returns_at_once() {
        let mut ui = start_board("gone");
        until("the board exits", || {
            ui.process.try_wait().unwrap().is_some()
        });
        let elapsed = quit_without_a_save(ui);
        assert!(
            elapsed < Duration::from_secs(1),
            "Quit waited {elapsed:?} for a board that had exited"
        );
    }
}
