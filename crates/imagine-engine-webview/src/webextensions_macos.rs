// WebExtensions MV3 de WebKit. Chaque vue normale a sa propre configuration
// mais partage le contrôleur, même si aucune extension n'est encore active.

use std::cell::{Cell, OnceCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use block2::RcBlock;
use imagine_core::webextensions::WebExtension;
use objc2::{available, rc::Retained, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSDictionary, NSError, NSString, NSURL};
use objc2_web_kit::{
    WKWebExtension, WKWebExtensionContext, WKWebExtensionContextPermissionStatus,
    WKWebExtensionController, WKWebExtensionControllerConfiguration, WKWebExtensionMatchPattern,
    WKWebViewConfiguration,
};
use wry::{WebViewBuilder, WebViewBuilderExtMacos};

pub(crate) fn support() -> Result<(), String> {
    if available!(macos = 15.4) {
        Ok(())
    } else {
        Err("Les WebExtensions de WebKit nécessitent macOS 15.4 ou ultérieur.".into())
    }
}

#[derive(Default)]
pub(crate) struct Runtime {
    controller: OnceCell<Retained<WKWebExtensionController>>,
    // L'identifiant est l'empreinte du paquet canonique, manifeste compris.
    active: HashMap<String, Rc<Registration>>,
}

#[derive(Default)]
struct Registration {
    result: OnceCell<Result<Retained<WKWebExtensionContext>, String>>,
    reported: Cell<bool>,
}

impl Runtime {
    fn controller(&self) -> Result<&Retained<WKWebExtensionController>, String> {
        support()?;
        let mtm = MainThreadMarker::new().ok_or("WebKit exige le thread principal")?;
        // SAFETY: ces classes ne sont résolues que sur macOS 15.4+, sur le thread principal.
        Ok(self.controller.get_or_init(|| unsafe {
            let config = WKWebExtensionControllerConfiguration::nonPersistentConfiguration(mtm);
            WKWebExtensionController::initWithConfiguration(
                WKWebExtensionController::alloc(mtm),
                &config,
            )
        }))
    }

    pub(crate) fn configure<'a>(&self, builder: WebViewBuilder<'a>) -> WebViewBuilder<'a> {
        let Ok(controller) = self.controller() else {
            return builder;
        };
        // SAFETY: configuration neuve, associée au contrôleur avant la création de la vue.
        unsafe {
            let config = WKWebViewConfiguration::new(controller.mtm());
            config.setWebExtensionController(Some(controller));
            builder.with_webview_configuration(config)
        }
    }

    pub(crate) fn set(&mut self, packages: &[(WebExtension, PathBuf)]) -> Result<(), String> {
        if packages.is_empty() && self.active.is_empty() {
            return Ok(());
        }
        let controller = self.controller()?.clone();
        let mut errors = Vec::new();
        self.active.retain(|id, entry| {
            let result = entry.result.get();
            if packages.iter().any(|(ext, _)| ext.enabled && ext.id == *id) {
                // Une nouvelle publication peut relancer un chargement en échec.
                return !matches!(result, Some(Err(_)));
            }
            if let Some(Ok(context)) = result {
                // SAFETY: sur le thread principal, révoquer les droits même si le
                // déchargement du contexte par WebKit échoue.
                unsafe {
                    context.setGrantedPermissionMatchPatterns(&NSDictionary::new());
                    if let Err(e) = controller.unloadExtensionContext_error(context) {
                        errors.push(format!("Désactivation WebKit impossible : {e}"));
                    }
                }
            }
            false
        });

        for (ext, path) in packages {
            if !ext.enabled || self.active.contains_key(&ext.id) {
                continue;
            }
            if let Err(e) = ext.validate() {
                errors.push(e);
                continue;
            }
            let Some(url) = NSURL::from_directory_path(path) else {
                errors.push(format!("Dossier invalide pour « {} »", ext.name));
                continue;
            };
            let entry = Rc::new(Registration::default());
            self.active.insert(ext.id.clone(), entry.clone());
            // Seule la table possède l'inscription. Après retrait, même suivi
            // d'une réactivation immédiate, l'ancien callback reste sans effet.
            let weak = Rc::downgrade(&entry);
            let ext = ext.clone();
            let owner = controller.clone();
            let completion =
                RcBlock::new(move |extension: *mut WKWebExtension, error: *mut NSError| {
                    let Some(entry) = weak.upgrade() else { return };
                    // SAFETY: WebKit fournit ces objets pendant le callback sur le thread principal.
                    let result = unsafe {
                        match (extension.as_ref(), error.as_ref()) {
                            (_, Some(error)) => Err(error.to_string()),
                            (Some(extension), None) => load(&owner, extension, &ext),
                            _ => Err("extension introuvable".into()),
                        }
                    };
                    let _ = entry
                        .result
                        .set(result.map_err(|e| format!("WebKit, « {} » : {e}", ext.name)));
                });
            // SAFETY: URL du dossier validé, bloc copié par WebKit jusqu'à complétion.
            unsafe {
                WKWebExtension::extensionWithResourceBaseURL_completionHandler(
                    &url,
                    &completion,
                    controller.mtm(),
                );
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }

    pub(crate) fn take_error(&self) -> Option<String> {
        self.active.values().find_map(|entry| {
            let error = entry.result.get()?.as_ref().err()?;
            (!entry.reported.replace(true)).then(|| error.clone())
        })
    }
}

fn load(
    controller: &WKWebExtensionController,
    extension: &WKWebExtension,
    ext: &WebExtension,
) -> Result<Retained<WKWebExtensionContext>, String> {
    // SAFETY: callback WebKit sur le thread principal. Contexte neuf, droits
    // fixés avant chargement. WebKit applique les chemins et exclusions du
    // manifeste et exécute les content scripts dans son monde isolé par défaut.
    unsafe {
        if let Some(e) = extension.errors().firstObject() {
            return Err(e.to_string());
        }
        let context = WKWebExtensionContext::contextForExtension(extension);
        context.setUniqueIdentifier(&NSString::from_str(&ext.id));
        context.setHasAccessToPrivateData(false);
        for origin in &ext.origins {
            let pattern = WKWebExtensionMatchPattern::matchPatternWithString(
                &NSString::from_str(&format!("{origin}/*")),
                controller.mtm(),
            )
            .ok_or_else(|| format!("origine refusée par WebKit : {origin}"))?;
            context.setPermissionStatus_forMatchPattern(
                WKWebExtensionContextPermissionStatus::GrantedExplicitly,
                &pattern,
            );
        }
        controller
            .loadExtensionContext_error(&context)
            .map_err(|e| e.to_string())?;
        Ok(context)
    }
}
