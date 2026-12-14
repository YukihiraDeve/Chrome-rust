//! Le profil WebView2 normal d'Imagine persiste ses extensions décompressées.
//! Les retirer avant la première navigation, puis ne confier au moteur MV3
//! que les paquets vérifiés de cette session. Le profil privé reste séparé.
//! Tant que ce contrôle échoue, `ProfileTrust` bloque la navigation des vues
//! normales et les nouveaux onglets passent par le profil de secours.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, OnceLock};

use imagine_core::webextensions::WebExtension;

use crate::profile_fallback::{ProfileCheck, ProfileTrust};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    CompareBrowserVersions, ICoreWebView2BrowserExtension as Extension,
    ICoreWebView2Profile7 as Profile, ICoreWebView2_13,
};
use webview2_com::{
    wait_with_pump, BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
    ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
};
use windows::core::{w, Interface, BOOL, HSTRING};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

pub(crate) fn support() -> Result<(), String> {
    // L'option doit rester identique pour toutes les vues d'un même dossier.
    static SUPPORT: OnceLock<Result<(), String>> = OnceLock::new();
    SUPPORT
        .get_or_init(|| {
            let version =
                wry::webview_version().map_err(|e| format!("WebView2 inaccessible : {e}"))?;
            let mut order = 0;
            // SAFETY: chaînes UTF-16 terminées et sortie valide pendant l'appel.
            unsafe {
                CompareBrowserVersions(&HSTRING::from(&version), w!("120.0.2210.55"), &mut order)
            }
            .map_err(|e| format!("Version de WebView2 inconnue : {e}"))?;
            if order < 0 {
                return Err(
                    "Les WebExtensions nécessitent WebView2 120.0.2210.55 ou ultérieur.".into(),
                );
            }
            Ok(())
        })
        .clone()
}

#[derive(Default)]
pub(crate) struct Runtime {
    packages: Vec<(WebExtension, PathBuf)>,
    profile: Option<Profile>,
    active: HashMap<String, Extension>,
    error: Cell<Option<String>>,
    check: ProfileCheck,
}

