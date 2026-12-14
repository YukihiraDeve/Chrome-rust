//! Repli du profil WebView2 normal lorsque ses extensions ne peuvent pas être vérifiées.
//!
//! Règle : aucune navigation dans une vue du profil normal tant que l'inventaire, la purge
//! et la révocation des extensions n'ont pas réussi. Les nouveaux onglets normaux s'ouvrent
//! alors dans un profil de secours séparé, sans extensions ; le profil normal est retenté à
//! chaque nouvel onglet normal et à chaque changement d'extensions.
//! Logique indépendante de COM, testée sur toutes les plateformes.

use std::cell::Cell;
use std::rc::Rc;

use imagine_engine::{EngineError, EngineResult};

/// État partagé du profil normal : non vérifié par défaut (refus par défaut).
#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileTrust(Rc<Cell<bool>>);

impl ProfileTrust {
    pub(crate) fn set_verified(&self, verified: bool) {
        self.0.set(verified);
    }

    /// Les extensions actives du profil normal sont exactement celles vérifiées.
    pub(crate) fn is_verified(&self) -> bool {
        self.0.get()
    }
}

/// Vérification des extensions du profil normal, indépendante de COM.
///
/// Invariant : un succès de [`Self::needs_verification`] (pas de vérification à refaire) ou de
/// [`Self::verify`] implique une confiance vérifiée. Tout échec laisse la confiance refusée et
/// impose une vérification complète (inventaire et purge) à la tentative suivante.
#[derive(Debug, Default)]
pub(crate) struct ProfileCheck {
    trust: ProfileTrust,
    /// Processus navigateur dont le profil a été vérifié pour la dernière fois.
    process: Option<u32>,
    purge_required: bool,
}

impl ProfileCheck {
    pub(crate) fn trust(&self) -> ProfileTrust {
        self.trust.clone()
    }

    /// L'environnement a été créé sans extensions : rien à vérifier.
    pub(crate) fn extensions_unsupported(&mut self) {
        self.trust.set_verified(true);
    }

    /// Profil inaccessible : rien ne prouve l'état des extensions des vues normales.
    pub(crate) fn access_failed(&mut self) {
        self.trust.set_verified(false);
        self.purge_required = true;
    }

    /// Profil de `process` obtenu : faut-il le vérifier (inventaire, purge, révocation) ?
    /// Le processus peut redémarrer après la fermeture du dernier onglet. Le raccourci n'est
    /// pris que si ce même processus a déjà été vérifié avec succès.
    pub(crate) fn needs_verification(&mut self, process: u32) -> bool {
        let same_process = self.process.replace(process) == Some(process);
        if same_process && !self.purge_required && self.trust.is_verified() {
            return false;
        }
        self.purge_required = true;
        true
    }

    /// Vérifie le profil : `purge` (inventaire et retrait des extensions persistées) si elle
    /// est due, puis `revoke` (extensions de la session qui ne sont plus consenties).
    ///
    /// Ces appels pompent les messages Windows : la confiance est refusée pendant toute leur
    /// durée, pour qu'aucune vue normale ne navigue tant qu'une extension à retirer peut rester
    /// active. Elle n'est rétablie qu'après leur succès ; un échec impose une nouvelle purge.
    pub(crate) fn verify<S>(
        &mut self,
        state: &mut S,
        purge: impl FnOnce(&mut S) -> Result<(), String>,
        revoke: impl FnOnce(&mut S) -> Result<(), String>,
    ) -> Result<(), String> {
        self.trust.set_verified(false);
        let purge_due = std::mem::replace(&mut self.purge_required, true);
        if purge_due {
            purge(state)?;
        }
        revoke(state)?;
        self.purge_required = false;
        self.trust.set_verified(true);
        Ok(())
    }
}

/// Une navigation est-elle permise dans une vue ? `trust` n'existe que pour les vues du
/// profil normal ; les vues privées et de secours n'ont jamais d'extensions.
pub(crate) fn navigation_allowed(trust: Option<&ProfileTrust>) -> bool {
    trust.is_none_or(ProfileTrust::is_verified)
}

