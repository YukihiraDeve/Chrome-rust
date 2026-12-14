//! Gestionnaire applicatif des extensions déclaratives (profil normal uniquement).
//!
//! Règles tenues ici, sans fenêtre ni GPU pour rester testables :
//! - la liste du profil est chargée une seule fois ; un stockage illisible est signalé et
//!   n'est jamais réécrit (toute modification est alors refusée) ;
//! - une modification est calculée, validée (`validate_installation`) puis écrite
//!   (`save_extensions`) **avant** d'être publiée aux fenêtres et aux vues web ;
//! - l'installation n'enregistre que le manifeste validé montré à l'utilisateur, après son
//!   consentement explicite ;
//! - une fenêtre privée ne voit, n'applique et ne modifie aucune extension.

mod web;
use imagine_core::webextensions::is_valid_webextension_id;
use imagine_storage::webextensions::PendingWebExtension;
use std::path::PathBuf;

use imagine_core::catalog::{catalog_status, CatalogItem, CatalogItemStatus};
use imagine_core::extensions::{
    is_newer_version, search_url, validate_installation, ExtensionManifest, InstalledExtension,
};
use imagine_core::ThemeMode;
use imagine_storage::catalog::{builtin_catalog, verify_catalog_item};
use imagine_storage::{read_extension_manifest, Storage};
use imagine_ui::{ExtensionsView, PendingCatalogConsent, UiState};

/// Titre du sélecteur de fichier d'extension.
pub const PICKER_TITLE: &str = "Ajouter un fichier .imagine-ext ou un manifest.json";
/// Extensions de fichier proposées par le sélecteur.
pub const PICKER_EXTENSIONS: &[&str] = &["imagine-ext", "json"];
pub const PRIVATE_MESSAGE: &str =
    "Les extensions ne sont pas disponibles en navigation privée : rien n'a été modifié.";
const UNKNOWN_MESSAGE: &str = "Cette extension n'est plus installée.";

/// Modification de la liste installée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionChange {
    /// Import local (fichier choisi par l'utilisateur) : aucune provenance du catalogue.
    Install(ExtensionManifest),
    /// Installation d'un paquet du catalogue vérifié (`sha256` = empreinte du paquet vérifié).
    InstallCatalog {
        manifest: ExtensionManifest,
        sha256: String,
    },
    /// Mise à jour d'une installation de provenance catalogue uniquement.
    Update {
        manifest: ExtensionManifest,
        sha256: String,
    },
    Toggle(String),
    Remove(String),
}

/// Actions de l'interface `imagine://extensions` (une par `UiAction` d'extension).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionAction {
    Add,
    ConfirmInstall,
    CancelInstall,
    Toggle(String),
    RequestRemove(String),
    ConfirmRemove,
    CancelRemove,
    Page(usize),
    ConsentPage(usize),
    SwitchView(ExtensionsView),
    SelectCatalogInstall(String),
}

#[cfg(test)]
type CatalogVerifierFn = Box<dyn Fn(&str, &str) -> Result<CatalogItem, String> + Send + Sync>;

#[cfg(test)]
#[derive(Default)]
struct CatalogVerifier(Option<CatalogVerifierFn>);

#[cfg(test)]
impl std::fmt::Debug for CatalogVerifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "CatalogVerifier(custom)"
        } else {
            "CatalogVerifier(builtin)"
        })
    }
}

/// Liste des extensions du profil normal, partagée par toutes les fenêtres.
#[derive(Debug, Default)]
pub struct ExtensionRegistry {
    items: Vec<InstalledExtension>,
    load_error: Option<String>,
    web: web::Registry,
    catalog: Vec<CatalogItem>,
    catalog_error: Option<String>,
    #[cfg(test)]
    catalog_verifier: CatalogVerifier,
}

impl ExtensionRegistry {
    /// Chargement unique au démarrage. Une erreur laisse la liste vide et bloque toute
    /// écriture pour ne pas écraser le fichier existant.
    pub fn load(storage: &Storage) -> Self {
        let web = web::Registry::load(storage);
        let (catalog, catalog_error) = match builtin_catalog() {
            Ok(items) => (items, None),
            Err(error) => {
                tracing::error!("chargement du catalogue intégré : {error}");
                (Vec::new(), Some(error))
            }
        };
        match storage.load_extensions() {
            Ok(items) => Self {
                items,
                load_error: None,
                web,
                catalog,
                catalog_error,
                #[cfg(test)]
                catalog_verifier: CatalogVerifier::default(),
            },
            Err(error) => {
                tracing::error!("chargement des extensions : {error}");
                Self {
                    items: Vec::new(),
                    load_error: Some(error),
                    web,
                    catalog,
                    catalog_error,
                    #[cfg(test)]
                    catalog_verifier: CatalogVerifier::default(),
                }
            }
        }
    }

    pub fn publish_web(&mut self, storage: &Storage, tabs: &mut crate::tabs::TabManager) {
        let packages = self.web.verified(storage);
        if let Err(e) = tabs.webview_hub().set_webextensions(&packages) {
            self.web.runtime_error = Some(e);
        }
    }

    pub fn web_changed(&self) -> bool {
        self.web.changed
    }

    pub fn record_runtime_error(&mut self, error: String) {
        self.web.runtime_error = Some(error);
    }

    pub fn web_status(&self) -> Option<String> {
        self.web.status()
    }

    pub fn items(&self) -> &[InstalledExtension] {
        &self.items
    }

    pub fn catalog(&self) -> &[CatalogItem] {
        &self.catalog
    }

    /// Message visible si le catalogue intégré n'a pas pu être chargé.
    pub fn catalog_status(&self) -> Option<String> {
        self.catalog_error
            .as_ref()
            .map(|error| format!("Impossible de charger le catalogue intégré ({error})."))
    }

    fn verify_catalog(&self, id: &str, expected_sha256: &str) -> Result<CatalogItem, String> {
        #[cfg(test)]
        if let Some(verifier) = &self.catalog_verifier.0 {
            return verifier(id, expected_sha256);
        }
        verify_catalog_item(id, expected_sha256)
    }

    #[cfg(test)]
    fn set_test_catalog(
        &mut self,
        items: Vec<CatalogItem>,
        verifier: impl Fn(&str, &str) -> Result<CatalogItem, String> + Send + Sync + 'static,
    ) {
        self.catalog = items;
        self.catalog_error = None;
        self.catalog_verifier = CatalogVerifier(Some(Box::new(verifier)));
    }

    /// Message visible tant que le stockage n'a pas pu être chargé.
    pub fn load_status(&self) -> Option<String> {
        self.load_error.as_ref().map(|error| {
            format!(
                "Impossible de charger les extensions ({error}). Le fichier existant n'a pas été \
                 modifié ; corrigez-le ou retirez-le puis relancez Imagine pour gérer vos extensions."
            )
        })
    }

    /// Calcule, valide et enregistre la modification ; la liste en mémoire n'est remplacée
    /// qu'après une écriture réussie. Renvoie le message de statut à afficher.
    pub fn commit(
        &mut self,
        storage: &Storage,
        change: &ExtensionChange,
    ) -> Result<String, String> {
        if let Some(status) = self.load_status() {
            return Err(status);
        }
        let (items, status) = plan(&self.items, change)?;
        storage.save_extensions(&items).map_err(|error| {
            format!("Enregistrement des extensions impossible : {error}. Rien n'a été modifié.")
        })?;
        self.items = items;
        Ok(status)
    }
}

/// Message d'un homonyme local face à une entrée du catalogue : rien n'est écrasé.
fn local_conflict_message(local: &ExtensionManifest) -> String {
    format!(
        "Conflit local : « {} » (identifiant {}, version {}) est un import local, pas une \
         installation vérifiée du catalogue. Aucune installation ni mise à jour n'est faite ; \
         supprimez l'import local pour installer la version du catalogue.",
        local.name, local.id, local.version
    )
}

/// Nouvelle liste (validée) après `change`, sans rien écrire.
pub fn plan(
    items: &[InstalledExtension],
    change: &ExtensionChange,
) -> Result<(Vec<InstalledExtension>, String), String> {
    let mut next = items.to_vec();
    let status = match change {
        ExtensionChange::Install(manifest) | ExtensionChange::InstallCatalog { manifest, .. } => {
            if next.iter().any(|item| item.manifest.id == manifest.id) {
                return Err(format!(
                    "« {} » est déjà installée (identifiant {}). Supprimez-la d'abord pour la remplacer.",
                    manifest.name, manifest.id
                ));
            }
            let provenance = match change {
                ExtensionChange::InstallCatalog { sha256, .. } => Some(sha256.clone()),
                _ => None,
            };
            next.push(InstalledExtension {
                manifest: manifest.clone(),
                enabled: true,
                catalog_sha256: provenance,
            });
            format!("« {} » a été installée et activée.", manifest.name)
        }
        ExtensionChange::Update { manifest, sha256 } => {
            let existing = next
                .iter_mut()
                .find(|item| item.manifest.id == manifest.id)
                .ok_or_else(|| UNKNOWN_MESSAGE.to_string())?;
            if !existing.is_from_catalog() {
                return Err(local_conflict_message(&existing.manifest));
            }
            if !is_newer_version(&manifest.version, &existing.manifest.version) {
                return Err(format!(
                    "« {} » est déjà en version {} (mise à jour vers {} refusée).",
                    existing.manifest.name, existing.manifest.version, manifest.version
                ));
            }
            existing.manifest = manifest.clone();
            existing.catalog_sha256 = Some(sha256.clone());
            format!(
                "« {} » a été mise à jour vers la version {}.",
                manifest.name, manifest.version
            )
        }
        ExtensionChange::Toggle(id) => {
            let item = next
                .iter_mut()
                .find(|item| &item.manifest.id == id)
                .ok_or_else(|| UNKNOWN_MESSAGE.to_string())?;
            item.enabled = !item.enabled;
            let state = if item.enabled {
                "activée"
            } else {
                "désactivée"
            };
            format!("« {} » est {state}.", item.manifest.name)
        }
        ExtensionChange::Remove(id) => {
            let index = next
                .iter()
                .position(|item| &item.manifest.id == id)
                .ok_or_else(|| UNKNOWN_MESSAGE.to_string())?;
            let removed = next.remove(index);
            format!("« {} » a été supprimée.", removed.manifest.name)
        }
    };
    validate_installation(&next).map_err(|error| format!("Modification refusée : {error}."))?;
    Ok((next, status))
}

