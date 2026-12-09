//! Cycle de vie de l'assistant, raccordé au stockage et aux réglages natifs.

use std::path::PathBuf;

use imagine_core::{AppSettings, ImportReport, InternalPage, Lifecycle};
use imagine_gpu::ImageId;
use imagine_storage::{ImportSelection, Storage, StorageError, StorageResult};
use imagine_ui::{OnboardingImportSource, OnboardingState, OnboardingStep, UiAction};

use super::{now_ms, PlatformChrome, WindowContext};

const MASCOT_PNG: &[u8] = include_bytes!("../../../assets/mascot-256.png");

pub(super) fn save_onboarding_completion(
    storage: &Storage,
    settings: &AppSettings,
) -> StorageResult<AppSettings> {
    let mut settings = settings.clone();
    settings.onboarding_completed = true;
    storage.save_settings(&settings)?;
    Ok(settings)
}

impl WindowContext<'_> {
    pub(super) fn open_onboarding(&mut self) -> Result<(), String> {
        if self.win.ui.onboarding.is_some() {
            return Ok(());
        }
        if !self.shared.gpu.has_image(ImageId::Mascot) {
            self.shared
                .gpu
                .upload_image_png(ImageId::Mascot, MASCOT_PNG)
                .map_err(|e| e.to_string())?;
        }

        self.leave_fullscreen(true);
        self.win.close_popups();
        self.destroy_overlay();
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
        self.win.ui.toast = None;
        self.win.toast_until = None;
        self.shared.tabs.hide_webviews(&self.win.browser);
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
        self.shared.onboarding_windows += 1;
        self.win.apply_chrome_translucency();
        self.invalidate_onboarding_frame();
        Ok(())
    }

    pub(super) fn close_onboarding(&mut self) {
        if self.win.ui.onboarding.take().is_none() {
            return;
        }
        self.shared.onboarding_windows -= 1;
        if self.shared.onboarding_windows == 0 {
            self.shared.gpu.unload_image(ImageId::Mascot);
        }
        self.trim_gpu();
        self.invalidate_onboarding_frame();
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
        let next = match action {
            UiAction::OnboardingNext if state.step != OnboardingStep::Import => state.step.next(),
            UiAction::OnboardingSkip if state.step == OnboardingStep::Import => state.step.next(),
            UiAction::OnboardingBack => state.step.back(),
            _ => state.step,
        };
        if state.step != next {
            state.step = next;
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
                    self.show_toast("Impossible d’enregistrer la fin de l’assistant. Réessayez.");
                    return;
                }
            };

        self.win.browser.settings = settings;
        self.close_onboarding();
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
        let message = imagine_platform::request_default_browser().unwrap_or_else(|e| e);
        if let Some(state) = self.win.ui.onboarding.as_mut() {
            state.default_browser_status = Some(message);
        } else {
            self.show_toast(message);
        }
    }

    pub(super) fn toggle_launch_at_login(&mut self) {
        let previous = self.win.browser.settings.launch_at_login;
        if let Err(e) = imagine_platform::set_launch_at_login(!previous) {
            self.show_toast(e);
            return;
        }

        let mut settings = self.win.browser.settings.clone();
        settings.launch_at_login = !previous;
        if let Err(e) = self.shared.storage.save_settings(&settings) {
            tracing::warn!("sauvegarde du lancement à l'ouverture de session : {e}");
            match imagine_platform::set_launch_at_login(previous) {
                Ok(()) => self.show_toast("Impossible d’enregistrer le réglage de démarrage."),
                Err(e) => {
                    self.win.browser.settings = settings;
                    self.publish_settings();
                    self.show_toast(format!(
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
                self.show_toast("Impossible d’importer ce fichier de favoris HTML.");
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
            state.step = state.step.next();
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