impl Runtime {
    pub(crate) fn configure<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        builder.with_browser_extensions_enabled(support().is_ok())
    }

    pub(crate) fn set(&mut self, packages: &[(WebExtension, PathBuf)]) -> Result<(), String> {
        self.error.take();
        self.packages = packages
            .iter()
            .filter(|(ext, _)| ext.enabled)
            .cloned()
            .collect();
        if !self.packages.is_empty() {
            support()?;
        }
        if let Some(profile) = self.profile.clone() {
            self.apply(&profile)?;
        }
        self.take_error().map_or(Ok(()), Err)
    }

    pub(crate) fn take_error(&self) -> Option<String> {
        self.error.take()
    }

    /// Ajoute une erreur visible, sans écraser celle encore non lue ni la répéter
    /// (restauration de plusieurs onglets dans la même image).
    pub(crate) fn report(&self, error: String) {
        let joined = match self.error.take() {
            Some(previous) if previous.split(" · ").any(|known| known == error) => previous,
            Some(previous) => format!("{previous} · {error}"),
            None => error,
        };
        self.error.set(Some(joined));
    }

    /// État partagé avec les vues normales, qui n'y naviguent que s'il est vérifié.
    pub(crate) fn trust(&self) -> ProfileTrust {
        self.check.trust()
    }

    /// Vérifie les extensions du profil de `view`. `Ok` si et seulement si la confiance du
    /// profil normal est vérifiée au retour (voir `ProfileCheck`).
    pub(crate) fn attach(&mut self, view: &WebView) -> Result<(), String> {
        if support().is_err() {
            // L'environnement a été créé sans extensions.
            self.check.extensions_unsupported();
            return Ok(());
        }
        let (pid, profile) = match profile_of(view) {
            Ok(found) => found,
            Err(e) => {
                // Purge imposée à la prochaine tentative, même pour le même processus.
                self.check.access_failed();
                return Err(e);
            }
        };
        // Les vues partagent le même profil. Conserver le dernier pour retenter la purge
        // dès le prochain changement, même sans création d'une nouvelle vue.
        self.profile = Some(profile.clone());
        if !self.check.needs_verification(pid) {
            return Ok(());
        }
        self.apply(&profile)
    }

    /// Inventaire, purge ou révocation ratés : des extensions non vérifiées peuvent rester
    /// actives dans le profil normal, dont la navigation reste refusée. Les échecs
    /// d'installation de paquets vérifiés, eux, n'activent rien d'inconnu et ne la bloquent pas.
    fn apply(&mut self, profile: &Profile) -> Result<(), String> {
        let packages = &self.packages;
        self.check.verify(
            &mut self.active,
            |active| {
                clear_persisted(profile)?;
                active.clear();
                Ok(())
            },
            |active| revoke_missing(active, packages, revoke),
        )?;
        self.install_packages(profile);
        Ok(())
    }

    fn install_packages(&mut self, profile: &Profile) {
        let mut failures = Vec::new();
        for (ext, path) in &self.packages {
            if self.active.contains_key(&ext.id) {
                continue;
            }
            // La première vue et les redémarrages peuvent survenir longtemps
            // après set(). Relire l'intégralité du paquet juste avant l'ajout.
            match imagine_storage::webextensions::verify_package_dir(path, ext)
                .and_then(|_| install(profile, path))
            {
                Ok(extension) => {
                    // Garder le handle même si le contrôle de l'état échoue :
                    // l'ajout a réussi et la révocation doit rester possible.
                    if let Err(e) = ensure_enabled(&extension) {
                        failures.push(format!("Activation WebView2 de « {} » : {e}", ext.name));
                    }
                    self.active.insert(ext.id.clone(), extension);
                }
                Err(e) => failures.push(format!("WebView2 n'a pas activé « {} » : {e}", ext.name)),
            }
        }
        // Une installation refusée ne doit pas empêcher l'ouverture de l'onglet.
        if !failures.is_empty() {
            self.error.set(Some(failures.join(" · ")));
        }
    }
}

/// Processus navigateur et profil d'une vue vivante.
fn profile_of(view: &WebView) -> Result<(u32, Profile), String> {
    let native = view.webview();
    let mut pid = 0;
    // SAFETY: vue vivante, sur le thread propriétaire de son contrôleur.
    let profile = unsafe {
        native
            .BrowserProcessId(&mut pid)
            .and_then(|_| native.cast::<ICoreWebView2_13>())
            .and_then(|v| v.Profile())
            .and_then(|p| p.cast::<Profile>())
    }
    .map_err(|e| format!("Profil des extensions WebView2 inaccessible : {e}"))?;
    Ok((pid, profile))
}

fn revoke_missing<T>(
    active: &mut HashMap<String, T>,
    packages: &[(WebExtension, PathBuf)],
    remove: impl Fn(&T) -> Result<(), String>,
) -> Result<(), String> {
    let mut failures = Vec::new();
    active.retain(|id, extension| {
        if packages.iter().any(|(ext, _)| ext.enabled && ext.id == *id) {
            return true;
        }
        if let Err(e) = remove(extension) {
            failures.push(e);
            return true;
        }
        false
    });
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join(" · "))
    }
}