/// Applique une action d'extension à l'état d'une fenêtre. Renvoie `true` si la liste du
/// profil a été modifiée (et déjà enregistrée) : l'appelant doit alors la publier.
pub fn handle(
    ui: &mut UiState,
    private: bool,
    registry: &mut ExtensionRegistry,
    storage: &Storage,
    pending: &mut Option<PendingWebExtension>,
    pick: impl FnOnce() -> Option<PathBuf>,
    action: ExtensionAction,
) -> bool {
    if private {
        *pending = None;
        sync_window(ui, true, registry);
        if !matches!(
            action,
            ExtensionAction::Page(_) | ExtensionAction::ConsentPage(_)
        ) {
            ui.extension_status = Some(PRIVATE_MESSAGE.to_string());
        }
        return false;
    }
    let web_change = match &action {
        ExtensionAction::ConfirmInstall => ui.webextension_pending.is_some(),
        ExtensionAction::Toggle(id) => is_valid_webextension_id(id),
        ExtensionAction::ConfirmRemove => ui
            .extension_pending_remove
            .as_deref()
            .is_some_and(is_valid_webextension_id),
        _ => false,
    };
    if web_change {
        let result = registry.web.commit(&action, ui, pending.as_ref(), storage);
        let changed = result.is_ok();
        ui.extension_status = Some(result.unwrap_or_else(|e| e));
        if !matches!(action, ExtensionAction::Toggle(_)) {
            ui.extensions_page = 0;
            ui.extension_consent_page = 0;
            ui.webextension_pending = None;
            ui.extension_pending_catalog = None;
            ui.extension_pending_remove = None;
            *pending = None;
        }
        sync_window(ui, false, registry);
        return changed;
    }
    if matches!(
        action,
        ExtensionAction::Add
            | ExtensionAction::CancelInstall
            | ExtensionAction::RequestRemove(_)
            | ExtensionAction::SwitchView(_)
            | ExtensionAction::SelectCatalogInstall(_)
    ) {
        *pending = None;
        ui.webextension_pending = None;
        ui.extension_pending_catalog = None;
    }
    match action {
        ExtensionAction::Add => {
            ui.extension_pending = None;
            ui.extension_pending_remove = None;
            ui.extension_consent_page = 0;
            // Les deux registres sont indépendants : une erreur de lecture de l'un
            // n'empêche ni le choix ni l'import de l'autre.
            if let (Some(local), Err(web)) = (registry.load_status(), registry.web.writable()) {
                ui.extension_status = Some(format!("{local} {web}"));
                return false;
            }
            // Sélecteur annulé : rien ne change.
            let Some(path) = pick() else { return false };
            if path.file_name().is_some_and(|name| name == "manifest.json") {
                match registry.web.inspect(&path) {
                    Ok(package) => {
                        ui.webextension_pending = Some(package.info.clone());
                        *pending = Some(package);
                        ui.extension_status = None;
                    }
                    Err(e) => ui.extension_status = Some(format!("Installation impossible. {e}")),
                }
                return false;
            }
            if path.extension().is_none_or(|ext| ext != "imagine-ext") {
                ui.extension_status =
                    Some("Choisissez manifest.json ou un fichier .imagine-ext.".into());
                return false;
            }
            if let Some(status) = registry.load_status() {
                ui.extension_status = Some(status);
                return false;
            }
            let checked = read_extension_manifest(&path).and_then(|manifest| {
                plan(
                    registry.items(),
                    &ExtensionChange::Install(manifest.clone()),
                )
                .map(|_| manifest)
            });
            match checked {
                Ok(manifest) => {
                    ui.extension_pending = Some(manifest);
                    ui.extension_status = None;
                }
                Err(error) => {
                    ui.extension_status = Some(format!("Installation impossible : {error}"))
                }
            }
            false
        }
        ExtensionAction::ConfirmInstall => {
            // Exactement le manifeste validé et montré dans la fenêtre de consentement.
            let Some(manifest) = ui.extension_pending.clone() else {
                ui.extension_pending_catalog = None;
                return false;
            };
            if let Some(meta) = ui.extension_pending_catalog.clone() {
                let verified = match registry.verify_catalog(&manifest.id, &meta.sha256) {
                    Ok(verified)
                        if verified.manifest == manifest && verified.sha256 == meta.sha256 =>
                    {
                        verified
                    }
                    Ok(_) => {
                        ui.extension_pending = None;
                        ui.extension_pending_catalog = None;
                        ui.extension_consent_page = 0;
                        ui.extension_status = Some(
                            "Vérification d'intégrité échouée : le paquet vérifié ne correspond \
                             plus au manifeste approuvé. Rien n'a été modifié."
                                .to_string(),
                        );
                        return false;
                    }
                    Err(error) => {
                        ui.extension_pending = None;
                        ui.extension_pending_catalog = None;
                        ui.extension_consent_page = 0;
                        ui.extension_status = Some(format!(
                            "Vérification d'intégrité échouée : {error}. Rien n'a été modifié."
                        ));
                        return false;
                    }
                };
                let change = if meta.updating_from.is_some() {
                    ExtensionChange::Update {
                        manifest: verified.manifest,
                        sha256: verified.sha256,
                    }
                } else {
                    ExtensionChange::InstallCatalog {
                        manifest: verified.manifest,
                        sha256: verified.sha256,
                    }
                };
                match registry.commit(storage, &change) {
                    Ok(status) => {
                        ui.extension_pending = None;
                        ui.extension_pending_catalog = None;
                        ui.extension_consent_page = 0;
                        ui.extensions_page = 0;
                        ui.extension_status = Some(status);
                        sync_window(ui, false, registry);
                        true
                    }
                    Err(error) => {
                        ui.extension_status = Some(error);
                        false
                    }
                }
            } else {
                ui.extension_pending_catalog = None;
                match registry.commit(storage, &ExtensionChange::Install(manifest)) {
                    Ok(status) => {
                        ui.extension_pending = None;
                        ui.extension_consent_page = 0;
                        ui.extensions_page = 0;
                        ui.extension_status = Some(status);
                        sync_window(ui, false, registry);
                        true
                    }
                    Err(error) => {
                        ui.extension_status = Some(error);
                        false
                    }
                }
            }
        }
        ExtensionAction::CancelInstall => {
            ui.extension_pending = None;
            ui.extension_consent_page = 0;
            ui.extension_status = registry
                .load_status()
                .or_else(|| registry.web_status())
                .or_else(|| registry.catalog_status());
            false
        }
        ExtensionAction::Toggle(id) => {
            ui.extension_pending_remove = None;
            match registry.commit(storage, &ExtensionChange::Toggle(id)) {
                Ok(status) => {
                    ui.extension_status = Some(status);
                    sync_window(ui, false, registry);
                    true
                }
                Err(error) => {
                    ui.extension_status = Some(error);
                    false
                }
            }
        }
        ExtensionAction::RequestRemove(id) => {
            ui.extension_pending = None;
            ui.extension_consent_page = 0;
            if registry.items().iter().any(|item| item.manifest.id == id)
                || registry.web.items.iter().any(|item| item.id == id)
            {
                ui.extension_pending_remove = Some(id);
            } else {
                ui.extension_pending_remove = None;
                ui.extension_status = Some(UNKNOWN_MESSAGE.to_string());
            }
            false
        }
        ExtensionAction::ConfirmRemove => {
            let Some(id) = ui.extension_pending_remove.take() else {
                return false;
            };
            match registry.commit(storage, &ExtensionChange::Remove(id)) {
                Ok(status) => {
                    ui.extensions_page = 0;
                    ui.extension_status = Some(status);
                    sync_window(ui, false, registry);
                    true
                }
                Err(error) => {
                    ui.extension_status = Some(error);
                    false
                }
            }
        }
        ExtensionAction::CancelRemove => {
            ui.extension_pending_remove = None;
            false
        }
        ExtensionAction::Page(page) => {
            ui.extensions_page = page;
            false
        }
        ExtensionAction::ConsentPage(page) => {
            ui.extension_consent_page = page;
            false
        }
        ExtensionAction::SwitchView(view) => {
            ui.extension_pending = None;
            ui.extension_pending_remove = None;
            ui.extensions_page = 0;
            ui.extension_consent_page = 0;
            ui.extensions_view = view;
            false
        }
        ExtensionAction::SelectCatalogInstall(id) => {
            ui.extension_pending = None;
            ui.extension_pending_remove = None;
            ui.extension_consent_page = 0;
            if let Some(status) = registry.load_status() {
                ui.extension_status = Some(status);
                return false;
            }
            let Some(item) = registry
                .catalog()
                .iter()
                .find(|item| item.manifest.id == id)
                .cloned()
            else {
                ui.extension_status = Some(registry.catalog_status().unwrap_or_else(|| {
                    "Cette extension n'est pas présente dans le catalogue intégré.".to_string()
                }));
                return false;
            };
            let verified = match registry.verify_catalog(&item.manifest.id, &item.sha256) {
                Ok(verified)
                    if verified.manifest == item.manifest && verified.sha256 == item.sha256 =>
                {
                    verified
                }
                Ok(_) => {
                    ui.extension_status = Some(
                        "Installation impossible : le paquet vérifié ne correspond pas à \
                         l'entrée du catalogue."
                            .to_string(),
                    );
                    return false;
                }
                Err(error) => {
                    ui.extension_status = Some(format!("Installation impossible : {error}"));
                    return false;
                }
            };
            match catalog_status(&verified, registry.items()) {
                CatalogItemStatus::Available => {
                    match plan(
                        registry.items(),
                        &ExtensionChange::InstallCatalog {
                            manifest: verified.manifest.clone(),
                            sha256: verified.sha256.clone(),
                        },
                    ) {
                        Ok(_) => {
                            ui.extension_pending = Some(verified.manifest);
                            ui.extension_pending_catalog = Some(PendingCatalogConsent {
                                sha256: verified.sha256,
                                updating_from: None,
                            });
                            ui.extension_status = None;
                        }
                        Err(error) => {
                            ui.extension_status =
                                Some(format!("Installation impossible : {error}"));
                        }
                    }
                }
                CatalogItemStatus::UpdateAvailable { installed_version } => {
                    match plan(
                        registry.items(),
                        &ExtensionChange::Update {
                            manifest: verified.manifest.clone(),
                            sha256: verified.sha256.clone(),
                        },
                    ) {
                        Ok(_) => {
                            ui.extension_pending = Some(verified.manifest);
                            ui.extension_pending_catalog = Some(PendingCatalogConsent {
                                sha256: verified.sha256,
                                updating_from: Some(installed_version),
                            });
                            ui.extension_status = None;
                        }
                        Err(error) => {
                            ui.extension_status = Some(format!("Mise à jour impossible : {error}"));
                        }
                    }
                }
                CatalogItemStatus::Installed => {
                    ui.extension_status = Some(format!(
                        "« {} » est déjà installée et à jour.",
                        verified.manifest.name
                    ));
                }
                CatalogItemStatus::LocalConflict { .. } => {
                    let local = registry
                        .items()
                        .iter()
                        .find(|item| item.manifest.id == verified.manifest.id)
                        .map(|item| local_conflict_message(&item.manifest))
                        .unwrap_or_else(|| UNKNOWN_MESSAGE.to_string());
                    ui.extension_status = Some(local);
                }
            }
            false
        }
    }
}

