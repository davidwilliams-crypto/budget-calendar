//! Stable shared-budget dialog layout and its cached, explicitly expanded comparison.
use super::*;

/// A conflict is immutable until it is replaced or resolved. Decrypt once, and only build the
/// complete comparison strings when the user expands them. Neither operation belongs in repaint.
pub(super) struct ConflictPreview {
    id: String,
    revision: u64,
    updated_at: String,
    snapshot: Result<budget_core::sharing::Snapshot, String>,
    complete: Option<Vec<String>>,
}

impl ConflictPreview {
    fn new(remote: &Remote, key: &str) -> Self {
        Self {
            id: remote.id.clone(),
            revision: remote.revision,
            updated_at: remote.updated_at.clone(),
            snapshot: client::unlock(remote, key),
            complete: None,
        }
    }

    fn matches(&self, remote: &Remote) -> bool {
        self.id == remote.id && self.revision == remote.revision && self.updated_at == remote.updated_at
    }

    fn complete(&mut self, local: &budget_core::sharing::Snapshot) -> Option<&[String]> {
        if self.complete.is_none() {
            if let Ok(remote) = &self.snapshot {
                let mut rows = vec!["Your local version".into()];
                for (index, snapshot) in [local, remote].into_iter().enumerate() {
                    if index == 1 {
                        rows.push(String::new());
                        rows.push("Current shared version".into());
                    }
                    let json = serde_json::to_string_pretty(snapshot).unwrap_or_default();
                    for line in json.lines() {
                        // A note can occupy megabytes on one JSON line. Bound each displayed row
                        // as well as virtualizing the row count, so repaint work stays bounded.
                        let mut start = 0;
                        for (count, (offset, _)) in line.char_indices().enumerate() {
                            if count != 0 && count % 256 == 0 {
                                rows.push(line[start..offset].to_owned());
                                start = offset;
                            }
                        }
                        rows.push(line[start..].to_owned());
                    }
                }
                self.complete = Some(rows);
            }
        }
        self.complete.as_deref()
    }
}

/// "Discard these changes?" with its two answers. What is discarded can be brought back afterwards.
fn discard_question(ui: &mut egui::Ui, count: usize, consequence: &str, t: &theme::Tokens) -> Option<&'static str> {
    let changes = changes_text(count);
    let mut command = None;
    ui.label(egui::RichText::new(format!("Discard {changes}?")).text_style(ts(SEMI)));
    ui.label(format!("{consequence} A protected copy stays on this device, and you can get your changes back here."));
    ui.horizontal_wrapped(|ui| {
        if theme::danger_button(ui, format!("Discard {changes}"), t).clicked() {
            command = Some("discard");
        }
        if theme::secondary_button(ui, if count == 0 { "Go back" } else { "Keep my changes" }, t).clicked() {
            command = Some("keep-discard");
        }
    });
    command
}

fn shared_field(ui: &mut egui::Ui, label: &str, value: &mut String, secret: bool) -> bool {
    let caption = ui.label(label);
    let response = ui.add(
        theme::input(egui::TextEdit::singleline(value))
            .password(secret)
            .desired_width(ui.available_width()),
    );
    if secret {
        file_password::forget_history(ui.ctx(), &response);
    }
    response.labelled_by(caption.id).lost_focus() && ui.input(|i| i.key_pressed(Key::Enter))
}

impl App {
    pub(super) fn shared_panel_contents(&mut self, ctx: &egui::Context) -> Option<&'static str> {
        if let Some(action) = self.sharing.private_action {
            return self.private_dialog(ctx, action);
        }
        let mut command = None;
        let mut recover = None;
        let busy = self.sharing.job.is_some();
        if let Some(doc) = &self.sharing.document {
            if let Some(remote) = &doc.conflict {
                if self
                    .sharing
                    .preview
                    .as_ref()
                    .is_none_or(|preview| !preview.matches(remote))
                {
                    self.sharing.preview = Some(ConflictPreview::new(remote, &doc.recovery_key));
                }
            } else {
                self.sharing.preview = None;
            }
        } else {
            self.sharing.preview = None;
        }

