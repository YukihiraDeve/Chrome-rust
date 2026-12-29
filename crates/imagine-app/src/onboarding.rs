//! Cycle de vie de l'assistant, raccordé au stockage et aux réglages natifs.

use std::path::PathBuf;

use imagine_core::{AppSettings, ImportReport, InternalPage, Lifecycle};
use imagine_storage::{ImportSelection, Storage, StorageError, StorageResult};
use imagine_ui::{OnboardingImportSource, OnboardingState, OnboardingStep, UiAction};

use super::{now_ms, PlatformChrome, WindowContext};

pub(super) fn save_onboarding_completion(
    storage: &Storage,
    settings: &AppSettings,
) -> StorageResult<AppSettings> {
    let mut settings = settings.clone();
    settings.onboarding_completed = true;
    storage.save_settings(&settings)?;
    Ok(settings)
}

/// Réglages à publier quand l'utilisateur ferme lui-même l'assistant avant la fin.
/// `None` si l'assistant est déjà marqué terminé (réouverture depuis les Réglages).
fn save_onboarding_dismissal(
    storage: &Storage,
    settings: &AppSettings,
) -> StorageResult<Option<AppSettings>> {
    if settings.onboarding_completed {
        return Ok(None);
    }
    save_onboarding_completion(storage, settings).map(Some)
}

/// Étape visée par une action de navigation, ou l'étape courante si elle ne s'y applique pas.
fn onboarding_step_after(step: OnboardingStep, action: &UiAction) -> OnboardingStep {
    match action {
        UiAction::OnboardingNext if step != OnboardingStep::Import => step.next(),
        UiAction::OnboardingSkip if step == OnboardingStep::Import => step.next(),
        UiAction::OnboardingBack => step.back(),
        _ => step,
    }
}

/// Change d'étape et revient en haut de page ; `false` si l'étape est déjà affichée.
fn set_onboarding_step(state: &mut OnboardingState, next: OnboardingStep) -> bool {
    if state.step == next {
        return false;
    }
    state.step = next;
    state.scroll_y = 0.0;
    true
}