/// Ouvre une vue du profil normal, ou à défaut une vue de secours.
///
/// - `main` construit la vue normale ; son échec (indépendant des extensions) est propagé.
/// - `attach` vérifie les extensions du profil ; en cas d'échec, la vue normale est détruite
///   avant toute navigation, puis `fallback` construit la vue de secours.
///
/// Renvoie la vue et, en cas de repli, l'erreur des extensions à afficher.
pub(crate) fn open_with_fallback<S, V>(
    state: &mut S,
    main: impl FnOnce(&mut S) -> EngineResult<V>,
    attach: impl FnOnce(&mut S, &V) -> Result<(), String>,
    fallback: impl FnOnce(&mut S) -> EngineResult<V>,
) -> EngineResult<(V, Option<String>)> {
    let view = main(state)?;
    let Err(error) = attach(state, &view) else {
        return Ok((view, None));
    };
    drop(view);
    match fallback(state) {
        Ok(view) => Ok((view, Some(error))),
        Err(e) => Err(EngineError::Other(format!(
            "{error} · profil de secours WebView2 indisponible : {e}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vue factice qui consigne sa destruction.
    struct View<'a> {
        name: &'static str,
        log: &'a std::cell::RefCell<Vec<String>>,
    }

    impl Drop for View<'_> {
        fn drop(&mut self) {
            self.log.borrow_mut().push(format!("drop {}", self.name));
        }
    }

    struct Profile {
        trust: ProfileTrust,
        attach_ok: bool,
    }

    fn open<'a>(
        profile: &mut Profile,
        log: &'a std::cell::RefCell<Vec<String>>,
        fallback_ok: bool,
    ) -> EngineResult<(View<'a>, Option<String>)> {
        open_with_fallback(
            profile,
            |_| {
                log.borrow_mut().push("build main".into());
                Ok(View { name: "main", log })
            },
            |p, _| {
                p.trust.set_verified(p.attach_ok);
                if p.attach_ok {
                    Ok(())
                } else {
                    Err("inventaire impossible".into())
                }
            },
            |_| {
                log.borrow_mut().push("build fallback".into());
                if fallback_ok {
                    Ok(View {
                        name: "fallback",
                        log,
                    })
                } else {
                    Err(EngineError::Other("environnement refusé".into()))
                }
            },
        )
    }

    #[test]
    fn unverified_profile_blocks_main_views_only() {
        let trust = ProfileTrust::default();
        // Refus par défaut tant qu'aucune vérification n'a réussi.
        assert!(!navigation_allowed(Some(&trust)));
        assert!(navigation_allowed(None));
        trust.set_verified(true);
        assert!(navigation_allowed(Some(&trust)));
        // Clone partagé avec les vues vivantes : une révocation ratée les bloque toutes.
        let live_view = trust.clone();
        trust.set_verified(false);
        assert!(!navigation_allowed(Some(&live_view)));
    }

    #[test]
    fn attach_failure_drops_main_view_before_building_the_fallback_then_recovers() {
        let log = std::cell::RefCell::new(Vec::new());
        let mut profile = Profile {
            trust: ProfileTrust::default(),
            attach_ok: false,
        };
        let (view, error) = open(&mut profile, &log, true).unwrap();
        assert_eq!(view.name, "fallback");
        assert_eq!(error.as_deref(), Some("inventaire impossible"));
        assert!(!profile.trust.is_verified());
        // La vue normale non vérifiée est détruite avant la construction du secours.
        assert_eq!(*log.borrow(), ["build main", "drop main", "build fallback"]);
        drop(view);

        // Rétablissement : le nouvel onglet retente le profil normal.
        log.borrow_mut().clear();
        profile.attach_ok = true;
        let (view, error) = open(&mut profile, &log, true).unwrap();
        assert_eq!((view.name, error), ("main", None));
        assert!(profile.trust.is_verified());
        assert_eq!(*log.borrow(), ["build main"]);
    }

    #[test]
    fn both_failures_are_reported_and_no_view_survives() {
        let log = std::cell::RefCell::new(Vec::new());
        let mut profile = Profile {
            trust: ProfileTrust::default(),
            attach_ok: false,
        };
        let Err(EngineError::Other(message)) = open(&mut profile, &log, false) else {
            panic!("échec attendu");
        };
        assert!(
            message.contains("inventaire impossible") && message.contains("environnement refusé")
        );
        assert_eq!(*log.borrow(), ["build main", "drop main", "build fallback"]);
    }

    /// Vérification complète réussie, en consignant les étapes.
    fn verify_ok(check: &mut ProfileCheck, steps: &mut Vec<&'static str>) {
        check
            .verify(
                steps,
                |s| {
                    s.push("purge");
                    Ok(())
                },
                |s| {
                    s.push("revoke");
                    Ok(())
                },
            )
            .unwrap();
    }

    #[test]
    fn profile_access_error_never_yields_the_fast_path_with_refused_trust() {
        let mut check = ProfileCheck::default();
        let trust = check.trust();
        let mut steps = Vec::new();
        assert!(!trust.is_verified(), "refus par défaut");
        assert!(check.needs_verification(7));
        verify_ok(&mut check, &mut steps);
        assert_eq!(steps, ["purge", "revoke"]);
        assert!(trust.is_verified());
        // Même processus déjà vérifié : raccourci, confiance intacte.
        assert!(!check.needs_verification(7));
        assert!(trust.is_verified());

        // Défaut corrigé : une erreur d'accès suivie d'un attach du même processus ne doit
        // pas renvoyer un succès avec une confiance refusée (navigation bloquée à jamais).
        check.access_failed();
        assert!(!trust.is_verified());
        assert!(check.needs_verification(7), "vérification complète refaite");
        steps.clear();
        verify_ok(&mut check, &mut steps);
        assert_eq!(
            steps,
            ["purge", "revoke"],
            "la purge est refaite après l'erreur d'accès"
        );
        assert!(trust.is_verified());

        // Même sans purge due, une confiance refusée interdit le raccourci.
        trust.set_verified(false);
        assert!(check.needs_verification(7));
        // Nouveau processus navigateur : vérification complète.
        verify_ok(&mut check, &mut steps);
        assert!(check.needs_verification(8));
    }

    #[test]
    fn trust_is_refused_during_async_calls_and_restored_only_after_success() {
        let mut check = ProfileCheck::default();
        let trust = check.trust();
        let mut steps = Vec::new();
        verify_ok(&mut check, &mut steps);
        assert!(trust.is_verified());

        // Révocation en cours (pompe de messages) : aucune navigation des vues normales.
        let during = trust.clone();
        let error = check.verify(
            &mut steps,
            |_| panic!("purge non due après un succès"),
            |_| {
                assert!(!during.is_verified());
                Err("révocation refusée".into())
            },
        );
        assert_eq!(error, Err("révocation refusée".to_string()));
        assert!(!trust.is_verified());
        assert!(
            check.needs_verification(1),
            "pas de raccourci après un échec"
        );

        // Échec de l'inventaire : la révocation n'est pas tentée, la purge reste due.
        let error = check.verify(
            &mut steps,
            |_| {
                assert!(!during.is_verified());
                Err("inventaire impossible".into())
            },
            |_| panic!("révocation sans inventaire"),
        );
        assert!(error.is_err() && !trust.is_verified());

        // Récupération : purge puis révocation réussies rétablissent la confiance.
        steps.clear();
        verify_ok(&mut check, &mut steps);
        assert_eq!(steps, ["purge", "revoke"]);
        assert!(trust.is_verified());
        assert!(!check.needs_verification(1));
    }

    #[test]
    fn unsupported_extensions_leave_nothing_to_verify() {
        let mut check = ProfileCheck::default();
        check.extensions_unsupported();
        assert!(navigation_allowed(Some(&check.trust())));
    }

    #[test]
    fn main_build_failure_is_propagated_without_fallback() {
        let result = open_with_fallback(
            &mut (),
            |_| Err::<(), _>(EngineError::Other("build".into())),
            |_, _| panic!("aucune vue à vérifier"),
            |_| panic!("pas de secours pour une erreur sans rapport avec les extensions"),
        );
        assert!(matches!(result, Err(EngineError::Other(e)) if e == "build"));
    }
}
