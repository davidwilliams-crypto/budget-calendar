//! Passwords for newly protected files. Opening an older file keeps accepting
//! the password it was saved with, even if shorter than the current minimum.
use super::*;
use zeroize::{Zeroize, Zeroizing};

pub(super) fn password_problem(first: &str, confirmation: &str) -> Option<&'static str> {
    if first.trim().chars().count() < 8 {
        Some("Choose a file password of at least 8 characters.")
    } else if first.len() > budget_core::sealed::MAX_PASSWORD_BYTES {
        Some("This file password is too long.")
    } else if first != confirmation {
        Some("The file passwords do not match.")
    } else {
        None
    }
}

/// Egui keeps undo history by widget ID. Reopening a cleared password field
/// must never allow Ctrl+Z to bring back a previous password.
pub(super) fn forget_history(ctx: &egui::Context, field: &egui::Response) {
    if let Some(mut state) = egui::TextEdit::load_state(ctx, field.id) {
        state.clear_undoer();
        egui::TextEdit::store_state(ctx, field.id, state);
    }
}

#[derive(Default)]
pub(super) struct SaveEncrypted {
    first: String,
    confirmation: String,
    error: Option<String>,
    focused: bool,
}

impl Drop for SaveEncrypted {
    fn drop(&mut self) {
        self.first.zeroize();
        self.confirmation.zeroize();
    }
}

fn field(ui: &mut egui::Ui, label: &str, text: &mut String) -> egui::Response {
    let id = ui.label(label).id;
    let response = ui
        .add(
            theme::input(TextEdit::singleline(text))
                .password(true)
                .desired_width(ui.available_width()),
        )
        .labelled_by(id);
    forget_history(ui.ctx(), &response);
    response
}

impl App {
    pub(super) fn encrypted_file_prompt(&mut self, ctx: &egui::Context) {
        let Some(mut form) = self.dialogs.encrypt.take() else {
            return;
        };
        let mut cancel = false;
        let mut save = false;
        let t = &self.t;
        let bounds = ctx.content_rect().shrink(12.0);
        let size = bounds.size().min(Vec2::new(464.0, 372.0));
        let frame = t.card();
        let inner = (size - frame.total_margin().sum()).max(Vec2::splat(1.0));
        let id = egui::Id::new("save-encrypted");
        egui::Modal::new(id).area(egui::Modal::default_area(id).default_size(size))
            .frame(frame).show(ctx, |ui| {
                ui.set_width(inner.x);
                ui.set_height(inner.y);
                ui.heading("Save encrypted as");
                let mut entered = false;
                egui::ScrollArea::vertical().min_scrolled_height(0.0).auto_shrink([false, false])
                    .max_height((ui.available_height() - 56.0).max(1.0)).show(ui, |ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                        ui.label("Save your changes to a new encrypted budget and switch to it. The original file and earlier backups keep their current protection.");
                        ui.label(RichText::new("Save the password somewhere safe. It cannot be recovered.").color(t.text_muted));
                        let first = field(ui, "File password", &mut form.first);
                        let second = field(ui, "Confirm file password", &mut form.confirmation);
                        if !form.focused {
                            first.request_focus();
                            form.focused = true;
                        }
                        if first.changed() || second.changed() { form.error = None; }
                        if first.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) { second.request_focus(); }
                        entered = second.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if let Some(error) = form.error.as_deref() {
                            ui.colored_label(theme::legible(t.negative, t.surface), error);
                        } else if let Some(help) = password_problem(&form.first, &form.confirmation) {
                            ui.label(help);
                        }
                    });
                let valid = password_problem(&form.first, &form.confirmation).is_none();
                ui.separator();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let choose = ui.add_enabled_ui(valid, |ui| theme::primary_button(ui, "Choose new file…", t)).inner;
                    save = valid && (choose.clicked() || entered);
                    cancel = theme::secondary_button(ui, "Cancel", t).clicked();
                });
            });
        if cancel || editor::dialog_escape(ctx) {
            return;
        }
        if save {
            let name = self
                .file
                .as_deref()
                .and_then(Path::file_stem)
                .and_then(|n| n.to_str())
                .unwrap_or("budget");
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Budget", &["bgt"])
                .set_file_name(format!("{name}-encrypted.bgt"))
                .save_file()
            {
                match self.save_encrypted_as(&with_bgt_extension(path), form.first.clone()) {
                    Ok(()) => return,
                    Err(error) => form.error = Some(error),
                }
            }
        }
        self.dialogs.encrypt = Some(form);
    }

    /// Switch files only after a successful, non-overwriting save. If the name
    /// was claimed while choosing a password, keep both the draft and that file.
    fn save_encrypted_as(&mut self, path: &Path, password: String) -> Result<(), String> {
        let mut password = Zeroizing::new(password);
        if let Some(error) = password_problem(&password, &password) {
            return Err(error.into());
        }
        if self.sharing.document.is_some() || self.has_draft() || self.opening.is_some() {
            return Err("Finish the current action before saving a new encrypted budget.".into());
        }
        let db = self.db.as_ref().ok_or("Open a budget first.")?;
        let path = resolve_path(path);
        if self.file.as_deref().is_some_and(|current| same_file(current, &path))
            || path
                .try_exists()
                .map_err(|e| format!("Unable to inspect that location. {e}"))?
        {
            return Err("Choose a new filename. This action keeps all existing files intact.".into());
        }
        let bytes = document::save_checked(db, &path, Some(&password), None)?;
        self.password.zeroize();
        self.password = Some(std::mem::take(&mut *password));
        self.did_save(&path, bytes);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypting_as_a_new_file_preserves_the_original_and_protects_follow_up_saves() {
        let (mut app, dir) = crate::lifecycle_tests::fixture();
        let original = dir.join("plain.bgt");
        assert!(app.save_to(&original, None));
        let before = std::fs::read(&original).unwrap();
        app.db.as_mut().unwrap().notes = "Fixture draft".into();
        app.changed();
        let destination = dir.join("protected.bgt");
        let password = "picture garden orange";
        assert!(app.save_encrypted_as(&original, password.into()).is_err());
        assert!(app.save_encrypted_as(&destination, "short".into()).is_err());
        assert!(app.dirty && app.password.is_none() && !destination.exists());
        assert_eq!(app.file.as_ref(), Some(&original));
        app.save_encrypted_as(&destination, password.into()).unwrap();
        assert!(!app.dirty);
        assert_eq!(app.file.as_ref(), Some(&destination));
        assert!(bgt::load_file(&destination, app.today, None).is_err());
        assert_eq!(
            bgt::load_file(&destination, app.today, Some(password)).unwrap().notes,
            "Fixture draft"
        );
        app.db.as_mut().unwrap().notes = "Follow-up edit".into();
        app.changed();
        assert!(app.save());
        assert!(bgt::load_file(&destination, app.today, None).is_err());
        assert_eq!(
            bgt::load_file(&destination, app.today, Some(password)).unwrap().notes,
            "Follow-up edit"
        );
        assert_eq!(std::fs::read(&original).unwrap(), before);
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_passwords_are_checked_without_normalizing_what_the_user_typed() {
        assert!(password_problem("   abcde  ", "   abcde  ").is_some());
        assert!(password_problem("abcdefgh ", "abcdefgh").is_some());
        assert!(password_problem("abcdefgh ", "abcdefgh ").is_none());
    }
}