impl WindowContext<'_> {
    pub(super) fn open_onboarding(&mut self) -> Result<(), String> {
        if self.win.ui.onboarding.is_some() {
            return Ok(());
        }
        self.shared.ensure_mascot_texture()?;

        self.leave_fullscreen(true);
        self.win.close_popups();
        self.destroy_overlay();
        self.win.hide_floating_layer();
        self.win.sync_window_buttons(false, true);
        self.win.ui.find_open = false;
        self.win.ui.find_query.clear();
        self.win.ui.find_results = None;
        self.win.ui.pending_password = None;
        self.win.ui.clear_sensitive();
        self.win.ui.close_add_password();
        self.win.ui.close_add_shortcut();
        self.clear_internal_editors();
        self.win.matching_passwords = Vec::new();
        self.win.history_cache = Vec::new();
        self.win.passwords_cache = Vec::new();
        self.win.ui.customize_open = false;
        self.win.ui.clear_focus();
        self.win.ui.toast = None;
        self.win.toast_until = None;
        self.shared.tabs.hide_webviews(&self.win.browser);
        self.shared.tabs.invalidate_focus(self.win.window.id());
        imagine_platform::focus_chrome(&self.win.window);

        let detected = imagine_storage::detect_installed_browsers();
        let platform = PlatformChrome::current();
        let source = detected.iter().find_map(|browser| {
            OnboardingImportSource::ALL.into_iter().find(|candidate| {
                candidate.browser_source(platform).as_ref() == Some(&browser.source)
            })
        });
        self.win.detected_browsers = detected;
        self.win.detected_scanned = true;
        self.win.ui.onboarding = Some(OnboardingState {
            selected_source: source.unwrap_or_default(),
            ..OnboardingState::default()
        });
        self.win.apply_chrome_translucency();
        self.invalidate_onboarding_frame();
        Ok(())
    }

    fn invalidate_onboarding_frame(&mut self) {
        self.win.ui.hovered_action = None;
        self.win.last_frame = None;
        self.win.dirty = true;
        self.win.window.request_redraw();
    }

    pub(super) fn change_onboarding_step(&mut self, action: UiAction) {
        let Some(state) = self.win.ui.onboarding.as_mut() else {
            return;
        };
        let next = onboarding_step_after(state.step, &action);
        if set_onboarding_step(state, next) {
            self.win.ui.focused_action = None;
            self.invalidate_onboarding_frame();
        }
    }

    pub(super) fn change_onboarding_import(&mut self, action: UiAction) {
        let Some(state) = self
            .win
            .ui
            .onboarding
            .as_mut()
            .filter(|s| s.step == OnboardingStep::Import)
        else {
            return;
        };
        match action {
            UiAction::OnboardingSelectImportSource(source) => state.selected_source = source,
            UiAction::OnboardingToggleImportBookmarks => {
                state.import_bookmarks = !state.import_bookmarks
            }
            UiAction::OnboardingToggleImportHistory
                if state.selected_source != OnboardingImportSource::BookmarksHtml =>
            {
                state.import_history = !state.import_history;
            }
            UiAction::OnboardingToggleImportPasswords => {
                state.import_passwords_csv = !state.import_passwords_csv
            }
            _ => return,
        }
        state.import_status = None;
    }

    pub(super) fn dismiss_onboarding(&mut self) {
        let Some(state) = self.win.ui.onboarding.as_ref() else {
            return;
        };
        if state.step == OnboardingStep::Ready {
            self.finish_onboarding();
            return;
        }
        // Une fermeture explicite vaut fin de l'assistant. Un échec d'écriture ne doit pas
        // retenir l'utilisateur : l'assistant sera seulement reproposé au prochain lancement.
        let completed = save_onboarding_dismissal(&self.shared.storage, &self.win.browser.settings)
            .unwrap_or_else(|e| {
                tracing::warn!("sauvegarde de la fermeture de l'assistant : {e}");
                None
            });
        self.win.ui.onboarding = None;
        self.win.ui.clear_focus();
        if let Some(settings) = completed {
            self.win.browser.settings = settings;
            self.publish_settings();
        }
        self.win.ui.toast = None;
        self.win.toast_until = None;
        self.invalidate_onboarding_frame();
        self.win.apply_chrome_translucency();
        if self.win.browser.tabs.is_empty() {
            self.open_url_in_new_tab(InternalPage::NewTab.url(), now_ms());
        } else {
            self.reset_active_tab_ui();
        }
    }

    pub(super) fn finish_onboarding(&mut self) {
        if !self
            .win
            .ui
            .onboarding
            .as_ref()
            .is_some_and(|s| s.step == OnboardingStep::Ready)
        {
            return;
        }
        let settings =
            match save_onboarding_completion(&self.shared.storage, &self.win.browser.settings) {
                Ok(settings) => settings,
                Err(e) => {
                    tracing::warn!("sauvegarde de la fin de l'assistant : {e}");
                    self.show_error_toast(
                        "Impossible d’enregistrer la fin de l’assistant. Réessayez.",
                    );
                    return;
                }
            };

        self.win.browser.settings = settings;
        self.win.ui.onboarding = None;
        self.win.ui.clear_focus();
        self.invalidate_onboarding_frame();
        self.publish_settings();
        self.win.ui.toast = None;
        self.win.toast_until = None;
        let now = now_ms();
        let existing = self
            .win
            .browser
            .active_tab_meta()
            .filter(|tab| tab.url == InternalPage::NewTab.url());
        if existing.is_none() {
            self.open_url_in_new_tab(InternalPage::NewTab.url(), now);
        } else if let Some(tab) = existing.filter(|tab| tab.lifecycle == Lifecycle::Hibernated) {
            self.win.browser.mark_tab_live(tab.id);
        }
        self.reset_active_tab_ui();
    }

    pub(super) fn request_default_browser(&mut self) {
        let result = imagine_platform::request_default_browser();
        let failed = result.is_err();
        let message = result.unwrap_or_else(|e| e);
        if let Some(state) = self.win.ui.onboarding.as_mut() {
            state.default_browser_status = Some(message);
        } else if failed {
            self.show_error_toast(message);
        } else {
            self.show_toast(message);
        }
    }

    pub(super) fn toggle_launch_at_login(&mut self) {
        let previous = self.win.browser.settings.launch_at_login;
        if let Err(e) = imagine_platform::set_launch_at_login(!previous) {
            self.show_error_toast(e);
            return;
        }

        let mut settings = self.win.browser.settings.clone();
        settings.launch_at_login = !previous;
        if let Err(e) = self.shared.storage.save_settings(&settings) {
            tracing::warn!("sauvegarde du lancement à l'ouverture de session : {e}");
            match imagine_platform::set_launch_at_login(previous) {
                Ok(()) => self.show_error_toast("Impossible d’enregistrer le réglage de démarrage"),
                Err(e) => {
                    self.win.browser.settings = settings;
                    self.publish_settings();
                    self.show_warning_toast(format!(
                        "Le réglage système a changé, mais sa sauvegarde a échoué. {e}"
                    ));
                }
            }
            return;
        }
        self.win.browser.settings = settings;
        self.publish_settings();
    }

    pub(super) fn import_bookmarks_html(&mut self) {
        let Some(html) = self.read_picked_file("Importer un fichier de favoris", &["html", "htm"])
        else {
            return;
        };
        match self.shared.storage.import_bookmarks_html(&html) {
            Ok(report) => {
                self.shared.reload_bookmarks();
                self.finish_import(report);
            }
            Err(e) => {
                tracing::warn!("import de favoris HTML : {e}");
                self.show_error_toast("Impossible d’importer ce fichier de favoris");
            }
        }
    }

    pub(super) fn run_onboarding_import(&mut self, now: u64) {
        let Some(state) = self
            .win
            .ui
            .onboarding
            .as_ref()
            .filter(|s| s.step == OnboardingStep::Import)
        else {
            return;
        };
        let source = state
            .selected_source
            .browser_source(PlatformChrome::current());
        let selection = ImportSelection {
            bookmarks: state.import_bookmarks,
            history: source.is_some() && state.import_history,
        };
        let passwords = state.import_passwords_csv;
        if !(selection.bookmarks || selection.history || passwords) {
            self.onboarding_import_status(
                "Sélectionnez des éléments à importer ou cliquez sur Passer.",
            );
            return;
        }

        // Les deux fichiers sont choisis avant toute écriture. Annuler un dialogue conserve l'étape.
        let html = if source.is_none() && selection.bookmarks {
            let Some(html) =
                self.pick_onboarding_file("Importer un fichier de favoris", &["html", "htm"])
            else {
                return;
            };
            Some(html)
        } else {
            None
        };
        let csv = if passwords {
            let Some(csv) = self.pick_onboarding_file("Importer des mots de passe (CSV)", &["csv"])
            else {
                return;
            };
            Some(csv)
        } else {
            None
        };

        let mut report = ImportReport {
            source_label: source.as_ref().map_or_else(
                || {
                    if html.is_some() {
                        "Fichier de favoris".into()
                    } else {
                        "CSV".into()
                    }
                },
                |browser| browser.label().into(),
            ),
            history_imported: 0,
            bookmarks_imported: 0,
            passwords_imported: 0,
            cookies_imported: 0,
            warnings: Vec::new(),
        };
        if let Some(html) = html {
            let result = std::fs::read_to_string(html)
                .map_err(StorageError::from)
                .and_then(|contents| self.shared.storage.import_bookmarks_html(&contents));
            match result {
                Ok(result) => report = result,
                Err(e) => {
                    tracing::warn!("import de favoris HTML : {e}");
                    report
                        .warnings
                        .push("Impossible d’importer ce fichier de favoris HTML.".into());
                }
            }
        } else if let Some(source) = source.filter(|_| selection.bookmarks || selection.history) {
            if let Some(browser) = self
                .win
                .detected_browsers
                .iter()
                .find(|browser| browser.source == source)
            {
                match self
                    .shared
                    .storage
                    .import_browser_profile_with_selection(browser, selection)
                {
                    Ok(result) => report = result,
                    Err(e) => {
                        tracing::warn!("import de profil : {e}");
                        report
                            .warnings
                            .push("Impossible d’importer ce profil.".into());
                    }
                }
            } else {
                report.warnings.push(format!(
                    "{} n’est pas détecté sur cet ordinateur.",
                    source.label()
                ));
            }
        } else {
            report.source_label = "CSV".into();
        }
        if let Some(csv) = csv {
            let result = std::fs::read_to_string(csv)
                .map_err(StorageError::from)
                .and_then(|contents| {
                    imagine_storage::import_passwords_csv(&self.shared.storage, &contents, now)
                });
            match result {
                Ok(count) => report.passwords_imported = count,
                Err(e) => {
                    tracing::warn!("import CSV : {e}");
                    report
                        .warnings
                        .push("Impossible d’importer ce fichier CSV.".into());
                }
            }
        }

        self.shared.reload_bookmarks();
        let counts = [
            (report.bookmarks_imported, "favori", "favoris"),
            (report.history_imported, "entrée", "entrées"),
            (report.passwords_imported, "mot de passe", "mots de passe"),
        ]
        .into_iter()
        .filter(|(count, _, _)| *count > 0)
        .map(|(count, singular, plural)| {
            format!("{count} {}", if count == 1 { singular } else { plural })
        })
        .collect::<Vec<_>>()
        .join(", ");
        let state = self.win.ui.onboarding.as_mut().expect("étape Import");
        if !counts.is_empty() {
            state.import_summary = Some(format!("{} · {counts}", report.source_label));
        }
        let needs_feedback = !report.warnings.is_empty() || counts.is_empty();
        state.import_status = if !report.warnings.is_empty() {
            Some(report.warnings.join(" · "))
        } else if counts.is_empty() {
            Some(
                "Aucun nouvel élément importé. Vous pouvez choisir une autre source ou passer."
                    .into(),
            )
        } else {
            state.import_summary.clone()
        };
        self.shared.last_import_report = Some(report);
        if !needs_feedback {
            let next = state.step.next();
            set_onboarding_step(state, next);
            self.invalidate_onboarding_frame();
        }
    }

    fn pick_onboarding_file(&mut self, title: &str, extensions: &[&str]) -> Option<PathBuf> {
        let path = imagine_platform::pick_file_dialog(title, extensions);
        if path.is_none() {
            self.onboarding_import_status("Import annulé.");
        }
        path
    }

    fn onboarding_import_status(&mut self, message: impl Into<String>) {
        if let Some(state) = &mut self.win.ui.onboarding {
            state.import_status = Some(message.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_step_returns_to_the_top_of_the_page() {
        let mut state = OnboardingState {
            scroll_y: 120.0,
            ..OnboardingState::default()
        };
        let first = state.step;
        let next = onboarding_step_after(first, &UiAction::OnboardingNext);
        assert_ne!(next, first);
        assert!(set_onboarding_step(&mut state, next));
        assert_eq!((state.step, state.scroll_y), (next, 0.0));

        state.scroll_y = 80.0;
        let back = onboarding_step_after(state.step, &UiAction::OnboardingBack);
        assert!(set_onboarding_step(&mut state, back));
        assert_eq!((state.step, state.scroll_y), (first, 0.0));
    }

    #[test]
    fn staying_on_the_same_step_keeps_the_scroll_position() {
        let mut state = OnboardingState {
            step: OnboardingStep::Import,
            scroll_y: 40.0,
            ..OnboardingState::default()
        };
        // « Suivant » ne quitte pas l'étape Import : seuls « Passer » et l'import le font.
        let next = onboarding_step_after(state.step, &UiAction::OnboardingNext);
        assert!(!set_onboarding_step(&mut state, next));
        assert_eq!(state.scroll_y, 40.0);
    }

    #[test]
    fn dismissing_the_first_run_assistant_does_not_show_it_again() {
        let dir =
            std::env::temp_dir().join(format!("imagine-onboarding-dismiss-{}", std::process::id()));
        let args = crate::Args::default();
        let storage = Storage::open_at(&dir).unwrap();
        let settings = AppSettings {
            onboarding_completed: false,
            launch_at_login: true,
            ..AppSettings::default()
        };
        assert!(args.opens_onboarding(storage.has_saved_settings(), false));

        let saved = save_onboarding_dismissal(&storage, &settings)
            .unwrap()
            .expect("première fermeture enregistrée");
        assert!(saved.onboarding_completed);
        // Déjà terminé : rien à réécrire ni à republier.
        assert_eq!(save_onboarding_dismissal(&storage, &saved).unwrap(), None);
        drop(storage);

        let storage = Storage::open_at(&dir).unwrap();
        let reloaded = storage.load_settings();
        assert!(
            reloaded.launch_at_login,
            "les autres réglages sont conservés"
        );
        assert!(!args.opens_onboarding(storage.has_saved_settings(), reloaded.onboarding_completed));
        drop(storage);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
