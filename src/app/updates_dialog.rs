//! In-app update dialog and ready-update banner; stays local to the board.
use eframe::egui::{self, Context, Frame, Id};
use token_ashtray::updates::{Unavailable, UpdateStatus};

pub(super) const CHECK_CONTROL: &str = "Check for updates now";
pub(super) const RESTART_CONTROL: &str = "Update & restart";
pub(super) const RELEASES_URL: &str = "https://github.com/rammicz/token-ashtray/releases";

#[derive(Default)]
pub(super) struct DialogAction {
    pub check_now: bool,
    pub apply_and_restart: bool,
    pub updates_enabled: Option<bool>,
}

#[derive(Default)]
pub(super) struct BannerAction {
    pub apply_and_restart: bool,
    pub open_dialog: bool,
    pub dismiss: Option<String>,
}

/// The version of a downloaded, verified update waiting to be installed.
pub(super) fn ready_version(status: &UpdateStatus) -> Option<&str> {
    match status {
        UpdateStatus::Ready(version) | UpdateStatus::InstallFailed { version, .. } => Some(version),
        _ => None,
    }
}

/// Compact inline notice shown at the top of the board when a verified update
/// is ready to install. Renders nothing when no update is ready or dismissed.
pub(super) fn draw_banner(
    ui: &mut egui::Ui,
    status: &UpdateStatus,
    can_self_update: bool,
    dismissed_version: Option<&str>,
) -> BannerAction {
    let mut action = BannerAction::default();
    let Some(version) = ready_version(status) else {
        return action;
    };
    if dismissed_version == Some(version) {
        return action;
    }
    let colors = super::palette(ui.ctx());
    Frame::new()
        .fill(colors.surface)
        .stroke(egui::Stroke::new(1.0_f32, colors.blue))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let heading = match status {
                    UpdateStatus::InstallFailed { .. } => {
                        format!("Update {version} is ready to retry")
                    }
                    _ => format!("Update {version} is ready"),
                };
                ui.label(egui::RichText::new(heading).strong().color(colors.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let dismiss = ui.button("Later");
                    dismiss.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            "Dismiss update notice",
                        )
                    });
                    if dismiss.clicked() {
                        action.dismiss = Some(version.to_owned());
                    }
                    let details = ui.button("Details");
                    if details.clicked() {
                        action.open_dialog = true;
                    }
                    if can_self_update {
                        let restart = ui.button(
                            egui::RichText::new(RESTART_CONTROL)
                                .strong()
                                .color(colors.blue),
                        );
                        if restart.clicked() {
                            action.apply_and_restart = true;
                        }
                    }
                });
            });
        });
    ui.add_space(4.0);
    action
}

pub(super) fn show(
    ctx: &Context,
    requested: bool,
    status: &UpdateStatus,
    updates_enabled: bool,
    can_self_update: bool,
    request_error: Option<&str>,
) -> DialogAction {
    let mut action = DialogAction::default();
    let state = Id::new(("updates-dialog-open", ctx.viewport_id()));
    let was_open = ctx.data(|data| data.get_temp::<bool>(state).unwrap_or(false));
    let mut open = was_open || requested;
    if !open {
        return action;
    }
    if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        ctx.data_mut(|data| data.insert_temp(state, false));
        return action;
    }
    let checking = matches!(status, UpdateStatus::Checking);
    let screen = ctx.screen_rect();
    let width = (screen.width() - 48.0).clamp(160.0, 440.0);
    let height = (screen.height() - 48.0).clamp(120.0, 360.0);
    egui::Window::new("Updates")
        .id(Id::new(("updates-dialog", ctx.viewport_id())))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .constrain_to(screen.shrink(8.0))
        .fixed_size(egui::vec2(width, height))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Updates");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let close = ui.button("Close").on_hover_text("Close Updates");
                    close.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Close Updates")
                    });
                    if requested && !was_open {
                        close.request_focus();
                    }
                    if close.clicked() {
                        open = false;
                    }
                });
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("updates-dialog-content")
                .auto_shrink([false, false])
                .max_height((height - 42.0).max(60.0))
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    ui.label(concat!("Installed version: ", env!("CARGO_PKG_VERSION")));
                    ui.add_space(8.0);
                    if let Some(error) = request_error {
                        let label = ui.colored_label(ui.visuals().error_fg_color, error);
                        ui.ctx().accesskit_node_builder(label.id, |node| {
                            node.set_live(egui::accesskit::Live::Polite);
                        });
                        ui.add_space(8.0);
                    }
                    ui.horizontal_wrapped(|ui| {
                        if checking && !crate::platform::reduced_motion_requested() {
                            ui.spinner();
                        }
                        let text = super::update_status_text(status);
                        if matches!(status, UpdateStatus::Ready(_) | UpdateStatus::Installed(_)) {
                            ui.strong(text);
                        } else {
                            ui.label(text);
                        }
                    });
                    if ready_version(status).is_some() && !can_self_update {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "This copy was not installed with Token Ashtray Setup, so it cannot replace itself automatically. Download the setup from GitHub Releases to upgrade.",
                            )
                            .small(),
                        );
                    }
                    if matches!(status, UpdateStatus::Unavailable(Unavailable::NoTrustRoot)) {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(
                                "You can still download releases manually from GitHub Releases.",
                            )
                            .small(),
                        );
                    }
                    ui.add_space(12.0);
                    ui.horizontal_wrapped(|ui| {
                        if ready_version(status).is_some() && can_self_update {
                            let restart = ui.button(RESTART_CONTROL);
                            super::reveal_focused_control(&restart);
                            if restart.clicked() {
                                action.apply_and_restart = true;
                            }
                        }
                        let check = ui.add_enabled(!checking, egui::Button::new(CHECK_CONTROL));
                        super::reveal_focused_control(&check);
                        if check.clicked() {
                            action.check_now = true;
                        }
                        super::reveal_focused_control(
                            &ui.hyperlink_to("GitHub Releases", RELEASES_URL),
                        );
                    });
                    ui.add_space(12.0);
                    ui.separator();
                    let mut enabled = updates_enabled;
                    let toggle = ui.checkbox(&mut enabled, super::UPDATES_CONTROL);
                    super::reveal_focused_control(&toggle);
                    if toggle.changed() {
                        action.updates_enabled = Some(enabled);
                    }
                    ui.label(egui::RichText::new(super::UPDATE_EXPLANATION).small());
                });
        });
    ctx.data_mut(|data| data.insert_temp(state, open));
    action
}