/// Aligne l'état d'une fenêtre sur la liste publiée : appelé à la création de la fenêtre,
/// au passage en privé et après chaque publication (y compris depuis une autre fenêtre).
pub fn sync_window(ui: &mut UiState, private: bool, registry: &ExtensionRegistry) {
    ui.extension_private = private;
    if private {
        ui.extensions.clear();
        ui.extension_catalog.clear();
        ui.extensions_view = ExtensionsView::Installed;
        ui.webextensions.clear();
        ui.webextension_pending = None;
        ui.extension_status = None;
        ui.extension_pending = None;
        ui.extension_pending_catalog = None;
        ui.extension_pending_remove = None;
        ui.extensions_page = 0;
        ui.extension_consent_page = 0;
        return;
    }
    let items = registry.items();
    let ids = |list: &[InstalledExtension]| {
        list.iter()
            .map(|item| item.manifest.id.clone())
            .collect::<Vec<_>>()
    };
    // Une installation ou une suppression change la pagination ; une bascule non.
    if ids(&ui.extensions) != ids(items) {
        ui.extensions_page = 0;
    }
    if ui.extensions.as_slice() != items {
        ui.extensions = items.to_vec();
    }
    let catalog = registry.catalog();
    if ui.extension_catalog.as_slice() != catalog {
        ui.extension_catalog = catalog.to_vec();
    }
    if ui
        .webextensions
        .iter()
        .map(|i| &i.id)
        .ne(registry.web.items.iter().map(|i| &i.id))
    {
        ui.extensions_page = 0;
    }
    ui.webextensions.clone_from(&registry.web.items);
    if let Some(conflict) = ui
        .webextension_pending
        .as_ref()
        .and_then(|p| web::conflict(&ui.webextensions, p))
    {
        ui.webextension_pending = None;
        ui.extension_consent_page = 0;
        ui.extension_status = Some(conflict);
    }
    // Confirmations périmées après une modification venue d'une autre fenêtre.
    if ui.extension_pending_remove.as_ref().is_some_and(|id| {
        !items.iter().any(|item| &item.manifest.id == id)
            && !ui.webextensions.iter().any(|i| &i.id == id)
    }) {
        ui.extension_pending_remove = None;
    }
    if let Some(manifest) = ui.extension_pending.as_ref() {
        let is_pending_update = ui
            .extension_pending_catalog
            .as_ref()
            .and_then(|c| c.updating_from.as_ref())
            .is_some();
        if is_pending_update {
            match items.iter().find(|item| item.manifest.id == manifest.id) {
                None => {
                    ui.extension_status = Some(format!(
                        "« {} » a été supprimée entre-temps ; la mise à jour a été annulée.",
                        manifest.name
                    ));
                    ui.extension_pending = None;
                    ui.extension_pending_catalog = None;
                    ui.extension_consent_page = 0;
                }
                Some(installed) if !installed.is_from_catalog() => {
                    ui.extension_status = Some(local_conflict_message(&installed.manifest));
                    ui.extension_pending = None;
                    ui.extension_pending_catalog = None;
                    ui.extension_consent_page = 0;
                }
                Some(installed)
                    if !is_newer_version(&manifest.version, &installed.manifest.version) =>
                {
                    ui.extension_status = Some(format!(
                        "« {} » a déjà été mise à jour vers la version {}.",
                        manifest.name, installed.manifest.version
                    ));
                    ui.extension_pending = None;
                    ui.extension_pending_catalog = None;
                    ui.extension_consent_page = 0;
                }
                Some(installed) => {
                    if let Some(meta) = ui.extension_pending_catalog.as_mut() {
                        meta.updating_from = Some(installed.manifest.version.clone());
                    }
                }
            }
        } else if items.iter().any(|item| item.manifest.id == manifest.id) {
            ui.extension_status = Some(format!("« {} » a déjà été installée.", manifest.name));
            ui.extension_pending = None;
            ui.extension_pending_catalog = None;
            ui.extension_consent_page = 0;
        }
    } else {
        ui.extension_pending_catalog = None;
    }
    if ui.extension_status.is_none() {
        ui.extension_status = registry
            .load_status()
            .or_else(|| registry.web_status())
            .or_else(|| registry.catalog_status());
    }
}

/// En quittant `imagine://extensions` : fenêtres de confirmation fermées et pagination
/// remise à zéro, pour que la prochaine ouverture reparte de la première page.
pub fn leave_page(ui: &mut UiState, registry: &ExtensionRegistry) {
    ui.webextension_pending = None;
    ui.extension_pending = None;
    ui.extension_pending_catalog = None;
    ui.extension_pending_remove = None;
    ui.extensions_view = ExtensionsView::Installed;
    ui.extensions_page = 0;
    ui.extension_consent_page = 0;
    let status = if ui.extension_private {
        None
    } else {
        registry
            .load_status()
            .or_else(|| registry.web_status())
            .or_else(|| registry.catalog_status())
    };
    if ui.extension_status != status {
        ui.extension_status = status;
    }
}

/// Thème imposé par la dernière extension active qui en fournit un.
pub fn theme_override(items: &[InstalledExtension]) -> Option<ThemeMode> {
    items
        .iter()
        .rev()
        .filter(|item| item.enabled)
        .find_map(|item| item.manifest.theme)
}

