//! Séparation du paquet en attente (par fenêtre) et du profil partagé.
use super::{ExtensionAction, UNKNOWN_MESSAGE};
use imagine_core::webextensions::{validate_webextensions, WebExtension};
use imagine_storage::webextensions::{inspect_webextension, PendingWebExtension};
use imagine_storage::Storage;
use imagine_ui::UiState;
use std::path::{Path, PathBuf};

/// Nom comparable : espaces normalisés, sans distinction de casse.
fn normalized_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Refus d'un nouvel import déjà présent (même paquet) ou homonyme d'une extension installée.
/// Les doublons déjà présents dans un profil existant ne sont jamais revérifiés ici.
pub(super) fn conflict(items: &[WebExtension], candidate: &WebExtension) -> Option<String> {
    if items.iter().any(|item| item.id == candidate.id) {
        return Some("WebExtension déjà installée.".to_string());
    }
    let key = normalized_name(&candidate.name);
    items
        .iter()
        .find(|item| normalized_name(&item.name) == key)
        .map(|old| {
            format!(
                "Une extension nommée « {} » (version {}) est déjà installée. Retirez d'abord \
                 l'ancienne version, puis importez de nouveau « {} » (version {}).",
                old.name, old.version, candidate.name, candidate.version
            )
        })
}

#[derive(Debug, Default)]
pub(super) struct Registry {
    pub(super) items: Vec<WebExtension>,
    read_error: Option<String>,
    pub(super) runtime_error: Option<String>,
    pub(super) changed: bool,
}

impl Registry {
    pub(super) fn load(storage: &Storage) -> Self {
        match storage.load_webextensions() {
            Ok(items) => Self {
                items,
                ..Self::default()
            },
            Err(e) => Self {
                read_error: Some(e),
                ..Self::default()
            },
        }
    }

    pub(super) fn status(&self) -> Option<String> {
        self.read_error
            .clone()
            .or_else(|| self.runtime_error.clone())
    }

    pub(super) fn writable(&self) -> Result<(), String> {
        match &self.read_error {
            Some(e) => Err(format!("WebExtensions en lecture seule. {e}")),
            None => Ok(()),
        }
    }

    pub(super) fn inspect(&self, path: &Path) -> Result<PendingWebExtension, String> {
        self.writable()?;
        imagine_engine_webview::webextension_support()?;
        let package = inspect_webextension(path)?;
        if let Some(conflict) = conflict(&self.items, &package.info) {
            return Err(conflict);
        }
        let mut next = self.items.clone();
        next.push(package.info.clone());
        validate_webextensions(&next)?;
        Ok(package)
    }

    pub(super) fn commit(
        &mut self,
        action: &ExtensionAction,
        ui: &UiState,
        pending: Option<&PendingWebExtension>,
        storage: &Storage,
    ) -> Result<String, String> {
        self.writable()?;
        let mut next = self.items.clone();
        let mut removed = None;
        let status = match action {
            ExtensionAction::ConfirmInstall => {
                let package = pending
                    .filter(|p| Some(&p.info) == ui.webextension_pending.as_ref())
                    .ok_or("Consentement expiré. Sélectionnez de nouveau le manifeste.")?;
                imagine_engine_webview::webextension_support()?;
                // Le registre partagé a pu changer depuis l'analyse (autre fenêtre).
                if let Some(conflict) = conflict(&self.items, &package.info) {
                    return Err(conflict);
                }
                let mut item = package.info.clone();
                item.enabled = true;
                next.push(item);
                validate_webextensions(&next)?;
                storage.stage_webextension(package)?;
                "WebExtension installée."
            }
            ExtensionAction::Toggle(id) => {
                let item = next
                    .iter_mut()
                    .find(|i| i.id == *id)
                    .ok_or(UNKNOWN_MESSAGE)?;
                item.enabled = !item.enabled;
                if item.enabled {
                    imagine_engine_webview::webextension_support()?;
                    storage.verified_webextension_path(item)?;
                    "WebExtension activée."
                } else {
                    "WebExtension désactivée."
                }
            }
            ExtensionAction::ConfirmRemove => {
                let index = next
                    .iter()
                    .position(|i| Some(&i.id) == ui.extension_pending_remove.as_ref())
                    .ok_or(UNKNOWN_MESSAGE)?;
                removed = Some(next.remove(index));
                "WebExtension retirée du profil."
            }
            _ => return Err(UNKNOWN_MESSAGE.into()),
        };
        storage.save_webextensions(&next)?;
        self.items = next;
        self.changed = true;
        self.runtime_error = None;
        let mut message = format!("{status} Rechargez les pages déjà ouvertes.");
        if let Some(item) = removed {
            message.push_str(&self.cleanup_package(storage, &item));
        }
        Ok(message)
    }

    /// Après une sauvegarde réussie : supprime la copie gérée du seul paquet retiré. Un échec
    /// ne rétablit jamais l'extension : il est signalé dans le message renvoyé.
    fn cleanup_package(&self, storage: &Storage, item: &WebExtension) -> String {
        if self.items.iter().any(|other| other.id == item.id) {
            return String::new();
        }
        match storage.remove_webextension_package_reporting(item) {
            Ok((_, None)) => String::new(),
            Ok((_, Some(warning))) => format!(" Avertissement : {warning}"),
            Err(error) => {
                tracing::warn!("nettoyage du paquet WebExtension retiré : {error}");
                format!(
                    " Avertissement : la copie de « {} » dans le profil n'a pas été supprimée \
                     ({error}). L'extension reste retirée ; vos fichiers d'origine sont intacts.",
                    item.name
                )
            }
        }
    }

    pub(super) fn verified(&mut self, storage: &Storage) -> Vec<(WebExtension, PathBuf)> {
        self.changed = false;
        self.runtime_error = None;
        let mut packages = Vec::new();
        for item in self.items.iter().filter(|item| item.enabled) {
            match storage.verified_webextension_path(item) {
                Ok(path) => packages.push((item.clone(), path)),
                Err(error) => {
                    self.runtime_error = Some(format!("« {} » bloquée. {error}", item.name));
                }
            }
        }
        packages
    }
}