fn clear_persisted(profile: &Profile) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |result, list| {
            let _ = tx.send(result.map(|_| list));
            Ok(())
        }));
    let failure = |e| format!("Inventaire des extensions WebView2 impossible : {e}");
    // SAFETY: WebView2 conserve le callback et le rappelle sur le thread de la vue.
    unsafe { profile.GetBrowserExtensions(&handler) }.map_err(failure)?;
    let list = wait_with_pump(rx)
        .map_err(|e| e.to_string())?
        .map_err(failure)?
        .ok_or("Inventaire des extensions WebView2 absent")?;
    let mut count = 0;
    // SAFETY: récupérer les objets sur le thread COM avant toute mutation de la liste.
    let extensions = unsafe {
        list.Count(&mut count).map_err(failure)?;
        (0..count)
            .map(|i| list.GetValueAtIndex(i))
            .collect::<Result<Vec<_>, _>>()
    }
    .map_err(failure)?;
    let errors: Vec<_> = extensions
        .iter()
        .filter_map(|ext| revoke(ext).err())
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(" · "))
    }
}

fn revoke(extension: &Extension) -> Result<(), String> {
    let target = extension.clone();
    // SAFETY: appels et callbacks dans l'appartement COM de la vue. La pompe
    // de messages traite la réponse native avant de poursuivre la navigation.
    let removed = unsafe {
        BrowserExtensionRemoveCompletedHandler::wait_for_async_operation(
            Box::new(move |done| target.Remove(&done).map_err(Into::into)),
            Box::new(|result| result),
        )
    };
    if let Err(e) = removed {
        tracing::warn!("Retrait WebView2 impossible, désactivation de secours : {e}");
        enable(extension, false)?;
    }
    Ok(())
}

fn enable(extension: &Extension, enabled: bool) -> Result<(), String> {
    let target = extension.clone();
    // SAFETY: la référence COM reste vivante pendant l'appel sur le thread de la vue.
    unsafe {
        BrowserExtensionEnableCompletedHandler::wait_for_async_operation(
            Box::new(move |done| target.Enable(enabled, &done).map_err(Into::into)),
            Box::new(|result| result),
        )
    }
    .map_err(|e| format!("Changement d'état d'une extension WebView2 impossible : {e}"))
}

fn install(profile: &Profile, path: &Path) -> Result<Extension, String> {
    let (tx, rx) = mpsc::channel();
    let handler =
        ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, ext| {
            let _ = tx.send(result.map(|_| ext));
            Ok(())
        }));
    // SAFETY: le chemin UTF-16 est copié par WebView2 et le callback retenu.
    unsafe { profile.AddBrowserExtension(&HSTRING::from(path), &handler) }
        .map_err(|e| e.to_string())?;
    wait_with_pump(rx)
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "extension absente".into())
}

fn ensure_enabled(extension: &Extension) -> Result<(), String> {
    let mut enabled = BOOL::default();
    // SAFETY: référence issue du callback sur ce même thread, sortie valide.
    unsafe { extension.IsEnabled(&mut enabled) }.map_err(|e| e.to_string())?;
    if !enabled.as_bool() {
        enable(extension, true)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(id: &str, enabled: bool) -> (WebExtension, PathBuf) {
        let ext = WebExtension {
            id: id.into(),
            name: "Même nom".into(),
            version: "1".into(),
            description: String::new(),
            origins: vec!["https://example.org".into()],
            enabled,
        };
        (ext, PathBuf::from(id))
    }

    #[test]
    fn revoke_by_digest_even_if_names_match_and_retry_failures() {
        let mut active = HashMap::from([
            ("unchanged".into(), 1),
            ("disabled".into(), 2),
            ("removed".into(), 3),
        ]);
        let packages = [package("unchanged", true), package("disabled", false)];
        let result = revoke_missing(&mut active, &packages, |handle| match handle {
            1 => panic!("extension toujours consentie"),
            2 => Err("échec de révocation".into()),
            _ => Ok(()),
        });
        assert!(result.is_err());
        assert!(active.contains_key("disabled"));
        assert!(!active.contains_key("removed"));
        revoke_missing(&mut active, &packages, |_| Ok(())).unwrap();
        assert_eq!(active, HashMap::from([("unchanged".into(), 1)]));
        revoke_missing(&mut active, &[], |_| Ok(())).unwrap();
        assert!(active.is_empty());
    }
}