/// URL de recherche par mot-clé pour la saisie Omnibox courante, sauf si l'utilisateur a
/// explicitement choisi une suggestion existante. Jamais en navigation privée.
pub fn keyword_navigation(ui: &UiState, private: bool, explicit: Option<usize>) -> Option<String> {
    if private || explicit.is_some_and(|index| index < ui.omnibox_suggestions.len()) {
        return None;
    }
    search_url(&ui.extensions, &ui.omnibox_input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use imagine_core::extensions::{HideRule, SearchShortcut};
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn tmpdir(name: &str) -> PathBuf {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "imagine-app-ext-{name}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest(id: &str, keyword: Option<&str>, theme: Option<ThemeMode>) -> ExtensionManifest {
        ExtensionManifest {
            id: id.into(),
            name: format!("Extension {id}"),
            version: "1.0.0".into(),
            description: String::new(),
            theme,
            accent: None,
            search: keyword.map(|keyword| SearchShortcut {
                keyword: keyword.into(),
                url: "https://www.youtube.com/results?search_query=%s".into(),
            }),
            hide: vec![HideRule {
                origin: "https://www.youtube.com".into(),
                selectors: vec!["#related".into()],
            }],
        }
    }

    fn write_manifest(dir: &Path, m: &ExtensionManifest) -> PathBuf {
        let path = dir.join(format!("{}.imagine-ext", m.id));
        fs::write(&path, serde_json::to_vec(m).unwrap()).unwrap();
        path
    }

    fn add(ui: &mut UiState, reg: &mut ExtensionRegistry, s: &Storage, path: &Path) {
        handle(
            ui,
            false,
            reg,
            s,
            &mut None,
            || Some(path.to_path_buf()),
            ExtensionAction::Add,
        );
    }

    fn act(
        ui: &mut UiState,
        reg: &mut ExtensionRegistry,
        s: &Storage,
        action: ExtensionAction,
    ) -> bool {
        handle(
            ui,
            false,
            reg,
            s,
            &mut None,
            || panic!("aucun sélecteur attendu"),
            action,
        )
    }

    #[test]
    fn webextension_consent_capture_profile_private_and_tampering() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("mv3");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let mut pending = None;
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/mv3");
        for name in ["manifest.json", "content.js", "content.css"] {
            fs::copy(sample.join(name), d.join(name)).unwrap();
        }
        let pick = || Some(d.join("manifest.json"));
        assert!(!handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut pending,
            pick,
            ExtensionAction::Add
        ));
        assert!(s.load_webextensions().unwrap().is_empty());
        assert!(pending.is_some());
        assert!(!handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut pending,
            pick,
            ExtensionAction::CancelInstall
        ));
        assert!(pending.is_none() && ui.webextension_pending.is_none());
        assert!(!handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut pending,
            pick,
            ExtensionAction::Add
        ));
        let id = ui.webextension_pending.as_ref().unwrap().id.clone();
        fs::write(d.join("content.js"), "// modifié").unwrap();
        assert!(handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut pending,
            pick,
            ExtensionAction::ConfirmInstall
        ));
        assert_eq!(ui.webextensions.len(), 1);
        assert!(ui.webextensions[0].enabled && pending.is_none());
        let mut reopened = ExtensionRegistry::load(&s);
        let packages = reopened.web.verified(&s);
        assert_eq!(packages.len(), 1);
        let script = packages[0].1.join("content.js");
        assert_eq!(
            fs::read(&script).unwrap(),
            fs::read(sample.join("content.js")).unwrap()
        );
        let mut private = UiState::default();
        assert!(!handle(
            &mut private,
            true,
            &mut reopened,
            &s,
            &mut None,
            pick,
            ExtensionAction::Toggle(id.clone())
        ));
        assert!(private.webextensions.is_empty());
        assert_eq!(s.load_webextensions().unwrap(), ui.webextensions);
        fs::set_permissions(
            &script,
            fs::metadata(d.join("content.js")).unwrap().permissions(),
        )
        .unwrap();
        fs::write(script, "// altéré").unwrap();
        assert!(reopened.web.verified(&s).is_empty());
        assert!(reopened.web_status().is_some());
        assert!(act(
            &mut ui,
            &mut reopened,
            &s,
            ExtensionAction::Toggle(id.clone())
        ));
        assert!(!act(
            &mut ui,
            &mut reopened,
            &s,
            ExtensionAction::Toggle(id.clone())
        ));
        assert!(!ui.webextensions[0].enabled);
        assert!(!act(
            &mut ui,
            &mut reopened,
            &s,
            ExtensionAction::RequestRemove(id)
        ));
        assert!(act(
            &mut ui,
            &mut reopened,
            &s,
            ExtensionAction::ConfirmRemove
        ));
        assert!(s.load_webextensions().unwrap().is_empty());
    }

    #[test]
    fn install_requires_consent_and_saves_exactly_the_manifest_shown() {
        let d = tmpdir("consent");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let shown = manifest("yt-zen", Some("yt"), None);
        let path = write_manifest(&d, &shown);

        add(&mut ui, &mut reg, &s, &path);
        assert_eq!(ui.extension_pending.as_ref(), Some(&shown));
        assert!(
            reg.items().is_empty(),
            "rien n'est installé avant consentement"
        );
        assert_eq!(s.load_extensions().unwrap(), vec![]);

        // Le fichier change sur disque après l'affichage : seul le manifeste montré compte.
        write_manifest(
            &d,
            &manifest("yt-zen", Some("other"), Some(ThemeMode::Dark)),
        );
        ui.extension_consent_page = 2;
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        let expected = vec![InstalledExtension::local(shown, true)];
        assert_eq!(reg.items(), expected.as_slice());
        assert_eq!(ui.extensions, expected);
        assert_eq!(
            s.load_extensions().unwrap(),
            expected,
            "persisté avant publication"
        );
        assert!(ui.extension_pending.is_none());
        assert_eq!(ui.extension_consent_page, 0);
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("installée"));

        // Un second chargement relit la même liste.
        assert_eq!(ExtensionRegistry::load(&s).items(), expected.as_slice());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn cancel_and_rejected_files_change_nothing() {
        let d = tmpdir("cancel");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();

        // Sélecteur annulé.
        handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut None,
            || None,
            ExtensionAction::Add,
        );
        assert!(ui.extension_pending.is_none() && ui.extension_status.is_none());

        // Consentement refusé.
        let path = write_manifest(&d, &manifest("yt-zen", Some("yt"), None));
        add(&mut ui, &mut reg, &s, &path);
        ui.extension_consent_page = 3;
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::CancelInstall));
        assert!(ui.extension_pending.is_none());
        assert_eq!(ui.extension_consent_page, 0);
        assert!(
            !act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall),
            "plus rien à confirmer"
        );
        assert!(reg.items().is_empty());
        assert!(
            !d.join("profile").join("extensions").exists(),
            "aucune écriture"
        );

        // Fichier invalide : erreur visible, pas de consentement.
        let bad = d.join("bad.imagine-ext");
        fs::write(&bad, r#"{"id":"x","name":"X","version":"1"}"#).unwrap();
        add(&mut ui, &mut reg, &s, &bad);
        assert!(ui.extension_pending.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .starts_with("Installation impossible"));
        add(&mut ui, &mut reg, &s, &d.join("absent.imagine-ext"));
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("introuvable"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn conflicts_are_rejected_before_consent() {
        let s = Storage::open_in_memory().unwrap();
        let d = tmpdir("conflicts");
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", Some("yt"), None)),
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));

        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", None, Some(ThemeMode::Dark))),
        );
        assert!(ui.extension_pending.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("déjà installée"));

        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-bis", Some("yt"), None)),
        );
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_status.as_deref().unwrap().contains("mot-clé"));
        assert_eq!(reg.items().len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn toggle_and_remove_persist_and_reject_unknown_ids() {
        let d = tmpdir("toggle");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", Some("yt"), None)),
        );
        act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall);

        assert!(act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::Toggle("yt-zen".into())
        ));
        assert!(
            !s.load_extensions().unwrap()[0].enabled,
            "désactivation persistée"
        );
        assert!(!ui.extensions[0].enabled);
        assert!(act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::Toggle("yt-zen".into())
        ));
        assert!(
            s.load_extensions().unwrap()[0].enabled,
            "désactivation réversible"
        );

        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::Toggle("inconnue".into())
        ));
        assert_eq!(ui.extension_status.as_deref(), Some(UNKNOWN_MESSAGE));
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("inconnue".into())
        ));
        assert!(ui.extension_pending_remove.is_none());

        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("yt-zen".into()),
        );
        assert_eq!(ui.extension_pending_remove.as_deref(), Some("yt-zen"));
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::CancelRemove));
        assert!(ui.extension_pending_remove.is_none());
        assert_eq!(reg.items().len(), 1, "annulation : rien supprimé");

        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("yt-zen".into()),
        );
        ui.extensions_page = 4;
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert!(reg.items().is_empty() && ui.extensions.is_empty());
        assert_eq!(ui.extensions_page, 0);
        assert_eq!(s.load_extensions().unwrap(), vec![]);
        assert!(
            !act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove),
            "confirmation consommée"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn storage_failure_keeps_memory_and_consent_unchanged() {
        let d = tmpdir("save-fail");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        // Un fichier à la place du dossier `extensions` empêche toute écriture.
        fs::write(profile.join("extensions"), "x").unwrap();
        let mut ui = UiState::default();
        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", Some("yt"), None)),
        );
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(
            reg.items().is_empty() && ui.extensions.is_empty(),
            "rien publié sans écriture"
        );
        assert!(
            ui.extension_pending.is_some(),
            "l'utilisateur peut réessayer ou annuler"
        );
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .starts_with("Enregistrement des extensions impossible"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_storage_is_reported_and_never_overwritten() {
        let d = tmpdir("load-fail");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        fs::create_dir_all(profile.join("extensions")).unwrap();
        let file = profile.join("extensions").join("installed.json");
        fs::write(&file, "{oops").unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        assert!(reg.items().is_empty());
        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .starts_with("Impossible de charger"));

        let path = write_manifest(&d, &manifest("yt-zen", None, Some(ThemeMode::Dark)));
        add(&mut ui, &mut reg, &s, &path);
        assert!(ui.extension_pending.is_none());
        ui.extension_pending = Some(manifest("yt-zen", None, Some(ThemeMode::Dark)));
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::Toggle("yt-zen".into())
        ));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{oops");
        assert!(!profile
            .join("extensions")
            .join("installed.json.illisible")
            .exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn private_windows_see_apply_and_change_nothing() {
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::default();
        reg.commit(
            &s,
            &ExtensionChange::Install(manifest("yt-zen", Some("yt"), Some(ThemeMode::Dark))),
        )
        .unwrap();
        let mut ui = UiState::default();
        sync_window(&mut ui, true, &reg);
        assert!(ui.extension_private && ui.extensions.is_empty());
        assert_eq!(theme_override(&ui.extensions), None);
        ui.omnibox_input = "yt chat noir".into();
        assert_eq!(keyword_navigation(&ui, true, None), None);

        for action in [
            ExtensionAction::Add,
            ExtensionAction::Toggle("yt-zen".into()),
            ExtensionAction::RequestRemove("yt-zen".into()),
            ExtensionAction::ConfirmInstall,
        ] {
            ui.extension_pending = Some(manifest("autre", None, Some(ThemeMode::Light)));
            ui.extension_pending_remove = Some("yt-zen".into());
            let changed = handle(
                &mut ui,
                true,
                &mut reg,
                &s,
                &mut None,
                || panic!("pas de sélecteur en privé"),
                action,
            );
            assert!(!changed);
            assert!(ui.extension_pending.is_none() && ui.extension_pending_remove.is_none());
            assert_eq!(ui.extension_status.as_deref(), Some(PRIVATE_MESSAGE));
        }
        assert_eq!(reg.items().len(), 1);
        assert!(
            reg.items()[0].enabled,
            "rien modifié depuis la fenêtre privée"
        );
    }

    #[test]
    fn concurrent_windows_resync_and_drop_stale_confirmations() {
        let s = Storage::open_in_memory().unwrap();
        let d = tmpdir("concurrent");
        let mut reg = ExtensionRegistry::default();
        reg.commit(
            &s,
            &ExtensionChange::Install(manifest("yt-zen", Some("yt"), None)),
        )
        .unwrap();
        let (mut a, mut b) = (UiState::default(), UiState::default());
        sync_window(&mut a, false, &reg);
        sync_window(&mut b, false, &reg);

        // B prépare une suppression et l'installation d'un id que A installe ensuite.
        act(
            &mut b,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("yt-zen".into()),
        );
        b.extensions_page = 2;
        act(
            &mut a,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("yt-zen".into()),
        );
        assert!(act(&mut a, &mut reg, &s, ExtensionAction::ConfirmRemove));
        sync_window(&mut b, false, &reg);
        assert!(b.extensions.is_empty());
        assert!(
            b.extension_pending_remove.is_none(),
            "confirmation périmée vidée"
        );
        assert_eq!(b.extensions_page, 0);
        // Même si l'interface envoyait encore la confirmation, l'id inconnu est rejeté.
        b.extension_pending_remove = Some("yt-zen".into());
        assert!(!act(&mut b, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert_eq!(b.extension_status.as_deref(), Some(UNKNOWN_MESSAGE));

        let path = write_manifest(&d, &manifest("dark", None, Some(ThemeMode::Dark)));
        add(&mut a, &mut reg, &s, &path);
        add(&mut b, &mut reg, &s, &path);
        assert!(act(&mut a, &mut reg, &s, ExtensionAction::ConfirmInstall));
        // B confirme avant d'être resynchronisée : refus, aucun doublon.
        assert!(!act(&mut b, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(reg.items().len(), 1);
        sync_window(&mut b, false, &reg);
        assert!(b.extension_pending.is_none());
        assert_eq!(b.extensions, reg.items());

        // Une bascule ailleurs ne ramène pas B en première page.
        b.extensions_page = 1;
        act(&mut a, &mut reg, &s, ExtensionAction::Toggle("dark".into()));
        sync_window(&mut b, false, &reg);
        assert_eq!(b.extensions_page, 1);
        assert!(!b.extensions[0].enabled);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn pagination_resets_on_leaving_the_page() {
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::default();
        let mut ui = UiState::default();
        act(&mut ui, &mut reg, &s, ExtensionAction::Page(3));
        act(&mut ui, &mut reg, &s, ExtensionAction::ConsentPage(2));
        assert_eq!((ui.extensions_page, ui.extension_consent_page), (3, 2));
        ui.extension_pending = Some(manifest("yt-zen", None, Some(ThemeMode::Dark)));
        ui.extension_status = Some("ancien statut".into());
        leave_page(&mut ui, &reg);
        assert_eq!((ui.extensions_page, ui.extension_consent_page), (0, 0));
        assert!(ui.extension_pending.is_none() && ui.extension_status.is_none());
    }

    #[test]
    fn theme_comes_from_the_last_enabled_extension() {
        let ext = |id: &str, theme, enabled| {
            InstalledExtension::local(manifest(id, None, theme), enabled)
        };
        assert_eq!(theme_override(&[]), None);
        let items = vec![
            ext("dark", Some(ThemeMode::Dark), true),
            ext("none", None, true),
            ext("light", Some(ThemeMode::Light), true),
            ext("off", Some(ThemeMode::System), false),
        ];
        assert_eq!(theme_override(&items), Some(ThemeMode::Light));
        assert_eq!(theme_override(&items[..2]), Some(ThemeMode::Dark));
        assert_eq!(
            theme_override(&items[3..]),
            None,
            "désactivée : préférence de l'utilisateur"
        );
    }

    #[test]
    fn keyword_search_wins_over_the_default_suggestion_but_not_an_explicit_choice() {
        let mut ui = UiState {
            extensions: vec![InstalledExtension::local(
                manifest("yt-zen", Some("yt"), None),
                true,
            )],
            omnibox_input: "yt chat noir".into(),
            ..UiState::default()
        };
        let url = keyword_navigation(&ui, false, None).unwrap();
        assert!(
            url.starts_with("https://www.youtube.com/results?search_query=chat"),
            "{url}"
        );
        assert!(!url.contains(' '));
        // Index par défaut (0) sans suggestion livrée : mot-clé.
        assert!(keyword_navigation(&ui, false, Some(0)).is_some());
        ui.omnibox_suggestions = vec![imagine_search::Suggestion {
            kind: imagine_search::SuggestionKind::SearchGoogle,
            recent_search: false,
            primary: "yt chat noir".into(),
            secondary: None,
            target_url: "https://www.google.com/search?q=yt+chat+noir".into(),
            completion_text: String::new(),
        }];
        assert_eq!(
            keyword_navigation(&ui, false, Some(0)),
            None,
            "choix explicite préservé"
        );
        assert!(keyword_navigation(&ui, false, None).is_some());
        ui.omnibox_input = "yt".into();
        assert_eq!(
            keyword_navigation(&ui, false, None),
            None,
            "mot-clé seul : saisie normale"
        );
        ui.extensions[0].enabled = false;
        ui.omnibox_input = "yt chat".into();
        assert_eq!(
            keyword_navigation(&ui, false, None),
            None,
            "extension désactivée"
        );
    }

    /// Installation issue du catalogue vérifié (v1 d'un paquet dont une version plus récente suit).
    fn verified_install(manifest: ExtensionManifest) -> ExtensionChange {
        ExtensionChange::InstallCatalog {
            manifest,
            sha256: "1".repeat(64),
        }
    }

    fn catalog_entry(manifest: ExtensionManifest, sha256: &str) -> CatalogItem {
        CatalogItem {
            manifest,
            category: imagine_core::catalog::CatalogCategory::Appearance,
            publisher: "Imagine".into(),
            sha256: sha256.into(),
        }
    }

    #[test]
    fn builtin_catalog_loads_and_syncs_into_normal_window() {
        let s = Storage::open_in_memory().unwrap();
        let reg = ExtensionRegistry::load(&s);
        assert_eq!(reg.catalog().len(), 6);
        assert!(reg.catalog_status().is_none());

        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);
        assert_eq!(ui.extension_catalog, reg.catalog());
        assert_eq!(ui.extensions_view, ExtensionsView::Installed);
    }

    #[test]
    fn catalog_install_requires_consent_verifies_sha_and_supports_cancel() {
        let d = tmpdir("catalog-install");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);

        let target = reg.catalog()[0].clone();
        // Bascule de vue vers le catalogue et réinitialisation de la pagination.
        ui.extensions_page = 2;
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SwitchView(ExtensionsView::Catalog)
        ));
        assert_eq!(ui.extensions_view, ExtensionsView::Catalog);
        assert_eq!(ui.extensions_page, 0);

        // Identifiant inconnu refusé sans ouvrir de consentement.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("inconnue".into())
        ));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("pas présente dans le catalogue"));

        // Sélection : consentement ouvert avec métadonnées SHA-256, rien écrit sur disque.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(target.manifest.id.clone())
        ));
        assert_eq!(ui.extension_pending.as_ref(), Some(&target.manifest));
        assert_eq!(
            ui.extension_pending_catalog,
            Some(PendingCatalogConsent {
                sha256: target.sha256.clone(),
                updating_from: None,
            })
        );
        assert!(reg.items().is_empty());
        assert!(
            !d.join("profile").join("extensions").exists(),
            "aucune écriture avant consentement"
        );

        // Annulation : rien écrit et métadonnées nettoyées.
        ui.extension_consent_page = 1;
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::CancelInstall));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert_eq!(ui.extension_consent_page, 0);
        assert!(!d.join("profile").join("extensions").exists());

        // Nouvelle sélection puis confirmation : double vérification et persistance disque.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(target.manifest.id.clone())
        ));
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert_eq!(reg.items().len(), 1);
        assert_eq!(reg.items()[0].manifest, target.manifest);
        assert!(reg.items()[0].enabled);
        assert_eq!(s.load_extensions().unwrap(), reg.items());

        // Déjà installée et à jour : pas de nouveau consentement.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(target.manifest.id.clone())
        ));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("déjà installée et à jour"));

        // Quitter la page réinitialise la vue et le consentement catalogue.
        leave_page(&mut ui, &reg);
        assert_eq!(ui.extensions_view, ExtensionsView::Installed);
        assert!(ui.extension_pending_catalog.is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn catalog_verified_update_preserves_enabled_state_and_survives_sync_window() {
        let d = tmpdir("catalog-update");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);

        let v1_active = manifest("ext-active", Some("act"), Some(ThemeMode::Dark));
        let v1_disabled = manifest("ext-disabled", Some("dis"), Some(ThemeMode::Light));
        reg.commit(&s, &verified_install(v1_active.clone()))
            .unwrap();
        reg.commit(&s, &verified_install(v1_disabled.clone()))
            .unwrap();
        reg.commit(&s, &ExtensionChange::Toggle("ext-disabled".into()))
            .unwrap();
        assert!(reg.items()[0].enabled);
        assert!(!reg.items()[1].enabled);

        let mut v2_active = v1_active.clone();
        v2_active.version = "1.1.0".into();
        v2_active.description = "Nouvelle version active".into();
        let mut v2_disabled = v1_disabled.clone();
        v2_disabled.version = "1.1.0".into();
        v2_disabled.description = "Nouvelle version désactivée".into();

        let sha_active = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sha_disabled = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let cat_active = catalog_entry(v2_active.clone(), sha_active);
        let cat_disabled = catalog_entry(v2_disabled.clone(), sha_disabled);
        let entries = vec![cat_active.clone(), cat_disabled.clone()];
        let lookup = entries.clone();
        reg.set_test_catalog(entries, move |id, sha| {
            lookup
                .iter()
                .find(|item| item.manifest.id == id && item.sha256 == sha)
                .cloned()
                .ok_or_else(|| "empreinte SHA-256 invalide".to_string())
        });

        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);

        // 1) Mise à jour d'une extension activée.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-active".into())
        ));
        assert_eq!(ui.extension_pending.as_ref(), Some(&v2_active));
        assert_eq!(
            ui.extension_pending_catalog,
            Some(PendingCatalogConsent {
                sha256: sha_active.into(),
                updating_from: Some("1.0.0".into()),
            })
        );
        // sync_window NE DOIT PAS détruire la modale de mise à jour en attente.
        sync_window(&mut ui, false, &reg);
        assert_eq!(ui.extension_pending.as_ref(), Some(&v2_active));
        assert_eq!(
            ui.extension_pending_catalog
                .as_ref()
                .and_then(|c| c.updating_from.as_deref()),
            Some("1.0.0")
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(reg.items()[0].manifest, v2_active);
        assert!(
            reg.items()[0].enabled,
            "état activé préservé à la mise à jour"
        );
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("mise à jour vers la version 1.1.0"));

        // 2) Mise à jour d'une extension désactivée : reste désactivée.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-disabled".into())
        ));
        assert_eq!(
            ui.extension_pending_catalog,
            Some(PendingCatalogConsent {
                sha256: sha_disabled.into(),
                updating_from: Some("1.0.0".into()),
            })
        );
        sync_window(&mut ui, false, &reg);
        assert!(ui.extension_pending.is_some());
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(reg.items()[1].manifest, v2_disabled);
        assert!(
            !reg.items()[1].enabled,
            "état désactivé préservé à la mise à jour"
        );
        assert_eq!(s.load_extensions().unwrap(), reg.items());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn catalog_tampering_between_consent_and_confirm_aborts_without_writing() {
        use std::sync::{Arc, Mutex};

        let d = tmpdir("catalog-tamper");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);

        let v1 = manifest("ext-sec", None, Some(ThemeMode::Light));
        reg.commit(&s, &verified_install(v1.clone())).unwrap();

        let mut v2 = v1.clone();
        v2.version = "1.1.0".into();
        let sha = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
        let cat_item = catalog_entry(v2.clone(), sha);

        // Mode 0 : valide, Mode 1 : erreur SHA-256, Mode 2 : manifeste altéré silencieusement.
        let mode = Arc::new(Mutex::new(0u8));
        let mode_clone = Arc::clone(&mode);
        let cat_clone = cat_item.clone();
        reg.set_test_catalog(vec![cat_item], move |id, expected_sha| {
            let current_mode = *mode_clone.lock().unwrap();
            match current_mode {
                0 if id == cat_clone.manifest.id && expected_sha == cat_clone.sha256 => {
                    Ok(cat_clone.clone())
                }
                1 => Err("empreinte SHA-256 invalide".to_string()),
                2 => {
                    let mut altered = cat_clone.clone();
                    altered.manifest.theme = Some(ThemeMode::Dark);
                    Ok(altered)
                }
                _ => Err("entrée inconnue".to_string()),
            }
        });

        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);

        // Cas A : erreur SHA-256 entre consentement et confirmation.
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-sec".into())
        ));
        assert!(ui.extension_pending.is_some());
        *mode.lock().unwrap() = 1;
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert_eq!(ui.extension_consent_page, 0);
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Vérification d'intégrité échouée"));
        assert_eq!(reg.items()[0].manifest.version, "1.0.0");
        assert_eq!(s.load_extensions().unwrap()[0].manifest.version, "1.0.0");

        // Cas B : manifeste retourné différent de celui approuvé.
        *mode.lock().unwrap() = 0;
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-sec".into())
        ));
        *mode.lock().unwrap() = 2;
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Vérification d'intégrité échouée"));
        assert_eq!(reg.items()[0].manifest, v1);
        assert_eq!(s.load_extensions().unwrap()[0].manifest, v1);

        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn update_rejects_downgrade_equal_version_unknown_and_keyword_conflict() {
        let mut v2 = manifest("ext-a", Some("kw"), None);
        v2.version = "2.0.0".into();
        let other = manifest("ext-b", Some("other"), None);
        let sha = "d".repeat(64);
        let upd = |manifest: ExtensionManifest| ExtensionChange::Update {
            manifest,
            sha256: sha.clone(),
        };
        let items = vec![
            InstalledExtension::from_catalog(v2.clone(), true, sha.clone()),
            InstalledExtension::from_catalog(other, true, sha.clone()),
        ];

        // Version égale refusée.
        let err_eq = plan(&items, &upd(v2.clone())).unwrap_err();
        assert!(err_eq.contains("déjà en version 2.0.0"));

        // Downgrade refusé.
        let mut v1 = v2.clone();
        v1.version = "1.9.9".into();
        let err_down = plan(&items, &upd(v1.clone())).unwrap_err();
        assert!(err_down.contains("mise à jour vers 1.9.9 refusée"));

        // Extension inconnue refusée.
        let unknown = manifest("inconnue", None, Some(ThemeMode::Dark));
        assert_eq!(plan(&items, &upd(unknown)).unwrap_err(), UNKNOWN_MESSAGE);

        // Conflit de mot-clé introduit par une mise à jour refusé par validate_installation.
        let mut v3_conflict = v2.clone();
        v3_conflict.version = "3.0.0".into();
        v3_conflict.search.as_mut().unwrap().keyword = "other".into();
        let err_kw = plan(&items, &upd(v3_conflict)).unwrap_err();
        assert!(err_kw.contains("mot-clé"));

        // SelectCatalogInstall refuse aussi un catalogue en version égale ou inférieure.
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        reg.commit(
            &s,
            &ExtensionChange::InstallCatalog {
                manifest: v2,
                sha256: "d".repeat(64),
            },
        )
        .unwrap();
        let sha = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
        let older_item = catalog_entry(v1, sha);
        let expected = older_item.clone();
        reg.set_test_catalog(vec![older_item], move |_, _| Ok(expected.clone()));
        let mut ui = UiState::default();
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-a".into())
        ));
        assert!(ui.extension_pending.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("déjà installée et à jour"));
    }

    #[test]
    fn private_window_blocks_catalog_view_and_install() {
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let target_id = reg.catalog()[0].manifest.id.clone();

        let mut ui = UiState {
            extension_catalog: reg.catalog().to_vec(),
            extensions_view: ExtensionsView::Catalog,
            extension_pending_catalog: Some(PendingCatalogConsent {
                sha256: reg.catalog()[0].sha256.clone(),
                updating_from: None,
            }),
            ..UiState::default()
        };
        sync_window(&mut ui, true, &reg);
        assert!(ui.extension_catalog.is_empty());
        assert_eq!(ui.extensions_view, ExtensionsView::Installed);
        assert!(ui.extension_pending_catalog.is_none());

        for action in [
            ExtensionAction::SwitchView(ExtensionsView::Catalog),
            ExtensionAction::SelectCatalogInstall(target_id),
        ] {
            let changed = handle(
                &mut ui,
                true,
                &mut reg,
                &s,
                &mut None,
                || panic!("pas de sélecteur en privé"),
                action,
            );
            assert!(!changed);
            assert!(ui.extension_catalog.is_empty());
            assert_eq!(ui.extensions_view, ExtensionsView::Installed);
            assert!(ui.extension_pending.is_none());
            assert!(ui.extension_pending_catalog.is_none());
            assert_eq!(ui.extension_status.as_deref(), Some(PRIVATE_MESSAGE));
        }
        assert!(reg.items().is_empty());
        assert!(s.load_extensions().unwrap().is_empty());
    }

    #[test]
    fn unreadable_storage_blocks_catalog_install_without_touching_file() {
        let d = tmpdir("catalog-unreadable");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        fs::create_dir_all(profile.join("extensions")).unwrap();
        let file = profile.join("extensions").join("installed.json");
        fs::write(&file, "{corrompu").unwrap();

        let mut reg = ExtensionRegistry::load(&s);
        assert_eq!(reg.catalog().len(), 6);
        let target = reg.catalog()[0].clone();
        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);

        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(target.manifest.id.clone())
        ));
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .starts_with("Impossible de charger"));

        // Même avec un consentement pré-rempli, ConfirmInstall refuse d'écrire.
        ui.extension_pending = Some(target.manifest);
        ui.extension_pending_catalog = Some(PendingCatalogConsent {
            sha256: target.sha256,
            updating_from: None,
        });
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(fs::read_to_string(&file).unwrap(), "{corrompu");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn concurrent_window_drops_stale_catalog_update_modal() {
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let v1 = manifest("ext-sync", None, Some(ThemeMode::Light));
        reg.commit(&s, &verified_install(v1.clone())).unwrap();

        let mut v2 = v1.clone();
        v2.version = "1.1.0".into();
        let sha = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
        let cat_item = catalog_entry(v2.clone(), sha);
        let expected = cat_item.clone();
        reg.set_test_catalog(vec![cat_item], move |id, expected_sha| {
            if id == expected.manifest.id && expected_sha == expected.sha256 {
                Ok(expected.clone())
            } else {
                Err("empreinte SHA-256 invalide".to_string())
            }
        });

        let (mut win_a, mut win_b) = (UiState::default(), UiState::default());
        sync_window(&mut win_a, false, &reg);
        sync_window(&mut win_b, false, &reg);

        // Les deux fenêtres ouvrent la modale de mise à jour.
        assert!(!act(
            &mut win_a,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-sync".into())
        ));
        assert!(!act(
            &mut win_b,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-sync".into())
        ));

        // La fenêtre A confirme la mise à jour.
        assert!(act(
            &mut win_a,
            &mut reg,
            &s,
            ExtensionAction::ConfirmInstall
        ));
        assert_eq!(reg.items()[0].manifest.version, "1.1.0");

        // Avant resynchronisation, si B tente quand même de confirmer, plan refuse.
        assert!(!act(
            &mut win_b,
            &mut reg,
            &s,
            ExtensionAction::ConfirmInstall
        ));
        assert_eq!(reg.items()[0].manifest.version, "1.1.0");

        // Lors de sync_window sur B, la modale de mise à jour périmée est nettoyée.
        sync_window(&mut win_b, false, &reg);
        assert!(win_b.extension_pending.is_none());
        assert!(win_b.extension_pending_catalog.is_none());
        assert_eq!(win_b.extension_consent_page, 0);
        assert_eq!(win_b.extensions[0].manifest.version, "1.1.0");
        assert!(win_b
            .extension_status
            .as_deref()
            .unwrap()
            .contains("déjà été mise à jour"));

        // Cas supplémentaire : B prépare une mise à jour vers 1.2.0 mais A supprime l'extension.
        let mut v3 = v2;
        v3.version = "1.2.0".into();
        let sha3 = "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff";
        let cat3 = catalog_entry(v3, sha3);
        let expected3 = cat3.clone();
        reg.set_test_catalog(vec![cat3], move |id, expected_sha| {
            if id == expected3.manifest.id && expected_sha == expected3.sha256 {
                Ok(expected3.clone())
            } else {
                Err("empreinte SHA-256 invalide".to_string())
            }
        });
        assert!(!act(
            &mut win_b,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall("ext-sync".into())
        ));
        assert!(win_b.extension_pending.is_some());
        assert!(reg
            .commit(&s, &ExtensionChange::Remove("ext-sync".into()))
            .is_ok());
        sync_window(&mut win_b, false, &reg);
        assert!(win_b.extension_pending.is_none());
        assert!(win_b.extension_pending_catalog.is_none());
        assert!(win_b
            .extension_status
            .as_deref()
            .unwrap()
            .contains("supprimée entre-temps"));
    }

    #[test]
    fn catalog_alias_switch_view_closes_open_consent_and_remove_modals() {
        for query in ["imagine://store", " IMAGINE://Catalogue/ "] {
            let suggestions = imagine_search::rank_suggestions(query, &[], &[], &[], 5);
            assert!(
                imagine_core::InternalPage::is_catalog_alias(&suggestions[0].target_url),
                "target_url={} doit rester un alias catalogue",
                suggestions[0].target_url
            );
        }

        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let installed = manifest("ext-local", None, Some(ThemeMode::Dark));
        reg.commit(&s, &ExtensionChange::Install(installed.clone()))
            .unwrap();

        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);

        // 1. Modale de consentement catalogue (et WebExtension en attente) ouverte sur la vue Installées.
        let cat_id = reg.catalog()[0].manifest.id.clone();
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(cat_id)
        ));
        assert!(ui.extension_pending.is_some());
        assert!(ui.extension_pending_catalog.is_some());

        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/mv3");
        let pkg =
            imagine_storage::webextensions::inspect_webextension(&sample.join("manifest.json"))
                .unwrap();
        ui.webextension_pending = Some(pkg.info.clone());
        let mut pending_web = Some(pkg);
        ui.extensions_view = ExtensionsView::Installed;
        ui.extensions_page = 2;
        ui.extension_consent_page = 1;

        assert!(!handle(
            &mut ui,
            false,
            &mut reg,
            &s,
            &mut pending_web,
            || panic!("aucun sélecteur attendu"),
            ExtensionAction::SwitchView(ExtensionsView::Catalog),
        ));
        assert_eq!(ui.extensions_view, ExtensionsView::Catalog);
        assert!(ui.extension_pending.is_none());
        assert!(ui.extension_pending_catalog.is_none());
        assert!(ui.webextension_pending.is_none());
        assert!(pending_web.is_none());
        assert!(ui.extension_pending_remove.is_none());
        assert_eq!(ui.extensions_page, 0);
        assert_eq!(ui.extension_consent_page, 0);

        // 2. Modale de confirmation de suppression ouverte sur la vue Installées.
        ui.extensions_view = ExtensionsView::Installed;
        ui.extensions_page = 3;
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove(installed.id.clone())
        ));
        assert_eq!(
            ui.extension_pending_remove.as_deref(),
            Some(installed.id.as_str())
        );

        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SwitchView(ExtensionsView::Catalog),
        ));
        assert_eq!(ui.extensions_view, ExtensionsView::Catalog);
        assert!(ui.extension_pending_remove.is_none());
        assert_eq!(ui.extensions_page, 0);
        assert_eq!(reg.items().len(), 1);
    }

    // ---------- Provenance catalogue / conflits locaux ----------

    const WIKI_ID: &str = "imagine-search-wikipedia";

    fn wiki_package() -> CatalogItem {
        builtin_catalog()
            .unwrap()
            .into_iter()
            .find(|item| item.manifest.id == WIKI_ID)
            .unwrap()
    }

    /// Import local homonyme du paquet Wikipédia, avec une autre URL et la version donnée.
    fn local_wiki(version: &str) -> ExtensionManifest {
        let mut m = wiki_package().manifest;
        m.version = version.into();
        m.search.as_mut().unwrap().url = "https://example.org/?q=%s".into();
        m
    }

    fn status_of(reg: &ExtensionRegistry) -> CatalogItemStatus {
        catalog_status(&wiki_package(), reg.items())
    }

    #[test]
    fn local_homonym_is_a_conflict_for_same_higher_and_lower_versions() {
        for version in ["1.0.0", "9.0.0", "0.1.0"] {
            let s = Storage::open_in_memory().unwrap();
            let mut reg = ExtensionRegistry::load(&s);
            reg.commit(&s, &ExtensionChange::Install(local_wiki(version)))
                .unwrap();
            let before = reg.items().to_vec();
            assert_eq!(
                status_of(&reg),
                CatalogItemStatus::LocalConflict {
                    installed_version: version.into()
                },
                "{version}"
            );

            let mut ui = UiState::default();
            sync_window(&mut ui, false, &reg);
            assert!(!act(
                &mut ui,
                &mut reg,
                &s,
                ExtensionAction::SelectCatalogInstall(WIKI_ID.into())
            ));
            assert!(ui.extension_pending.is_none() && ui.extension_pending_catalog.is_none());
            let status = ui.extension_status.clone().unwrap();
            assert!(
                status.contains("Conflit local") && status.contains("import local"),
                "{status}"
            );
            assert!(!status.contains("déjà installée"), "{status}");
            assert_eq!(reg.items(), before.as_slice(), "aucun écrasement");
        }
    }

    #[test]
    fn stale_catalog_actions_on_a_local_record_are_refused_without_overwriting() {
        let s = Storage::open_in_memory().unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        reg.commit(&s, &ExtensionChange::Install(local_wiki("0.1.0")))
            .unwrap();
        let before = reg.items().to_vec();
        let package = wiki_package();

        // Plan direct : mise à jour du catalogue refusée sur un import local.
        let err = plan(
            reg.items(),
            &ExtensionChange::Update {
                manifest: package.manifest.clone(),
                sha256: package.sha256.clone(),
            },
        )
        .unwrap_err();
        assert!(err.contains("Conflit local"), "{err}");
        // Installation catalogue refusée : l'identifiant existe déjà.
        assert!(plan(
            reg.items(),
            &ExtensionChange::InstallCatalog {
                manifest: package.manifest.clone(),
                sha256: package.sha256.clone()
            },
        )
        .is_err());

        // Consentement de mise à jour devenu obsolète (ouvert avant un réimport local).
        let mut ui = UiState {
            extension_pending: Some(package.manifest.clone()),
            extension_pending_catalog: Some(PendingCatalogConsent {
                sha256: package.sha256.clone(),
                updating_from: Some("0.1.0".into()),
            }),
            ..UiState::default()
        };
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Conflit local"));
        assert_eq!(reg.items(), before.as_slice());

        // Synchronisation d'une autre fenêtre : la modale périmée est fermée.
        ui.extension_pending = Some(package.manifest.clone());
        ui.extension_pending_catalog = Some(PendingCatalogConsent {
            sha256: package.sha256,
            updating_from: Some("0.1.0".into()),
        });
        ui.extension_status = None;
        sync_window(&mut ui, false, &reg);
        assert!(ui.extension_pending.is_none() && ui.extension_pending_catalog.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Conflit local"));
    }

    #[test]
    fn legacy_storage_is_recognized_only_when_identical_to_the_verified_package() {
        let d = tmpdir("legacy-provenance");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let package = wiki_package();

        // Ancien format : aucun champ de provenance dans le fichier.
        let legacy = serde_json::json!([{ "manifest": package.manifest, "enabled": false }]);
        assert!(!legacy.to_string().contains("catalog_sha256"));
        let path = d.join("profile").join("extensions").join("installed.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let reg = ExtensionRegistry::load(&s);
        assert!(reg.load_status().is_none(), "{:?}", reg.load_status());
        assert_eq!(reg.items().len(), 1);
        assert!(!reg.items()[0].is_from_catalog());
        assert_eq!(status_of(&reg), CatalogItemStatus::Installed);

        // Même identifiant, contenu différent : conflit, pas de reconnaissance.
        let legacy = serde_json::json!([{ "manifest": local_wiki("1.0.0"), "enabled": true }]);
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let reg = ExtensionRegistry::load(&s);
        assert_eq!(
            status_of(&reg),
            CatalogItemStatus::LocalConflict {
                installed_version: "1.0.0".into()
            }
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn catalog_install_records_provenance_and_stays_updatable_when_disabled_after_restart() {
        let d = tmpdir("catalog-provenance");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let package = wiki_package();

        // Installation vérifiée réelle depuis le catalogue intégré.
        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(WIKI_ID.into())
        ));
        assert_eq!(
            ui.extension_pending_catalog,
            Some(PendingCatalogConsent {
                sha256: package.sha256.clone(),
                updating_from: None
            })
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(
            reg.items()[0].catalog_sha256.as_deref(),
            Some(package.sha256.as_str())
        );
        assert_eq!(status_of(&reg), CatalogItemStatus::Installed);

        // Désactivation puis redémarrage : la provenance survit (relue depuis le stockage).
        assert!(act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::Toggle(WIKI_ID.into())
        ));
        let mut reg = ExtensionRegistry::load(&s);
        assert!(!reg.items()[0].enabled);
        assert_eq!(
            reg.items()[0].catalog_sha256.as_deref(),
            Some(package.sha256.as_str())
        );

        // Une version plus récente du catalogue reste éligible et conserve l'état désactivé.
        let mut v2 = package.manifest.clone();
        v2.version = "1.1.0".into();
        let new_sha = "b".repeat(64);
        let newer = catalog_entry(v2.clone(), &new_sha);
        let expected = newer.clone();
        reg.set_test_catalog(vec![newer.clone()], move |_, _| Ok(expected.clone()));
        assert_eq!(
            catalog_status(&newer, reg.items()),
            CatalogItemStatus::UpdateAvailable {
                installed_version: "1.0.0".into()
            }
        );
        let mut ui = UiState::default();
        sync_window(&mut ui, false, &reg);
        assert!(!act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::SelectCatalogInstall(WIKI_ID.into())
        ));
        assert_eq!(
            ui.extension_pending_catalog,
            Some(PendingCatalogConsent {
                sha256: new_sha.clone(),
                updating_from: Some("1.0.0".into())
            })
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert_eq!(reg.items()[0].manifest, v2);
        assert!(!reg.items()[0].enabled);
        assert_eq!(
            reg.items()[0].catalog_sha256.as_deref(),
            Some(new_sha.as_str())
        );
        assert_eq!(s.load_extensions().unwrap(), reg.items());
        let _ = fs::remove_dir_all(&d);
    }

    // ---------- WebExtensions MV3 : cycle de vie ----------

    /// Copie l'exemple MV3 dans `dir/name` et renvoie le chemin de son manifest.json.
    fn mv3_copy(dir: &Path, name: &str) -> PathBuf {
        let sample = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/mv3");
        let target = dir.join(name);
        fs::create_dir_all(&target).unwrap();
        for file in ["manifest.json", "content.js", "content.css"] {
            fs::copy(sample.join(file), target.join(file)).unwrap();
        }
        target.join("manifest.json")
    }

    fn web_add(
        ui: &mut UiState,
        reg: &mut ExtensionRegistry,
        s: &Storage,
        path: &Path,
    ) -> Option<PendingWebExtension> {
        let mut pending = None;
        handle(
            ui,
            false,
            reg,
            s,
            &mut pending,
            || Some(path.to_path_buf()),
            ExtensionAction::Add,
        );
        pending
    }

    fn web_confirm(
        ui: &mut UiState,
        reg: &mut ExtensionRegistry,
        s: &Storage,
        pending: Option<PendingWebExtension>,
    ) -> bool {
        let mut pending = pending;
        handle(
            ui,
            false,
            reg,
            s,
            &mut pending,
            || panic!("aucun sélecteur attendu"),
            ExtensionAction::ConfirmInstall,
        )
    }

    fn package_dirs(profile: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(profile.join("webextensions/packages"))
            .map(|d| {
                d.map(|e| e.unwrap().file_name().into_string().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    fn install_mv3(
        d: &Path,
        s: &Storage,
        reg: &mut ExtensionRegistry,
        ui: &mut UiState,
        name: &str,
    ) -> String {
        let pending = web_add(ui, reg, s, &mv3_copy(d, name));
        let id = pending.as_ref().expect("analyse acceptée").info.id.clone();
        assert!(
            web_confirm(ui, reg, s, pending),
            "{:?}",
            ui.extension_status
        );
        id
    }

    #[test]
    fn webextension_reimport_with_same_name_is_refused_at_inspect_and_confirm() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-reimport");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let old_id = install_mv3(&d, &s, &mut reg, &mut ui, "v1");

        // Même manifeste, content.js modifié : l'identité SHA diffère, mais l'import est refusé.
        let v2 = mv3_copy(&d, "v2");
        fs::write(v2.with_file_name("content.js"), "// v2").unwrap();
        let mut private_probe = UiState::default();
        let pending = web_add(&mut private_probe, &mut reg, &s, &v2);
        assert!(pending.is_none() && private_probe.webextension_pending.is_none());
        let status = private_probe.extension_status.clone().unwrap();
        assert!(
            status.contains("Retirez d'abord l'ancienne version"),
            "{status}"
        );
        assert!(status.contains("Exemple Imagine MV3"), "{status}");
        assert_eq!(reg.web.items.len(), 1);
        assert_eq!(package_dirs(&profile), std::slice::from_ref(&old_id));

        // Nom nettoyé et sans casse : « exemple   IMAGINE mv3 » est le même nom.
        let v3 = mv3_copy(&d, "v3");
        let text = fs::read_to_string(&v3)
            .unwrap()
            .replace("Exemple Imagine MV3", "exemple   IMAGINE mv3");
        fs::write(&v3, text).unwrap();
        assert!(web_add(&mut ui, &mut reg, &s, &v3).is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Retirez d'abord"));

        // Après retrait explicite de l'ancienne version, le nouvel import est accepté.
        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove(old_id.clone()),
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert!(package_dirs(&profile).is_empty());
        let pending = web_add(&mut ui, &mut reg, &s, &v2);
        let new_id = pending.as_ref().unwrap().info.id.clone();
        assert_ne!(new_id, old_id);
        assert!(web_confirm(&mut ui, &mut reg, &s, pending));
        assert_eq!(s.load_webextensions().unwrap().len(), 1);
        assert_eq!(package_dirs(&profile), [new_id]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn stale_webextension_confirmation_is_refused_when_another_window_installed_first() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-stale");
        let s = Storage::open_at(&d.join("profile")).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let (mut a, mut b) = (UiState::default(), UiState::default());
        let v1 = mv3_copy(&d, "v1");
        let v2 = mv3_copy(&d, "v2");
        fs::write(v2.with_file_name("content.js"), "// v2").unwrap();
        // Deux fenêtres analysent deux versions avant toute installation.
        let pending_a = web_add(&mut a, &mut reg, &s, &v1);
        let pending_b = web_add(&mut b, &mut reg, &s, &v2);
        assert!(pending_a.is_some() && pending_b.is_some());
        assert!(web_confirm(&mut a, &mut reg, &s, pending_a));
        // Confirmation périmée côté B : refusée par le contrôle de resynchronisation...
        sync_window(&mut b, false, &reg);
        assert!(b.webextension_pending.is_none());
        assert!(b
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Retirez d'abord"));
        // ... et, même sans resynchronisation, par la confirmation elle-même.
        assert!(!web_confirm(&mut b, &mut reg, &s, pending_b));
        assert!(b
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Retirez d'abord"));
        assert_eq!(s.load_webextensions().unwrap().len(), 1);
        assert_eq!(package_dirs(&d.join("profile")).len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn existing_duplicate_names_do_not_block_the_profile() {
        let d = tmpdir("web-dups");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let item = |id: char, enabled| imagine_core::webextensions::WebExtension {
            id: id.to_string().repeat(64),
            name: "Doublon".into(),
            version: "1.0.0".into(),
            description: String::new(),
            origins: vec!["https://example.org".into()],
            enabled,
        };
        s.save_webextensions(&[item('a', false), item('b', false)])
            .unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        assert_eq!(reg.web.items.len(), 2);
        assert!(reg.web_status().is_none());
        // Retrait sans copie gérée : réussi, sans avertissement.
        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove("a".repeat(64)),
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert!(!ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Avertissement"));
        assert_eq!(s.load_webextensions().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn read_only_n1_and_n2_registries_are_independent() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-readonly");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let n1 = profile.join("extensions/installed.json");
        let n2 = profile.join("webextensions/installed.json");
        fs::create_dir_all(n1.parent().unwrap()).unwrap();
        fs::create_dir_all(n2.parent().unwrap()).unwrap();

        // N1 illisible : le choix et l'import manifest.json restent possibles.
        fs::write(&n1, "{oops").unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        assert!(reg.load_status().is_some() && reg.web.writable().is_ok());
        let mut ui = UiState::default();
        let pending = web_add(&mut ui, &mut reg, &s, &mv3_copy(&d, "n1"));
        assert!(pending.is_some(), "{:?}", ui.extension_status);
        assert!(web_confirm(&mut ui, &mut reg, &s, pending));
        assert_eq!(s.load_webextensions().unwrap().len(), 1);
        // Un import .imagine-ext reste refusé tant que N1 est illisible.
        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", None, None)),
        );
        assert!(ui.extension_pending.is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .starts_with("Impossible de charger"));
        assert_eq!(fs::read_to_string(&n1).unwrap(), "{oops");
        assert!(!n1.with_file_name("installed.json.illisible").exists());

        // N2 illisible, N1 sain : l'import .imagine-ext fonctionne, pas le manifest.json.
        fs::remove_file(&n1).unwrap();
        fs::write(&n2, "{pas du json").unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        assert!(reg.load_status().is_none() && reg.web.writable().is_err());
        let mut ui = UiState::default();
        add(
            &mut ui,
            &mut reg,
            &s,
            &write_manifest(&d, &manifest("yt-zen", None, None)),
        );
        assert!(ui.extension_pending.is_some(), "{:?}", ui.extension_status);
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmInstall));
        assert!(web_add(&mut ui, &mut reg, &s, &mv3_copy(&d, "n2")).is_none());
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("lecture seule"));
        assert_eq!(fs::read_to_string(&n2).unwrap(), "{pas du json");
        assert!(!n2.with_file_name("installed.json.illisible").exists());

        // Les deux illisibles : aucun sélecteur ouvert, rien n'est réécrit.
        fs::write(&n1, "{oops").unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        act(&mut ui, &mut reg, &s, ExtensionAction::Add);
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("lecture seule"));
        assert_eq!(fs::read_to_string(&n1).unwrap(), "{oops");
        assert_eq!(fs::read_to_string(&n2).unwrap(), "{pas du json");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn confirmed_removal_deletes_only_the_managed_copy_of_that_package() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-remove");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let first = install_mv3(&d, &s, &mut reg, &mut ui, "one");
        let source = d.join("one");
        // Second paquet d'un autre nom.
        let two = mv3_copy(&d, "two");
        let text = fs::read_to_string(&two)
            .unwrap()
            .replace("Exemple Imagine MV3", "Autre extension");
        fs::write(&two, text).unwrap();
        let pending = web_add(&mut ui, &mut reg, &s, &two);
        let second = pending.as_ref().unwrap().info.id.clone();
        assert!(web_confirm(&mut ui, &mut reg, &s, pending));
        assert_eq!(package_dirs(&profile).len(), 2);

        // Demande seule : rien n'est supprimé ; annulation : idem.
        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove(first.clone()),
        );
        act(&mut ui, &mut reg, &s, ExtensionAction::CancelRemove);
        assert_eq!(package_dirs(&profile).len(), 2);

        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove(first.clone()),
        );
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert!(!ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Avertissement"));
        assert_eq!(package_dirs(&profile), std::slice::from_ref(&second));
        assert!(source.join("content.js").is_file() && source.join("manifest.json").is_file());
        assert_eq!(s.load_webextensions().unwrap().len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn removal_with_altered_package_keeps_it_and_warns_without_undoing_the_removal() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-remove-altered");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let id = install_mv3(&d, &s, &mut reg, &mut ui, "one");
        let managed = profile.join("webextensions/packages").join(&id);
        let mut perms = fs::metadata(managed.join("content.js"))
            .unwrap()
            .permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(managed.join("content.js"), perms).unwrap();
        fs::write(managed.join("content.js"), "// altéré").unwrap();
        act(&mut ui, &mut reg, &s, ExtensionAction::RequestRemove(id));
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        let status = ui.extension_status.clone().unwrap();
        assert!(
            status.contains("Avertissement") && status.contains("n'a pas été supprimée"),
            "{status}"
        );
        assert!(s.load_webextensions().unwrap().is_empty() && reg.web.items.is_empty());
        assert!(
            managed.join("content.js").is_file(),
            "copie altérée conservée"
        );
        assert!(d.join("one/content.js").is_file());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn failed_save_keeps_extension_and_deletes_nothing() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-remove-save-fail");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let id = install_mv3(&d, &s, &mut reg, &mut ui, "one");
        // Un dossier à la place de installed.json rend l'écriture atomique impossible.
        let state = profile.join("webextensions/installed.json");
        fs::remove_file(&state).unwrap();
        fs::create_dir(&state).unwrap();
        act(
            &mut ui,
            &mut reg,
            &s,
            ExtensionAction::RequestRemove(id.clone()),
        );
        assert!(!act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert_eq!(reg.web.items.len(), 1, "retrait logique non appliqué");
        assert_eq!(package_dirs(&profile), [id]);
        assert!(!ui.extension_status.as_deref().unwrap().contains("retirée"));
        let _ = fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn removal_never_follows_a_link_replacing_the_managed_package() {
        if imagine_engine_webview::webextension_support().is_err() {
            return;
        }
        let d = tmpdir("web-remove-link");
        let profile = d.join("profile");
        let s = Storage::open_at(&profile).unwrap();
        let mut reg = ExtensionRegistry::load(&s);
        let mut ui = UiState::default();
        let id = install_mv3(&d, &s, &mut reg, &mut ui, "one");
        let managed = profile.join("webextensions/packages").join(&id);
        let elsewhere = d.join("elsewhere");
        fs::rename(&managed, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &managed).unwrap();
        act(&mut ui, &mut reg, &s, ExtensionAction::RequestRemove(id));
        assert!(act(&mut ui, &mut reg, &s, ExtensionAction::ConfirmRemove));
        assert!(ui
            .extension_status
            .as_deref()
            .unwrap()
            .contains("Avertissement"));
        assert!(s.load_webextensions().unwrap().is_empty());
        assert!(
            elsewhere.join("content.js").is_file(),
            "cible du lien intacte"
        );
        assert!(fs::symlink_metadata(&managed)
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = fs::remove_dir_all(&d);
    }
}
