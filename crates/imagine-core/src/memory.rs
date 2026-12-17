use serde::{Deserialize, Serialize};

use crate::types::{EngineKind, Lifecycle, TabId, TabMeta};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryPolicy {
    pub max_live_webviews: usize,
    pub throttle_after_ms: u64,
    pub hibernate_after_ms: u64,
    pub min_protect_after_active_ms: u64,
    pub hibernate_on_os_pressure: bool,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            max_live_webviews: 2,
            throttle_after_ms: 0,
            hibernate_after_ms: 300_000,
            min_protect_after_active_ms: 60_000,
            hibernate_on_os_pressure: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPressure {
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryAction {
    Throttle(TabId),
    Hibernate(TabId),
}

pub fn evaluate_memory_policy(
    tabs: &[TabMeta],
    active_tab: Option<TabId>,
    now_ms: u64,
    pressure: MemoryPressure,
    policy: &MemoryPolicy,
) -> Vec<MemoryAction> {
    evaluate_memory_policy_with_visible(tabs, active_tab.as_slice(), now_ms, pressure, policy)
}

pub fn evaluate_memory_policy_with_visible(
    tabs: &[TabMeta],
    visible_tabs: &[TabId],
    now_ms: u64,
    pressure: MemoryPressure,
    policy: &MemoryPolicy,
) -> Vec<MemoryAction> {
    let critical = pressure == MemoryPressure::Critical;
    let max_live = policy.max_live_webviews.max(visible_tabs.len() + 1);
    // Pages sensibles (paiement, banque, administration, identité…) : aucune décision
    // automatique, pression critique comprise. Calculé une fois par onglet WebView vivant.
    let sensitive: Vec<TabId> = tabs
        .iter()
        .filter(|t| t.engine == EngineKind::WebView && t.is_sensitive_page())
        .map(|t| t.id)
        .collect();
    let eligible_for_hibernate = |t: &TabMeta| -> bool {
        if visible_tabs.contains(&t.id)
            || t.engine == EngineKind::Native
            || t.protection.pip
            || sensitive.contains(&t.id)
        {
            return false;
        }
        let p = &t.protection;
        if critical {
            !(p.audio_playing || p.media_capture || p.downloading)
        } else {
            let idle = now_ms.saturating_sub(t.last_active_ms);
            !p.is_protected() && idle >= policy.min_protect_after_active_ms
        }
    };
    let eligible_for_throttle = |t: &TabMeta| -> bool {
        !visible_tabs.contains(&t.id)
            && !sensitive.contains(&t.id)
            && t.engine == EngineKind::WebView
            && t.lifecycle == Lifecycle::Live
            && !t.protection.audio_playing
            && !t.protection.media_capture
            && !t.protection.downloading
            && !t.protection.pip
            && now_ms.saturating_sub(t.last_active_ms) >= policy.throttle_after_ms
    };
    let is_live = |t: &TabMeta| matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled);

    let mut hibernate: Vec<TabId> = Vec::new();

    // 1. Pression OS.
    if pressure != MemoryPressure::Normal && policy.hibernate_on_os_pressure {
        hibernate.extend(
            tabs.iter()
                .filter(|t| {
                    t.engine == EngineKind::WebView && is_live(t) && eligible_for_hibernate(t)
                })
                .map(|t| t.id),
        );
    }

    // 2. Plafond de WebViews vivantes (LRU).
    let live_total = tabs
        .iter()
        .filter(|t| t.engine == EngineKind::WebView && is_live(t))
        .count();
    let already = hibernate.len();
    let remaining = live_total.saturating_sub(already);
    if remaining > max_live {
        let mut cands: Vec<&TabMeta> = tabs
            .iter()
            .filter(|t| {
                t.engine == EngineKind::WebView
                    && is_live(t)
                    && eligible_for_hibernate(t)
                    && !hibernate.contains(&t.id)
            })
            .collect();
        cands.sort_by_key(|t| (t.last_active_ms, t.id));
        let excess = remaining - max_live;
        hibernate.extend(cands.into_iter().take(excess).map(|t| t.id));
    }

    // 3. Seuils temporels.
    let mut throttle: Vec<TabId> = Vec::new();
    for t in tabs {
        if t.engine != EngineKind::WebView || !is_live(t) || hibernate.contains(&t.id) {
            continue;
        }
        let idle = now_ms.saturating_sub(t.last_active_ms);
        if idle >= policy.hibernate_after_ms && eligible_for_hibernate(t) {
            hibernate.push(t.id);
        } else if eligible_for_throttle(t) {
            throttle.push(t.id);
        }
    }

    throttle
        .into_iter()
        .map(MemoryAction::Throttle)
        .chain(hibernate.into_iter().map(MemoryAction::Hibernate))
        .collect()
}

/// Seuil souple (Windows) : total Imagine + processus web à partir duquel on libère un onglet
/// d'arrière-plan, avant que l'OS ne signale une pression.
pub const SOFT_MEMORY_BUDGET_BYTES: u64 = 1 << 30;
/// Part minimale des processus web dans ce total : en deçà, libérer un onglet ne servirait à rien.
pub const SOFT_MEMORY_MIN_WEB_BYTES: u64 = 256 << 20;
/// Délai laissé à l'OS pour restituer la mémoire d'un onglet libéré avant de réagir de nouveau.
pub const SOFT_MEMORY_SETTLE_MS: u64 = 15_000;

/// Indique si une mesure fraîche (`total_bytes` = Imagine + processus web, sans recouvrement)
/// dépasse le seuil souple.
pub fn soft_memory_budget_exceeded(total_bytes: u64, web_bytes: u64) -> bool {
    web_bytes >= SOFT_MEMORY_MIN_WEB_BYTES && total_bytes >= SOFT_MEMORY_BUDGET_BYTES
}

/// Onglet web à hiberner en priorité quand le seuil souple est dépassé : le moins récemment
/// actif parmi les onglets éligibles. Réutilise les protections de la politique (visible,
/// PiP, audio, capture, téléchargement, formulaire, épinglé, grâce, page sensible) et respecte
/// `hibernate_on_os_pressure`. Aucun effet sous pression critique, déjà traitée ailleurs.
pub fn soft_budget_release_candidate(
    tabs: &[TabMeta],
    visible_tabs: &[TabId],
    now_ms: u64,
    pressure: MemoryPressure,
    policy: &MemoryPolicy,
) -> Option<TabId> {
    if pressure == MemoryPressure::Critical || !policy.hibernate_on_os_pressure {
        return None;
    }
    tabs.iter()
        .filter(|t| {
            t.engine == EngineKind::WebView
                && matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled)
                && !visible_tabs.contains(&t.id)
                && !t.protection.is_protected()
                && now_ms.saturating_sub(t.last_active_ms) >= policy.min_protect_after_active_ms
                && !t.is_sensitive_page()
        })
        .min_by_key(|t| (t.last_active_ms, t.id))
        .map(|t| t.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::TabProtection;

    fn tab(id: u64, lifecycle: Lifecycle, last_active_ms: u64) -> TabMeta {
        TabMeta {
            id: TabId(id),
            title: String::new(),
            url: "https://example.com".into(),
            engine: EngineKind::WebView,
            lifecycle,
            protection: TabProtection::default(),
            scroll_y: 0.0,
            can_go_back: false,
            can_go_forward: false,
            is_loading: false,
            last_active_ms,
            created_at_ms: 0,
            approx_ram_bytes: 0,
            monogram: "E".into(),
            favicon: None,
            snapshot_path: None,
            zoom_factor: 1.0,
        }
    }

    const NOW: u64 = 10_000_000;
    fn run(tabs: &[TabMeta], active: Option<u64>, p: MemoryPressure) -> Vec<MemoryAction> {
        evaluate_memory_policy(tabs, active.map(TabId), NOW, p, &MemoryPolicy::default())
    }

    #[test]
    fn defaults() {
        let p = MemoryPolicy::default();
        assert_eq!(
            (
                p.max_live_webviews,
                p.throttle_after_ms,
                p.hibernate_after_ms,
                p.min_protect_after_active_ms
            ),
            (2, 0, 300_000, 60_000)
        );
        assert!(p.hibernate_on_os_pressure);
    }

    #[test]
    fn fresh_background_tab_is_throttled_immediately() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Live, NOW)];
        assert_eq!(
            run(&tabs, Some(1), MemoryPressure::Normal),
            vec![MemoryAction::Throttle(TabId(2))]
        );
    }

    #[test]
    fn silent_pip_tab_stays_live_under_critical_pressure() {
        let active = tab(1, Lifecycle::Live, NOW);
        let mut pip = tab(2, Lifecycle::Live, NOW);
        pip.protection.pip = true;
        assert!(!pip.protection.audio_playing);
        assert!(run(
            &[active.clone(), pip.clone()],
            Some(1),
            MemoryPressure::Normal
        )
        .is_empty());

        pip.last_active_ms = 0;
        let other = tab(3, Lifecycle::Live, NOW);
        assert_eq!(
            run(&[active, pip, other], Some(1), MemoryPressure::Critical),
            vec![MemoryAction::Hibernate(TabId(3))],
        );
    }

    #[test]
    fn throttle_after_threshold() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Live, NOW - 999),
            tab(3, Lifecycle::Live, NOW - 1000),
        ];
        let p = MemoryPolicy {
            throttle_after_ms: 1000,
            ..Default::default()
        };
        let a = evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Normal, &p);
        assert_eq!(a, vec![MemoryAction::Throttle(TabId(3))]);
    }

    #[test]
    fn grace_period_blocks_hibernation_when_over_cap() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Live, NOW - 1000),
            tab(3, Lifecycle::Live, NOW - 60_000),
        ];
        assert_eq!(
            run(&tabs, Some(1), MemoryPressure::Normal),
            vec![
                MemoryAction::Throttle(TabId(2)),
                MemoryAction::Hibernate(TabId(3))
            ],
        );
    }

    #[test]
    fn grace_period_threshold_before_and_after() {
        let over_cap = |idle: u64, policy: &MemoryPolicy| {
            let tabs = [
                tab(1, Lifecycle::Live, NOW),
                tab(2, Lifecycle::Live, NOW - 1000),
                tab(3, Lifecycle::Live, NOW - idle),
            ];
            evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Normal, policy)
        };
        // Avant : 10 s de grâce suffisaient à libérer l'onglet en excès.
        let legacy = MemoryPolicy {
            hibernate_after_ms: 120_000,
            min_protect_after_active_ms: 10_000,
            ..Default::default()
        };
        assert_eq!(
            over_cap(10_000, &legacy),
            vec![
                MemoryAction::Throttle(TabId(2)),
                MemoryAction::Hibernate(TabId(3))
            ]
        );
        // Après : 60 s de grâce par défaut.
        let current = MemoryPolicy::default();
        assert_eq!(
            over_cap(59_999, &current),
            vec![
                MemoryAction::Throttle(TabId(2)),
                MemoryAction::Throttle(TabId(3))
            ]
        );
        assert_eq!(
            over_cap(60_000, &current),
            vec![
                MemoryAction::Throttle(TabId(2)),
                MemoryAction::Hibernate(TabId(3))
            ]
        );
    }

    #[test]
    fn hibernate_after_threshold_before_and_after() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Throttled, NOW - 120_000),
        ];
        // Avant : 2 min suffisaient. Après : l'onglet reste en veille légère jusqu'à 5 min.
        let legacy = MemoryPolicy {
            hibernate_after_ms: 120_000,
            ..Default::default()
        };
        assert_eq!(
            evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Normal, &legacy),
            vec![MemoryAction::Hibernate(TabId(2))]
        );
        assert!(run(&tabs, Some(1), MemoryPressure::Normal).is_empty());
    }

    #[test]
    fn hibernate_after_threshold() {
        let mut tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Throttled, NOW - 299_999),
        ];
        assert!(run(&tabs, Some(1), MemoryPressure::Normal).is_empty());
        tabs[1].last_active_ms -= 1;
        assert_eq!(
            run(&tabs, Some(1), MemoryPressure::Normal),
            vec![MemoryAction::Hibernate(TabId(2))]
        );
    }

    #[test]
    fn throttled_not_rethrottled() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Throttled, NOW - 100_000),
        ];
        assert!(run(&tabs, Some(1), MemoryPressure::Normal).is_empty());
    }

    #[test]
    fn never_touches_active_or_native() {
        let mut native = tab(2, Lifecycle::Live, 0);
        native.engine = EngineKind::Native;
        let tabs = [tab(1, Lifecycle::Live, 0), native];
        assert!(run(&tabs, Some(1), MemoryPressure::Critical).is_empty());
    }

    #[test]
    fn visible_panes_are_never_hibernated_or_throttled() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Live, 0),
            tab(3, Lifecycle::Live, 0),
        ];
        assert_eq!(
            evaluate_memory_policy_with_visible(
                &tabs,
                &[TabId(1), TabId(2)],
                NOW,
                MemoryPressure::Critical,
                &MemoryPolicy::default(),
            ),
            vec![MemoryAction::Hibernate(TabId(3))],
        );
        let policy = MemoryPolicy {
            hibernate_on_os_pressure: false,
            hibernate_after_ms: u64::MAX,
            ..Default::default()
        };
        assert_eq!(
            evaluate_memory_policy_with_visible(
                &tabs,
                &[TabId(1), TabId(2)],
                NOW,
                MemoryPressure::Critical,
                &policy
            ),
            vec![MemoryAction::Throttle(TabId(3))],
        );
    }

    #[test]
    fn live_cap_reserves_a_slot_beyond_the_visible_panes() {
        let tabs: Vec<_> = (1..=6)
            .map(|id| tab(id, Lifecycle::Live, NOW - 60_000 - id))
            .collect();
        assert_eq!(
            evaluate_memory_policy_with_visible(
                &tabs,
                &[TabId(1), TabId(2), TabId(3), TabId(4)],
                NOW,
                MemoryPressure::Normal,
                &MemoryPolicy::default(),
            ),
            vec![
                MemoryAction::Throttle(TabId(5)),
                MemoryAction::Hibernate(TabId(6))
            ],
        );
    }

    #[test]
    fn lru_cap() {
        let tabs: Vec<_> = (1..=7)
            .map(|i| tab(i, Lifecycle::Live, NOW - 125_000 + i * 1000))
            .collect();
        // Actif = 7. Le plafond de 2 conserve l'onglet 6, le plus récent des onglets d'arrière-plan.
        let a = run(&tabs, Some(7), MemoryPressure::Normal);
        let hib: Vec<_> = a
            .iter()
            .filter_map(|x| {
                if let MemoryAction::Hibernate(t) = x {
                    Some(t.0)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(hib, vec![1, 2, 3, 4, 5]);
        assert!(a.contains(&MemoryAction::Throttle(TabId(6))));
        assert!(!a.contains(&MemoryAction::Throttle(TabId(1))));
    }

    #[test]
    fn cap_respects_protection() {
        let mut tabs: Vec<_> = (1..=6)
            .map(|i| tab(i, Lifecycle::Live, NOW - 125_000 + i * 1000))
            .collect();
        tabs[0].protection.pinned = true;
        let a = run(&tabs, Some(6), MemoryPressure::Normal);
        assert!(!a.contains(&MemoryAction::Hibernate(TabId(1))));
        assert!(a.contains(&MemoryAction::Hibernate(TabId(2))));
        assert!(a.contains(&MemoryAction::Hibernate(TabId(3))));
    }

    #[test]
    fn warning_hibernates_unprotected_only() {
        let mut pinned = tab(2, Lifecycle::Live, NOW - 200_000);
        pinned.protection.pinned = true;
        let mut dirty = tab(5, Lifecycle::Live, NOW - 200_000);
        dirty.protection.form_dirty = true;
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            pinned,
            tab(3, Lifecycle::Live, NOW - 200_000),
            tab(4, Lifecycle::Live, NOW - 1000),
            dirty,
        ];
        let a = run(&tabs, Some(1), MemoryPressure::Warning);
        assert_eq!(
            a,
            vec![
                MemoryAction::Throttle(TabId(2)),
                MemoryAction::Throttle(TabId(4)),
                MemoryAction::Throttle(TabId(5)),
                MemoryAction::Hibernate(TabId(3))
            ],
        );
    }

    #[test]
    fn critical_ignores_grace_and_pinned_but_not_audio() {
        let mut pinned = tab(2, Lifecycle::Live, NOW - 1000);
        pinned.protection.pinned = true;
        let mut audio = tab(3, Lifecycle::Live, NOW - 1000);
        audio.protection.audio_playing = true;
        let mut dl = tab(4, Lifecycle::Live, NOW - 1000);
        dl.protection.downloading = true;
        let mut cap = tab(5, Lifecycle::Live, NOW - 1000);
        cap.protection.media_capture = true;
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            pinned,
            audio,
            dl,
            cap,
            tab(6, Lifecycle::Live, NOW - 1000),
        ];
        let a = run(&tabs, Some(1), MemoryPressure::Critical);
        assert_eq!(
            a,
            vec![
                MemoryAction::Hibernate(TabId(2)),
                MemoryAction::Hibernate(TabId(6))
            ]
        );
    }

    #[test]
    fn pressure_flag_disabled() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Live, NOW - 100_000),
        ];
        let p = MemoryPolicy {
            hibernate_on_os_pressure: false,
            ..Default::default()
        };
        let a = evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Critical, &p);
        assert_eq!(a, vec![MemoryAction::Throttle(TabId(2))]);
    }

    #[test]
    fn already_hibernated_or_lazy_ignored() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Hibernated, 0),
            tab(3, Lifecycle::Lazy, 0),
        ];
        assert!(run(&tabs, Some(1), MemoryPressure::Critical).is_empty());
    }

    #[test]
    fn soft_budget_threshold() {
        let gib = 1u64 << 30;
        assert!(!soft_memory_budget_exceeded(gib - 1, 512 << 20));
        assert!(soft_memory_budget_exceeded(gib, 512 << 20));
        // Part web trop faible (ou mesure absente) : pas de libération.
        assert!(!soft_memory_budget_exceeded(2 * gib, 0));
        assert!(!soft_memory_budget_exceeded(2 * gib, 100 << 20));
    }

    #[test]
    fn soft_budget_releases_least_recently_active_eligible_tab() {
        let mut protected = tab(2, Lifecycle::Live, NOW - 500_000);
        protected.protection.pinned = true;
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            protected,
            tab(3, Lifecycle::Throttled, NOW - 100_000),
            tab(4, Lifecycle::Live, NOW - 200_000),
        ];
        let pick = |visible: &[TabId], p| {
            soft_budget_release_candidate(&tabs, visible, NOW, p, &MemoryPolicy::default())
        };
        assert_eq!(pick(&[TabId(1)], MemoryPressure::Normal), Some(TabId(4)));
        assert_eq!(pick(&[TabId(1)], MemoryPressure::Warning), Some(TabId(4)));
        assert_eq!(pick(&[TabId(1)], MemoryPressure::Critical), None);
        // Un onglet visible (autre fenêtre ou split) n'est jamais choisi.
        assert_eq!(
            pick(&[TabId(1), TabId(4)], MemoryPressure::Normal),
            Some(TabId(3))
        );
    }

    #[test]
    fn soft_budget_two_tabs_one_visible_before_and_after() {
        let tabs = [
            tab(1, Lifecycle::Live, NOW),
            tab(2, Lifecycle::Live, NOW - 60_000),
        ];
        let policy = MemoryPolicy::default();
        // Avant : deux WebViews, sous le plafond, l'arrière-plan est seulement étranglé.
        assert_eq!(
            evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Normal, &policy),
            vec![MemoryAction::Throttle(TabId(2))]
        );
        // Après : au-dessus du seuil souple, cet onglet est libéré.
        assert_eq!(
            soft_budget_release_candidate(&tabs, &[TabId(1)], NOW, MemoryPressure::Normal, &policy),
            Some(TabId(2))
        );
    }

    #[test]
    fn soft_budget_respects_protections_grace_and_policy() {
        let policy = MemoryPolicy::default();
        let base = tab(2, Lifecycle::Live, NOW - 60_000);
        let release = |t: TabMeta, policy: &MemoryPolicy| {
            soft_budget_release_candidate(&[t], &[], NOW, MemoryPressure::Normal, policy)
        };
        assert_eq!(release(base.clone(), &policy), Some(TabId(2)));
        for set in [
            |p: &mut TabProtection| p.audio_playing = true,
            |p: &mut TabProtection| p.media_capture = true,
            |p: &mut TabProtection| p.downloading = true,
            |p: &mut TabProtection| p.form_dirty = true,
            |p: &mut TabProtection| p.pinned = true,
            |p: &mut TabProtection| p.pip = true,
        ] {
            let mut t = base.clone();
            set(&mut t.protection);
            assert_eq!(release(t, &policy), None);
        }
        // Grâce après activité récente (60 s par défaut).
        assert_eq!(release(tab(2, Lifecycle::Live, NOW - 5_000), &policy), None);
        assert_eq!(
            release(tab(2, Lifecycle::Live, NOW - 59_999), &policy),
            None
        );
        // Natif / déjà hibernée.
        let mut native = base.clone();
        native.engine = EngineKind::Native;
        assert_eq!(release(native, &policy), None);
        assert_eq!(release(tab(2, Lifecycle::Hibernated, 0), &policy), None);
        // Hibernation sous pression désactivée.
        let off = MemoryPolicy {
            hibernate_on_os_pressure: false,
            ..MemoryPolicy::default()
        };
        assert_eq!(release(base, &off), None);
    }

    fn at(mut t: TabMeta, url: &str) -> TabMeta {
        t.url = url.into();
        t
    }

    const SENSITIVE_URLS: [&str; 5] = [
        "https://site.test/#/checkout",
        "https://demarches.gouv.fr",
        "https://www.impots.gouv.fr/accueil",
        "https://shop.test/fr/paiement/carte",
        "https://accounts.example.org/ServiceLogin?continue=x",
    ];

    #[test]
    fn sensitive_pages_get_no_automatic_action_even_under_critical_pressure() {
        for url in SENSITIVE_URLS {
            for pressure in [
                MemoryPressure::Normal,
                MemoryPressure::Warning,
                MemoryPressure::Critical,
            ] {
                let tabs = [
                    tab(1, Lifecycle::Live, NOW),
                    at(tab(2, Lifecycle::Live, 0), url),
                    at(tab(3, Lifecycle::Throttled, 0), url),
                    tab(4, Lifecycle::Live, 0),
                ];
                let a = run(&tabs, Some(1), pressure);
                assert!(
                    !a.iter().any(|x| matches!(
                        x,
                        MemoryAction::Throttle(TabId(2 | 3))
                            | MemoryAction::Hibernate(TabId(2 | 3))
                    )),
                    "{url} {pressure:?} -> {a:?}"
                );
            }
        }
    }

    #[test]
    fn sensitive_pages_are_skipped_by_cap_and_soft_budget_and_ordinary_pages_are_not() {
        let sensitive = at(
            tab(2, Lifecycle::Live, NOW - 400_000),
            "https://site.test/#/checkout",
        );
        let ordinary = at(
            tab(3, Lifecycle::Live, NOW - 300_000),
            "https://site.test/#/catalog",
        );
        let tabs = [tab(1, Lifecycle::Live, NOW), sensitive, ordinary];
        // Le plus ancien (sensible) est ignoré : l'onglet ordinaire est choisi.
        assert_eq!(
            soft_budget_release_candidate(
                &tabs,
                &[TabId(1)],
                NOW,
                MemoryPressure::Normal,
                &MemoryPolicy::default()
            ),
            Some(TabId(3))
        );
        assert_eq!(
            soft_budget_release_candidate(
                &tabs[..2],
                &[TabId(1)],
                NOW,
                MemoryPressure::Normal,
                &MemoryPolicy::default()
            ),
            None
        );
        // Plafond de WebViews : seul l'onglet ordinaire est hibernable, l'excès reste toléré.
        let capped = MemoryPolicy {
            max_live_webviews: 1,
            ..Default::default()
        };
        let a = evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Normal, &capped);
        assert!(a.contains(&MemoryAction::Hibernate(TabId(3))));
        assert!(!a.iter().any(|x| matches!(
            x,
            MemoryAction::Hibernate(TabId(2)) | MemoryAction::Throttle(TabId(2))
        )));
    }

    #[test]
    fn ordinary_pages_keep_existing_pressure_behaviour() {
        for url in [
            "https://example.com",
            "https://site.test/#/catalog",
            "https://en.wikipedia.org/wiki/Login",
        ] {
            let tabs = [
                tab(1, Lifecycle::Live, NOW),
                at(tab(2, Lifecycle::Live, 0), url),
            ];
            assert_eq!(
                run(&tabs, Some(1), MemoryPressure::Critical),
                vec![MemoryAction::Hibernate(TabId(2))],
                "{url}"
            );
        }
    }
}
