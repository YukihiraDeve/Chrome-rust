//! Exécutable sans harnais de tests pour utiliser le vrai thread principal.
//! Ne crée aucune vue, n'ouvre aucune page et n'exécute aucun script.

fn main() {
    #[cfg(target_os = "macos")]
    objc2::rc::autoreleasepool(|_| macos::run());
}

#[cfg(target_os = "macos")]
mod macos {
    use objc2_foundation::{NSDate, NSRunLoop};
    use std::time::{Duration, Instant};

    // Permet d'inspecter l'état natif sans exposer de contrôleur dans l'API.
    include!("../src/webextensions_macos.rs");

    fn wait_for(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "WebKit ne répond pas");
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.01));
        }
    }

    pub fn run() {
        let mut runtime = Runtime::default();
        runtime.set(&[]).unwrap();
        let _builder = runtime.configure(WebViewBuilder::new());
        if let Err(reason) = support() {
            // Compatibilité macOS < 15.4 : aucune classe WebExtension n'est résolue.
            assert!(reason.contains("15.4"), "{reason}");
            assert!(runtime.controller.get().is_none());
            println!("webextensions_macos : IGNORÉ, support WebKit indisponible ({reason})");
            return;
        }
        let controller = runtime.controller.get().unwrap().clone();
        let ext = WebExtension {
            id: "a".repeat(64),
            name: "Exemple Imagine MV3".into(),
            version: "1.0.0".into(),
            description: String::new(),
            origins: vec!["https://example.org".into()],
            enabled: true,
        };
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/extensions/mv3");
        let packages = [(ext, path)];
        // Une extension désactivée n'est jamais chargée.
        let mut disabled = packages.clone();
        disabled[0].0.enabled = false;
        runtime.set(&disabled).unwrap();
        assert!(runtime.take_error().is_none());
        assert!(runtime.active.is_empty());
        runtime.set(&packages).unwrap();
        runtime.set(&[]).unwrap();
        runtime.set(&packages).unwrap();
        runtime.set(&packages).unwrap();

        // SAFETY: ce test s'exécute intégralement sur le thread principal, après
        // vérification de la disponibilité de WebKit et avec des objets retenus.
        unsafe {
            wait_for(|| {
                if let Some(error) = runtime.take_error() {
                    panic!("{error}");
                }
                controller.extensionContexts().count() > 0
            });
            let context = controller.extensionContexts().anyObject().unwrap();
            assert!(context.isLoaded());
            assert!(!context.hasAccessToPrivateData());
            assert_eq!(context.grantedPermissions().count(), 0);
            assert_eq!(context.grantedPermissionMatchPatterns().count(), 1);
            assert_eq!(context.errors().count(), 0);
            for (url, allowed) in [
                ("https://example.org/", true),
                ("https://example.org:9443/", true),
                ("http://example.org/", false),
                ("https://sub.example.org/", false),
                ("https://example.com/", false),
            ] {
                let target = NSURL::URLWithString(&NSString::from_str(url)).unwrap();
                assert_eq!(context.hasAccessToURL(&target), allowed, "{url}");
            }
            runtime.set(&[]).unwrap();
            assert!(!context.isLoaded());
            assert_eq!(context.grantedPermissionMatchPatterns().count(), 0);

            let mut invalid = packages.clone();
            invalid[0].1.push("missing");
            runtime.set(&invalid).unwrap();
            wait_for(|| runtime.take_error().is_some());
            assert!(runtime.take_error().is_none());
            assert_eq!(controller.extensionContexts().count(), 0);
            runtime.set(&packages).unwrap();
            wait_for(|| controller.extensionContexts().count() == 1);
            runtime.set(&[]).unwrap();
            assert_eq!(controller.extensionContexts().count(), 0);
        }
        println!(
            "webextensions_macos : OK, chargement, permissions, retrait et reprise après erreur vérifiés (aucune page ouverte)"
        );
    }
}