        let t = self.t.clone();
        let frame = t.card();
        let bounds = ctx.content_rect().shrink(16.0);
        let outer_size = Vec2::new(564.0_f32.min(bounds.width()), 684.0_f32.min(bounds.height()));
        let content_size = (outer_size - frame.total_margin().sum()).max(Vec2::splat(1.0));
        let id = egui::Id::new("shared-budget");
        egui::Modal::new(id)
            .area(egui::Modal::default_area(id).default_size(outer_size))
            .frame(frame)
            .show(ctx, |ui| {
                // An Area supplies the previous frame's size to its contents. Set both dimensions
                // before scrolling so status changes and a smaller previous viewport cannot feed
                // back into the dialog's size.
                ui.set_width(content_size.x);
                ui.set_height(content_size.y);
                ui.heading("Shared budget");
                ui.add(egui::Label::new(egui::RichText::new("Use your passcode to unlock. Save your recovery key for emergencies.")
                    .color(t.text_muted)).truncate())
                    .on_hover_text("Use your passcode to unlock. Save your recovery key for emergencies.");
                let status = self.sharing.status(self.dirty).unwrap_or_else(|| "Sign in or open a saved household.".into());
                let status = if busy { format!("Connecting… {status}") } else { status };
                // A static status has no animation repaint loop and always occupies the same row.
                if let Some(message) = self.sharing.error.as_deref().or(self.sharing.sync_error.as_deref()) {
                    let link = ui.add_sized([content_size.x, 24.0], egui::Label::new(
                        egui::RichText::new(format!("Details: {message}")).color(t.negative).underline()).truncate().halign(egui::Align::Min).sense(egui::Sense::click()))
                        .on_hover_text(message);
                    if link.clicked() { ui.data_mut(|d| d.insert_temp(id.with("show-error"), true)); }
                } else {
                    ui.allocate_ui_with_layout(Vec2::new(content_size.x, 24.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.set_min_size(Vec2::new(content_size.x, 24.0));
                        ui.add(egui::Label::new(&status).truncate()).on_hover_text(&status);
                    });
                }

                let body_height = (ui.available_height() - 58.0).max(1.0);
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical().id_salt("shared_budget_body")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .auto_shrink([false, false]).min_scrolled_height(0.0)
                    .max_height(body_height).show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        if let Some(doc) = &self.sharing.document {
                            ui.label(egui::RichText::new(format!("{} (revision {}, you are {})", doc.working.name, doc.revision, if doc.role == "owner" { "the owner" } else { "a member" }))
                                .text_style(ts(SEMI)));
                            ui.label(format!("Household time zone: {}", doc.working.time_zone));
                            ui.label(format!("Sync account: {} on {}", doc.connection.user.username, doc.connection.server));
                            if ui.button("Copy recovery key").on_hover_text("Copy this household's emergency backup key. Keep it private.").clicked() {
                                command = Some("copy-key");
                            }
                            if doc.role == "owner" && ui.add_enabled(!busy, Button::new("Set or change household passcode…")).on_hover_text("Choose the passcode members type to unlock this household on another device. The recovery key keeps working.").clicked() {
                                command = Some("passcode-open");
                            }
                            if doc.role == "owner" && ui.add_enabled(!busy, Button::new("Remove household passcode")).on_hover_text("New devices will need the recovery key to unlock.").clicked() {
                                command = Some("passcode-remove");
                            }
                            if ui.add_enabled(!busy, Button::new("Sync now")).clicked() { command = Some("sync"); }
                            if doc.conflict.is_none() && ui.button("Export a copy…").clicked() { command = Some("export"); }
                            if let Ok(server) = client::normalize_server(&doc.connection.server) {
                                ui.hyperlink_to("Open the phone app for invitations, members and history", server);
                            }
                            if let Some(remote) = &doc.conflict {
                                ui.separator(); ui.heading("Review both versions");
                                let rewound = doc.rewound();
                                if rewound {
                                    ui.label("The service now holds an earlier or different version, as after restoring a backup. This device still has the newer one. Choose what everyone should have.");
                                }
                                ui.label(format!("Your device: {} payments, {} queued changes", doc.working.payments.len(), doc.pending.len()));
                                if let Some(preview) = &mut self.sharing.preview {
                                    match &preview.snapshot {
                                        Ok(snapshot) => {
                                            ui.label(format!("Current shared: {} payments, {}, {}", snapshot.payments.len(), remote.updated_at, remote.summary));
                                            egui::CollapsingHeader::new("Compare complete contents").show(ui, |ui| {
                                                if let Some(rows) = preview.complete(&doc.working) {
                                                    ui.label(egui::RichText::new("Long lines continue on the next row.").color(t.text_muted));
                                                    ui.scope(|ui| {
                                                        ui.spacing_mut().item_spacing.y = 0.0;
                                                        let height = ui.text_style_height(&egui::TextStyle::Monospace);
                                                        egui::ScrollArea::both().id_salt("shared_conflict_contents")
                                                            .auto_shrink([false, false]).min_scrolled_height(0.0)
                                                            .max_height(200.0).show_rows(ui, height, rows.len(), |ui, range| {
                                                                for row in &rows[range] {
                                                                    ui.add(egui::Label::new(egui::RichText::new(row).monospace()).extend());
                                                                }
                                                            });
                                                    });
                                                }
                                            });
                                        }
                                        Err(error) => { ui.colored_label(t.negative, error); }
                                    }
                                }
                                if rewound {
                                    ui.label("Sending this device’s version replaces what the service holds, including anything others saved after the restore.");
                                }
                                if !doc.pending.is_empty() {
                                    ui.label("Keep mine reapplies only records and settings changed on this device to the current shared version.");
                                }
                                if ui.button("Export local backup…").clicked() { command = Some("export"); }
                                if let Some(count) = self.sharing.confirm_discard {
                                    command = discard_question(ui, count, "The current shared version will replace what is on this device.", &t).or(command);
                                } else {
                                    ui.horizontal_wrapped(|ui| {
                                        if rewound && ui.button("Send this device’s version").clicked() { command = Some("whole"); }
                                        if !doc.pending.is_empty() && ui.button("Keep mine (reapply my changes)").clicked() { command = Some("mine"); }
                                        if ui.button("Use current shared version").clicked() { command = Some("theirs"); }
                                    });
                                }
                            }
                            // A refused edit would otherwise hold back every later one for good.
                            if doc.conflict.is_none() && !doc.pending.is_empty() && !busy && self.sharing.sync_error.is_some() {
                                ui.separator(); ui.heading("Changes not sent yet");
                                if let Some(count) = self.sharing.confirm_discard {
                                    command = discard_question(ui, count, "This device goes back to the version last shared with the household.", &t).or(command);
                                } else {
                                    ui.label(format!("{} saved on this device. Sync tries again by itself. If the service keeps refusing, you can discard them.", changes_text(doc.pending.len())));
                                    if ui.button("Discard unsent changes…").clicked() { command = Some("abandon"); }
                                }
                            }
                            if !self.sharing.discarded.is_empty() {
                                ui.separator(); ui.heading("Changes you discarded");
                                for (index, copy) in self.sharing.discarded.iter().enumerate() {
                                    let what = if copy.changes == 0 { "This device’s earlier version".into() } else { changes_text(copy.changes) };
                                    ui.label(format!("{what}, discarded {}", copy.discarded_at));
                                    let back = ui.add_enabled(doc.conflict.is_none(), Button::new("Get these changes back"))
                                        .on_hover_text("Adds them to the current shared version as new changes.")
                                        .on_disabled_hover_text("Resolve the conflict first.");
                                    if back.clicked() { command = Some("recover"); recover = Some(index); }
                                }
                            }
                        }

                        ui.separator();
                        egui::CollapsingHeader::new("Sign in / open another household")
                            .default_open(self.sharing.document.is_none()).show(ui, |ui| {
                                let old_server = self.sharing.server.clone();
                                let old_username = self.sharing.username.clone();
                                shared_field(ui, "Server address", &mut self.sharing.server, false);
                                shared_field(ui, "Username", &mut self.sharing.username, false);
                                if old_server != self.sharing.server || old_username != self.sharing.username {
                                    // Never submit a password left over from a different destination.
                                    self.sharing.clear_inputs();
                                }
                                let enter = shared_field(ui, "Password", &mut self.sharing.password, true);
                                let ready = !busy && !self.sharing.username.trim().is_empty() && !self.sharing.password.is_empty()
                                    && client::normalize_server(&self.sharing.server).is_ok();
                                if ui.add_enabled(ready, Button::new("Sign in / refresh session")).clicked() || (ready && enter) { command = Some("login"); }
                                if !self.sharing.server.trim().is_empty() {
                                    if let Err(e) = client::normalize_server(&self.sharing.server) { ui.colored_label(t.negative, e); }
                                }
                                if let Some(connection) = &self.sharing.connection {
                                    ui.label(format!("Signed in as {} on {}", connection.user.username, connection.server));
                                    if !client::same_server(&self.sharing.server, &connection.server)
                                        || !self.sharing.username.trim().eq_ignore_ascii_case(&connection.user.username) {
                                        ui.label("Sign in with the new details to see that account’s households.");
                                        return;
                                    }
                                    if let Ok(server) = client::normalize_server(&connection.server) {
                                        ui.hyperlink_to("Open mobile app to set up an account or accept an invitation", server);
                                    }
                                    ui.separator();
                                    if self.sharing.unlock_use_key {
                                        let enter = shared_field(ui, "Recovery key for the household you want to open", &mut self.sharing.key, true);
                                        if ui.button("Use the household passcode instead").clicked() {
                                            self.sharing.key.zeroize();
                                            self.sharing.unlock_use_key = false;
                                        }
                                        let ready = !self.sharing.key.trim().is_empty();
                                        self.open_buttons(ui, busy, ready, enter, &mut command);
                                    } else {
                                        let enter = shared_field(ui, "Household passcode", &mut self.sharing.unlock_passcode, true);
                                        if ui.button("Use the recovery key instead").clicked() {
                                            self.sharing.unlock_passcode.zeroize();
                                            self.sharing.unlock_use_key = true;
                                        }
                                        let ready = !self.sharing.unlock_passcode.trim().is_empty();
                                        self.open_buttons(ui, busy, ready, enter, &mut command);
                                    }
                                    if self.db.is_some() && self.sharing.document.is_none() {
                                        ui.separator();
                                        if !self.sharing.creating && ui.add_enabled(!busy, Button::new("Prepare to share current budget…")).clicked() { command = Some("prepare"); }
                                        if self.sharing.creating {
                                            shared_field(ui, "Household name", &mut self.sharing.name, false);
                                            shared_field(ui, "Household time zone (for example America/Halifax)", &mut self.sharing.zone, false);
                                            shared_field(ui, "New household passcode", &mut self.sharing.passcode_a, true);
                                            shared_field(ui, "Confirm passcode", &mut self.sharing.passcode_b, true);
                                            ui.label("Choose three or more unrelated words. Share the passcode with members and keep this emergency key private.");
                                            let mut key = self.sharing.creation_key.as_str();
                                            let field = ui.add(egui::TextEdit::multiline(&mut key).desired_rows(2).desired_width(ui.available_width()));
                                            accessible_name(ui.ctx(), &field, "Recovery key, read only");
                                            if ui.button("Copy recovery key").clicked() { ui.ctx().copy_text(self.sharing.creation_key.clone()); }
                                            theme::checkbox(ui, true, &mut self.sharing.saved_key, "I saved the recovery key");
                                            let valid = budget_core::passcode::check_passcode(self.sharing.passcode_a.trim());
                                            let matches = self.sharing.passcode_a.trim() == self.sharing.passcode_b.trim();
                                            let name_problem = self.sharing.name_problem();
                                            if let Some(problem) = name_problem { ui.colored_label(t.negative, problem); }
                                            if let Err(error) = &valid { ui.label(error); }
                                            else if !matches { ui.colored_label(t.negative, "The two passcodes do not match."); }
                                            let passcode_ready = valid.is_ok() && matches && name_problem.is_none() && !self.sharing.creation_key.is_empty();
                                            if ui.add_enabled(!busy && self.sharing.saved_key && passcode_ready && !self.has_draft(), Button::new("Share current budget (upload encrypted copy)")).clicked() {
                                                command = Some("create");
                                            }
                                        }
                                    }
                                } else if let Ok(server) = client::normalize_server(&self.sharing.server) {
                                    ui.hyperlink_to("Open mobile app for account setup / invitation", server);
                                }
                            });
                        ui.separator();
                        if ui.add_enabled(!busy, Button::new("Open cached shared budget on this device")).clicked() { command = Some("cache"); }
                        if self.sharing.creation_path().exists() {
                            ui.label("A household you started to share on this device was not confirmed by the service.");
                            if self.sharing.confirm_drop {
                                ui.label("Drop it? Nothing in your budget changes. If the service did create it, the recovery key you saved still opens it.");
                                ui.horizontal_wrapped(|ui| {
                                    if theme::danger_button(ui, "Drop pending household", &t).clicked() { command = Some("drop-create-now"); }
                                    if theme::secondary_button(ui, "Keep it", &t).clicked() { command = Some("keep-create"); }
                                });
                            } else {
                                ui.horizontal_wrapped(|ui| {
                                    if ui.add_enabled(!busy, Button::new("Resume pending household creation")).clicked() { command = Some("resume-create"); }
                                    if ui.add_enabled(!busy, Button::new("Drop it…")).clicked() { command = Some("drop-create"); }
                                });
                            }
                        }
                        if let Some(error) = self.sharing.error.as_deref().or(self.sharing.sync_error.as_deref()) {
                            ui.separator();
                            let details = ui.colored_label(t.negative, error);
                            if ui.data_mut(|d| d.remove_temp::<bool>(id.with("show-error"))).unwrap_or(false) {
                                details.scroll_to_me(Some(egui::Align::Center));
                            }
                        }
                    });
                ui.separator();
                if theme::secondary_button(ui, "Close", &t).clicked() || editor::dialog_escape(ctx) {
                    self.sharing.clear_inputs();
                    self.sharing.confirm_discard = None;
                    self.sharing.confirm_drop = false;
                    self.sharing.open = false;
                    command = None;
                }
            });
        self.sharing.recover = recover;
        command
    }
    /// One row of household Open buttons, shared by the passcode and recovery-key unlock paths.
    fn open_buttons(
        &mut self,
        ui: &mut egui::Ui,
        busy: bool,
        ready: bool,
        enter: bool,
        command: &mut Option<&'static str>,
    ) {
        for budget in &self.sharing.budgets {
            let label = format!(
                "Open {} (revision {})",
                budget["name"].as_str().unwrap_or("Household"),
                budget["revision"]
            );
            if ui.add_enabled(!busy && ready, Button::new(label)).clicked()
                || (enter && !busy && ready && self.sharing.budgets.len() == 1)
            {
                *command = Some("open");
                self.sharing.name = budget["id"].as_str().unwrap_or_default().into();
            }
        }
    }
    /// Keep Cancel and the explicit confirmation reachable while the form scrolls.
    fn private_dialog(&mut self, ctx: &egui::Context, action: PrivateAction) -> Option<&'static str> {
        let (title, confirm, explanation) = match action {
            PrivateAction::ChangePasscode => ("Household passcode", "Save passcode",
                "Verify your current passcode or recovery key. Choose three or more unrelated words and share them with members."),
            PrivateAction::RemovePasscode => ("Remove household passcode?", "Remove passcode",
                "Members will need the recovery key on new devices. Enter your saved key to confirm you can still unlock this household."),
            PrivateAction::Export => ("Export a budget copy", "Choose file…",
                "This standalone .bgt file includes your current changes. Your shared budget will stay open."),
            PrivateAction::CopyKey => ("Copy recovery key?", "Copy key",
                "The key can unlock this household even after a passcode change. Clipboard history or other apps may retain it. Save it privately, then clear the clipboard."),
        };
        let t = self.t.clone();
        let bounds = ctx.content_rect().shrink(12.0);
        let height = match action {
            PrivateAction::CopyKey => 256.0,
            PrivateAction::RemovePasscode => 310.0,
            _ => 452.0,
        };
        let size = Vec2::new(476.0, height).min(bounds.size());
        let frame = t.card();
        let inner = (size - frame.total_margin().sum()).max(Vec2::splat(1.0));
        let id = egui::Id::new(("shared-private", action as u8));
        let mut command = None;
        let mut enter = false;
        egui::Modal::new(id)
            .area(egui::Modal::default_area(id).default_size(size))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(inner.x);
                ui.set_height(inner.y);
                ui.heading(title);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .min_scrolled_height(0.0)
                    .max_height((ui.available_height() - 55.0).max(1.0))
                    .show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.label(explanation);
                        if matches!(action, PrivateAction::ChangePasscode | PrivateAction::RemovePasscode) {
                            let label = if action == PrivateAction::ChangePasscode {
                                "Current passcode or recovery key"
                            } else {
                                "Saved recovery key"
                            };
                            shared_field(ui, label, &mut self.sharing.current_secret, true);
                        }
                        if action == PrivateAction::Export
                            && theme::checkbox(ui, true, &mut self.sharing.protect_export, "Protect with a file password").changed()
                        {
                            self.sharing.passcode_a.zeroize();
                            self.sharing.passcode_b.zeroize();
                        }
                        match action {
                            PrivateAction::ChangePasscode => {
                                shared_field(ui, "New passcode", &mut self.sharing.passcode_a, true);
                                enter =
                                    shared_field(ui, "Confirm new passcode", &mut self.sharing.passcode_b, true);
                            }
                            PrivateAction::Export if self.sharing.protect_export => {
                                shared_field(ui, "File password", &mut self.sharing.passcode_a, true);
                                enter =
                                    shared_field(ui, "Confirm file password", &mut self.sharing.passcode_b, true);
                            }
                            PrivateAction::Export => {
                                ui.colored_label(t.negative, "Anyone with this file can read the entire budget.");
                            }
                            _ => {}
                        }
                        if let Some(reason) = self.sharing.private_input_error(action) {
                            ui.label(reason);
                        }
                    });
                let busy = self.sharing.job.is_some()
                    && matches!(action, PrivateAction::ChangePasscode | PrivateAction::RemovePasscode);
                let valid = !busy && self.sharing.private_input_error(action).is_none();
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if theme::secondary_button(ui, "Cancel", &t).clicked() {
                        command = Some("private-cancel");
                    }
                    let clicked = ui
                        .add_enabled_ui(valid, |ui| {
                            if action == PrivateAction::RemovePasscode {
                                theme::danger_button(ui, confirm, &t)
                            } else {
                                theme::primary_button(ui, confirm, &t)
                            }
                        })
                        .inner
                        .clicked();
                    if valid && (clicked || enter) {
                        command = Some("private-confirm");
                    }
                });
            });
        if editor::dialog_escape(ctx) {
            command = Some("private-cancel");
        }
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (App, PathBuf) {
        let (mut app, dir) = crate::lifecycle_tests::fixture();
        app.sharing.cache = dir.join("shared.enc");
        let snapshot = snapshot_from_db_with_operation(
            app.db.as_ref().unwrap(),
            &uuid::Uuid::new_v4().to_string(),
            "Fixture household",
            "America/Halifax",
            None,
            &uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
        let key = client::generate_recovery_key();
        let connection = Connection {
            server: "http://127.0.0.1:8787".into(),
            token: "fixture-session".into(),
            user: client::User {
                id: "fixture".into(),
                username: "fixture".into(),
            },
        };
        let remote = Remote {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            revision: 1,
            payload: client::seal(&snapshot, &key, 1).unwrap(),
            updated_at: "fixture-1".into(),
            role: "owner".into(),
            summary: "Fixture update".into(),
        };
        app.sharing.document = Some(SharedDocument::open(connection.clone(), key, remote).unwrap());
        app.sharing.server = connection.server.clone();
        app.sharing.username = connection.user.username.clone();
        app.sharing.connection = Some(connection);
        app.sharing.open = true;
        app.dirty = false;
        (app, dir)
    }

    fn context(app: &App) -> egui::Context {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply(&ctx, &app.t);
        ctx
    }

    fn frame(
        ctx: &egui::Context,
        app: &mut App,
        size: Vec2,
        scale: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut input = egui::RawInput {
            time: Some(ctx.input(|i| i.time) + 0.1),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        ctx.run(input, |ctx| app.shared_panel(ctx))
    }

    fn visible_text(output: &egui::FullOutput, label: &str) -> Option<egui::Rect> {
        fn find(shape: &egui::Shape, clip: egui::Rect, label: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                    clip.expand(1.0).contains_rect(rect).then_some(rect)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, clip, label)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|shape| find(&shape.shape, shape.clip_rect, label))
    }

    fn settled(ctx: &egui::Context, app: &mut App, size: Vec2, scale: f32) -> egui::FullOutput {
        let mut output = frame(ctx, app, size, scale, vec![]);
        for _ in 0..3 {
            output = frame(ctx, app, size, scale, vec![]);
        }
        output
    }

    fn click(ctx: &egui::Context, app: &mut App, size: Vec2, pos: egui::Pos2) {
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                size,
                1.0,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
    }

    fn scroll_to(ctx: &egui::Context, app: &mut App, size: Vec2, label: &str) -> egui::FullOutput {
        for _ in 0..100 {
            let output = settled(ctx, app, size, 1.0);
            if visible_text(&output, label).is_some() {
                return output;
            }
            let modal = ctx.memory(|m| m.area_rect(egui::Id::new("shared-budget"))).unwrap();
            // The left edge of the body is outside the indented conflict comparison's nested
            // scroll area, so this exercises the outer scroll as a user can with its scrollbar.
            let pos = egui::pos2(modal.min.x + 20.0, modal.min.y + 140.0);
            frame(
                ctx,
                app,
                size,
                1.0,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: Vec2::new(0.0, -80.0),
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        panic!("{label} must be reachable by scrolling");
    }

    #[test]
    fn unlock_leads_with_the_passcode_and_keeps_the_key_one_toggle_away() {
        let (mut app, dir) = fixture();
        app.sharing.document = None;
        app.sharing.budgets = vec![json!({"id":"fixture-budget","name":"Household","revision":1})];
        app.sharing.unlock_passcode.clear();
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        let output = scroll_to(&ctx, &mut app, size, "Household passcode");
        assert!(
            visible_text(&output, "Household passcode").is_some(),
            "the passcode field leads"
        );
        assert!(
            visible_text(&output, "Recovery key for the household you want to open").is_none(),
            "the key field waits behind its toggle"
        );
        // The owner actions of an open household are absent while signing in afresh.
        assert!(visible_text(&output, "Set or change household passcode…").is_none());
        // Toggle to the recovery key, and back to the passcode.
        let toggle = visible_text(&output, "Use the recovery key instead")
            .expect("the key remains one click away")
            .center();
        click(&ctx, &mut app, size, toggle);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Recovery key for the household you want to open").is_some());
        let back = visible_text(&output, "Use the household passcode instead")
            .expect("the passcode returns")
            .center();
        click(&ctx, &mut app, size, back);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Household passcode").is_some());
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_open_household_offers_its_owner_passcode_actions() {
        let (mut app, dir) = fixture();
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(
            visible_text(&output, "Set or change household passcode…").is_some(),
            "an owner sets or changes the passcode"
        );
        assert!(visible_text(&output, "Remove household passcode").is_some());
        // Changing a passcode requires the current secret as well as the new passcode twice.
        let open = visible_text(&output, "Set or change household passcode…")
            .unwrap()
            .center();
        click(&ctx, &mut app, size, open);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Current passcode or recovery key").is_some());
        assert!(visible_text(&output, "Confirm new passcode").is_some());
        assert!(visible_text(&output, "Save passcode").is_some());
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn polling_and_errors_do_not_move_household_actions() {
        let (mut app, dir) = fixture();
        let ctx = context(&app);
        let size = Vec2::new(900.0, 600.0);
        let output = settled(&ctx, &mut app, size, 1.0);
        let before: Vec<_> = ["Copy recovery key", "Sync now"]
            .map(|label| visible_text(&output, label).unwrap_or_else(|| panic!("{label} must be visible")))
            .into();
        let (send, recv) = mpsc::channel();
        app.sharing.job = Some(recv);
        for phase in 0..4 {
            if phase == 1 {
                app.sharing.error = Some(
                    "The server is unavailable. Your queued changes remain protected on this device. ".repeat(30),
                );
            }
            if phase == 2 {
                app.sharing.job = None;
            }
            if phase == 3 {
                app.sharing.error = None;
            }
            let output = settled(&ctx, &mut app, size, 1.0);
            for (label, before) in ["Copy recovery key", "Sync now"].into_iter().zip(&before) {
                assert_eq!(
                    visible_text(&output, label).as_ref(),
                    Some(before),
                    "{label} moved during phase {phase}"
                );
            }
        }
        drop(send);
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_actions_require_confirmation_and_do_not_leak_into_the_next_dialog() {
        let (mut app, dir) = fixture();
        let ctx = context(&app);
        let size = Vec2::new(860.0, 640.0);
        for (button, title) in [
            ("Remove household passcode", "Remove household passcode?"),
            ("Set or change household passcode…", "Household passcode"),
            ("Export a copy…", "Export a budget copy"),
            ("Copy recovery key", "Copy recovery key?"),
        ] {
            press(&ctx, &mut app, size, button);
            let output = settled(&ctx, &mut app, size, 1.0);
            assert!(visible_text(&output, title).is_some(), "{button} needs confirmation");
            assert!(app.sharing.job.is_none());
            assert!(app.sharing.protect_export);
            app.sharing.passcode_a = "discard this fixture".into();
            app.sharing.passcode_b = "another fixture".into();
            app.sharing.current_secret = "private fixture".into();
            frame(
                &ctx,
                &mut app,
                size,
                1.0,
                vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            );
            assert!(app.sharing.private_action.is_none() && app.sharing.open);
            assert!(
                app.sharing.passcode_a.is_empty()
                    && app.sharing.passcode_b.is_empty()
                    && app.sharing.current_secret.is_empty()
            );
        }
        app.sharing.password = "temporary".into();
        app.sharing.key = client::generate_recovery_key();
        app.sharing.creation_key = client::generate_recovery_key();
        press(&ctx, &mut app, size, "Close");
        assert!(
            app.sharing.password.is_empty() && app.sharing.key.is_empty() && app.sharing.creation_key.is_empty()
        );
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn private_dialogs_keep_confirmation_and_cancel_in_reach_on_small_screens() {
        for (action, label) in [
            (PrivateAction::ChangePasscode, "Save passcode"),
            (PrivateAction::RemovePasscode, "Remove passcode"),
            (PrivateAction::Export, "Choose file…"),
            (PrivateAction::CopyKey, "Copy key"),
        ] {
            let (mut app, dir) = fixture();
            app.sharing.private_form(action);
            let ctx = context(&app);
            let size = Vec2::new(360.0, 240.0);
            let output = settled(&ctx, &mut app, size, 2.0);
            assert!(visible_text(&output, "Cancel").is_some(), "{label} has no way out");
            assert!(visible_text(&output, label).is_some(), "hidden {label}");
            drop(app);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn compact_and_high_dpi_dialogs_fit_and_keep_close_visible() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let (mut app, dir) = fixture();
            let ctx = context(&app);
            for physical in [
                Vec2::new(1200.0, 800.0),
                Vec2::new(900.0, 600.0),
                Vec2::new(720.0, 480.0),
            ] {
                let size = physical / scale;
                let output = settled(&ctx, &mut app, size, scale);
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                let modal = ctx.memory(|m| m.area_rect(egui::Id::new("shared-budget"))).unwrap();
                assert!(
                    screen.expand(1.0).contains_rect(modal),
                    "scale {scale}, viewport {size:?}, modal {modal:?}"
                );
                assert!(
                    visible_text(&output, "Close").is_some(),
                    "Close must be visible at scale {scale}, {size:?}"
                );
            }
            drop(app);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn pinned_close_works_with_long_errors_and_escape_preserves_the_document() {
        let (mut app, dir) = fixture();
        let before = serde_json::to_value(app.sharing.document.as_ref().unwrap()).unwrap();
        app.sharing.error = Some("Fixture connection error. ".repeat(100));
        let ctx = context(&app);
        let size = Vec2::new(640.0, 400.0);
        let output = settled(&ctx, &mut app, size, 1.5);
        let pos = visible_text(&output, "Close")
            .expect("long errors must not hide Close")
            .center();
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut app,
                size,
                1.5,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(!app.sharing.open);
        app.sharing.open = true;
        settled(&ctx, &mut app, size, 1.5);
        frame(
            &ctx,
            &mut app,
            size,
            1.5,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(!app.sharing.open);
        assert_eq!(
            serde_json::to_value(app.sharing.document.as_ref().unwrap()).unwrap(),
            before
        );
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn background_job_status_does_not_create_an_animation_repaint_loop() {
        let (mut app, dir) = fixture();
        let (send, recv) = mpsc::channel();
        app.sharing.job = Some(recv);
        let ctx = context(&app);
        let output = settled(&ctx, &mut app, Vec2::new(900.0, 600.0), 1.0);
        let repaint = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!(
            repaint >= Duration::from_secs(1),
            "a static pending status must not request animation frames: {repaint:?}"
        );
        drop(send);
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn long_household_lists_and_creation_fields_remain_reachable_with_close_pinned() {
        for creation in [false, true] {
            let (mut app, dir) = fixture();
            app.sharing.document = None;
            app.sharing.key = client::generate_recovery_key();
            app.sharing.creation_key = client::generate_recovery_key();
            app.sharing.creating = creation;
            app.sharing.saved_key = true;
            if !creation {
                app.sharing.budgets = (0..50)
                    .map(|index| {
                        json!({"id":format!("fixture-{index}"),
                    "name":format!("Household {index}"),"revision":1})
                    })
                    .collect();
            }
            let ctx = context(&app);
            let size = Vec2::new(640.0, 400.0);
            let initial = settled(&ctx, &mut app, size, 1.0);
            assert!(visible_text(&initial, "Server address").is_some());
            let close = visible_text(&initial, "Close").unwrap();
            let label = if creation {
                "Share current budget (upload encrypted copy)"
            } else {
                "Open Household 49 (revision 1)"
            };
            let output = scroll_to(&ctx, &mut app, size, label);
            assert_eq!(visible_text(&output, "Close"), Some(close));
            let output = scroll_to(&ctx, &mut app, size, "Open cached shared budget on this device");
            assert_eq!(visible_text(&output, "Close"), Some(close));
            assert!(app.sharing.open);
            drop(app);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    /// A real click on whatever button paints `label`, scrolling to it first.
    fn press(ctx: &egui::Context, app: &mut App, size: Vec2, label: &str) {
        // The dialog can still be gliding when the text first comes into view. Click where it stops.
        let mut at = visible_text(&scroll_to(ctx, app, size, label), label);
        for _ in 0..20 {
            let now = visible_text(&settled(ctx, app, size, 1.0), label);
            if now == at {
                break;
            }
            at = now;
        }
        click(ctx, app, size, at.expect(label).center());
    }

    #[test]
    fn using_the_shared_version_names_the_count_and_can_be_cancelled_or_undone() {
        let (mut app, dir) = fixture();
        let doc = app.sharing.document.as_mut().unwrap();
        let mut theirs = doc.working.clone();
        theirs.notes = "Other device fixture".into();
        for note in ["First queued fixture", "Second queued fixture"] {
            let mut mine = doc.working.clone();
            mine.notes = note.into();
            doc.capture(mine).unwrap();
        }
        doc.conflict = Some(Remote {
            id: theirs.id.clone(),
            name: theirs.name.clone(),
            revision: 2,
            payload: client::seal(&theirs, &doc.recovery_key, 2).unwrap(),
            updated_at: "fixture-2".into(),
            role: "owner".into(),
            summary: "Fixture conflict".into(),
        });
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        press(&ctx, &mut app, size, "Use current shared version");
        // The owner's passcode actions sit above the resolution, so the prompt asks to be scrolled to.
        let output = scroll_to(&ctx, &mut app, size, "Discard 2 unsynced changes?");
        assert!(visible_text(&output, "Discard 2 unsynced changes?").is_some());
        assert_eq!(
            app.sharing.document.as_ref().unwrap().pending.len(),
            2,
            "the first click only asks"
        );

        press(&ctx, &mut app, size, "Keep my changes");
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Discard 2 unsynced changes?").is_none());
        assert_eq!(app.sharing.document.as_ref().unwrap().pending.len(), 2);

        press(&ctx, &mut app, size, "Use current shared version");
        press(&ctx, &mut app, size, "Discard 2 unsynced changes");
        let doc = app.sharing.document.as_ref().unwrap();
        assert!(
            doc.conflict.is_none() && doc.pending.is_empty(),
            "{:?}",
            app.sharing.error
        );
        assert_eq!(doc.working.notes, "Other device fixture");

        app.sharing.open = true;
        press(&ctx, &mut app, size, "Get these changes back");
        let doc = app.sharing.document.as_ref().unwrap();
        assert_eq!(doc.working.notes, "Second queued fixture", "{:?}", app.sharing.error);
        assert_eq!(doc.pending.len(), 1);
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refused_edit_and_a_waiting_household_can_both_be_dropped_from_the_dialog() {
        let (mut app, dir) = fixture();
        let doc = app.sharing.document.as_mut().unwrap();
        let mut mine = doc.working.clone();
        mine.notes = "Refused fixture edit".into();
        doc.capture(mine).unwrap();
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Discard unsent changes…").is_none(), "nothing has been refused yet");
        app.sharing.sync_error = Some("The service refused this.".into());
        press(&ctx, &mut app, size, "Discard unsent changes…");
        assert_eq!(app.sharing.document.as_ref().unwrap().pending.len(), 1, "the first click only asks");
        press(&ctx, &mut app, size, "Discard 1 unsynced change");
        let doc = app.sharing.document.as_ref().unwrap();
        assert!(doc.pending.is_empty() && doc.working == doc.baseline, "{:?}", app.sharing.error);

        let doc = doc.clone();
        let candidate =
            CreationCandidate::new(doc.connection.clone(), doc.recovery_key.clone(), String::new(), doc.working).unwrap();
        app.sharing.persist_creation(&candidate).unwrap();
        let path = app.sharing.creation_path();
        app.sharing.open = true;
        press(&ctx, &mut app, size, "Drop it…");
        assert!(path.exists(), "dropping asks first");
        press(&ctx, &mut app, size, "Drop pending household");
        assert!(!path.exists() && app.sharing.error.is_none(), "{:?}", app.sharing.error);
        let output = settled(&ctx, &mut app, size, 1.0);
        assert!(visible_text(&output, "Resume pending household creation").is_none());
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_rolled_back_service_offers_to_send_this_devices_version() {
        let (mut app, dir) = fixture();
        let doc = app.sharing.document.as_mut().unwrap();
        doc.revision = 5;
        let mut backup = doc.working.clone();
        backup.notes = "From the backup".into();
        let mine = doc.working.notes.clone();
        doc.conflict = Some(Remote {
            id: backup.id.clone(),
            name: backup.name.clone(),
            revision: 2,
            payload: client::seal(&backup, &doc.recovery_key, 2).unwrap(),
            updated_at: "fixture-2".into(),
            role: "owner".into(),
            summary: "Fixture backup".into(),
        });
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        let output = scroll_to(&ctx, &mut app, size, "Send this device’s version");
        assert!(visible_text(&output, "Keep mine (reapply my changes)").is_none(), "there is nothing unsent to reapply");
        press(&ctx, &mut app, size, "Send this device’s version");
        let doc = app.sharing.document.as_ref().unwrap();
        assert!(doc.conflict.is_none(), "{:?}", app.sharing.error);
        assert_eq!((doc.revision, doc.pending.len(), &doc.working.notes), (2, 1, &mine));
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn large_conflict_comparison_is_lazy_cached_virtualized_and_leaves_resolution_reachable() {
        let (mut app, dir) = fixture();
        let doc = app.sharing.document.as_mut().unwrap();
        let mut snapshot = doc.working.clone();
        snapshot.notes = "A long Unicode fixture note: café 漢字. ".repeat(1_000);
        let payment = snapshot.payments[0].clone();
        snapshot.payments = (1..=200)
            .map(|id| {
                let mut payment = payment.clone();
                payment.id = format!("fixture-{id}");
                payment.payment.id = id;
                payment
            })
            .collect();
        snapshot.next_id = 201;
        doc.conflict = Some(Remote {
            id: snapshot.id.clone(),
            name: snapshot.name.clone(),
            revision: 2,
            payload: client::seal(&snapshot, &doc.recovery_key, 2).unwrap(),
            updated_at: "fixture-2".into(),
            role: "owner".into(),
            summary: "Fixture conflict".into(),
        });
        let ctx = context(&app);
        let size = Vec2::new(900.0, 700.0);
        let mut output = settled(&ctx, &mut app, size, 1.0);
        let preview = app.sharing.preview.as_ref().unwrap();
        assert_eq!(preview.snapshot.as_ref().unwrap(), &snapshot);
        assert!(
            preview.complete.is_none(),
            "collapsed comparisons must not serialize full snapshots"
        );
        let snapshot_address = preview.snapshot.as_ref().unwrap() as *const _;
        let pos = visible_text(&output, "Compare complete contents").unwrap().center();
        click(&ctx, &mut app, size, pos);
        output = settled(&ctx, &mut app, size, 1.0);
        let rows = app.sharing.preview.as_ref().unwrap().complete.as_ref().unwrap();
        assert!(
            rows.len() > 2_000,
            "the fixture must be large enough to require virtualization"
        );
        assert!(rows.iter().all(|row| row.chars().count() <= 256));
        let rows_address = rows.as_ptr();
        for _ in 0..6 {
            output = frame(&ctx, &mut app, size, 1.0, vec![]);
        }
        let preview = app.sharing.preview.as_ref().unwrap();
        assert_eq!(
            preview.snapshot.as_ref().unwrap() as *const _,
            snapshot_address,
            "repaint must reuse decrypted conflict"
        );
        assert_eq!(
            preview.complete.as_ref().unwrap().as_ptr(),
            rows_address,
            "repaint must reuse comparison rows"
        );
        fn count_text(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Text(_) => 1,
                egui::Shape::Vec(shapes) => shapes.iter().map(count_text).sum(),
                _ => 0,
            }
        }
        let labels: usize = output.shapes.iter().map(|shape| count_text(&shape.shape)).sum();
        assert!(labels < 80, "only visible comparison rows may be painted, got {labels}");
        let output = scroll_to(&ctx, &mut app, size, "Use current shared version");
        assert!(visible_text(&output, "Close").is_some());
        assert!(app.sharing.document.as_ref().unwrap().conflict.is_some());

        // Replacing a remote revision must discard both the decrypted snapshot and old row cache.
        app.sharing
            .document
            .as_mut()
            .unwrap()
            .conflict
            .as_mut()
            .unwrap()
            .revision = 3;
        settled(&ctx, &mut app, size, 1.0);
        let preview = app.sharing.preview.as_ref().unwrap();
        assert_eq!(preview.revision, 3);
        assert!(
            preview.snapshot.is_err(),
            "changed authentication data must not reuse an old successful unlock"
        );
        assert!(preview.complete.is_none());
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
