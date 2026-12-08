use serde::{Deserialize, Serialize};

use crate::types::{EngineKind, Lifecycle, TabId, TabMeta};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
            max_live_webviews: 4,
            throttle_after_ms: 30_000,
            hibernate_after_ms: 600_000,
            min_protect_after_active_ms: 120_000,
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
    let critical = pressure == MemoryPressure::Critical;
    let eligible = |t: &TabMeta| -> bool {
        if Some(t.id) == active_tab || t.engine == EngineKind::Native {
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
    let is_live = |t: &TabMeta| matches!(t.lifecycle, Lifecycle::Live | Lifecycle::Throttled);

    let mut hibernate: Vec<TabId> = Vec::new();

    // 1. Pression OS.
    if pressure != MemoryPressure::Normal && policy.hibernate_on_os_pressure {
        hibernate.extend(tabs.iter().filter(|t| t.engine == EngineKind::WebView && is_live(t) && eligible(t)).map(|t| t.id));
    }

    // 2. Plafond de WebViews vivantes (LRU).
    let live_total = tabs.iter().filter(|t| t.engine == EngineKind::WebView && is_live(t)).count();
    let already = hibernate.len();
    let remaining = live_total.saturating_sub(already);
    if remaining > policy.max_live_webviews {
        let mut cands: Vec<&TabMeta> = tabs
            .iter()
            .filter(|t| t.engine == EngineKind::WebView && is_live(t) && eligible(t) && !hibernate.contains(&t.id))
            .collect();
        cands.sort_by_key(|t| (t.last_active_ms, t.id));
        let excess = remaining - policy.max_live_webviews;
        hibernate.extend(cands.into_iter().take(excess).map(|t| t.id));
    }

    // 3. Seuils temporels.
    let mut throttle: Vec<TabId> = Vec::new();
    for t in tabs {
        if t.engine != EngineKind::WebView || !is_live(t) || !eligible(t) || hibernate.contains(&t.id) {
            continue;
        }
        let idle = now_ms.saturating_sub(t.last_active_ms);
        if idle >= policy.hibernate_after_ms {
            hibernate.push(t.id);
        } else if t.lifecycle == Lifecycle::Live && idle >= policy.throttle_after_ms {
            throttle.push(t.id);
        }
    }

    throttle.into_iter().map(MemoryAction::Throttle).chain(hibernate.into_iter().map(MemoryAction::Hibernate)).collect()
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
        assert_eq!((p.max_live_webviews, p.throttle_after_ms, p.hibernate_after_ms, p.min_protect_after_active_ms), (4, 30_000, 600_000, 120_000));
        assert!(p.hibernate_on_os_pressure);
    }

    #[test]
    fn nothing_when_fresh() {
        let tabs = [tab(1, Lifecycle::Live, NOW - 1000), tab(2, Lifecycle::Live, NOW - 5000)];
        assert!(run(&tabs, Some(1), MemoryPressure::Normal).is_empty());
    }

    #[test]
    fn throttle_after_threshold() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Live, NOW - 200_000)];
        assert_eq!(run(&tabs, Some(1), MemoryPressure::Normal), vec![MemoryAction::Throttle(TabId(2))]);
    }

    #[test]
    fn grace_period_blocks_throttle() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Live, NOW - 60_000)];
        assert!(run(&tabs, Some(1), MemoryPressure::Normal).is_empty());
    }

    #[test]
    fn hibernate_after_threshold() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Throttled, NOW - 700_000), tab(3, Lifecycle::Live, NOW - 700_000)];
        let a = run(&tabs, Some(1), MemoryPressure::Normal);
        assert_eq!(a, vec![MemoryAction::Hibernate(TabId(2)), MemoryAction::Hibernate(TabId(3))]);
    }

    #[test]
    fn throttled_not_rethrottled() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Throttled, NOW - 200_000)];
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
    fn lru_cap() {
        let tabs: Vec<_> = (1..=7).map(|i| tab(i, Lifecycle::Live, NOW - 125_000 + i * 1000)).collect();
        // actif = 7 ; 7 vivantes, plafond 4 → 3 plus anciennes hibernées (aucune idle ≥ throttle ? si : 120s+ → throttle aussi)
        let a = run(&tabs, Some(7), MemoryPressure::Normal);
        let hib: Vec<_> = a.iter().filter_map(|x| if let MemoryAction::Hibernate(t) = x { Some(t.0) } else { None }).collect();
        assert_eq!(hib, vec![1, 2, 3]);
        assert!(a.contains(&MemoryAction::Throttle(TabId(4))));
        assert!(!a.contains(&MemoryAction::Throttle(TabId(1))));
    }

    #[test]
    fn cap_respects_protection() {
        let mut tabs: Vec<_> = (1..=6).map(|i| tab(i, Lifecycle::Live, NOW - 125_000 + i * 1000)).collect();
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
        let tabs = [tab(1, Lifecycle::Live, NOW), pinned, tab(3, Lifecycle::Live, NOW - 200_000), tab(4, Lifecycle::Live, NOW - 10_000)];
        let a = run(&tabs, Some(1), MemoryPressure::Warning);
        assert_eq!(a, vec![MemoryAction::Hibernate(TabId(3))]);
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
        let tabs = [tab(1, Lifecycle::Live, NOW), pinned, audio, dl, cap, tab(6, Lifecycle::Live, NOW - 1000)];
        let a = run(&tabs, Some(1), MemoryPressure::Critical);
        assert_eq!(a, vec![MemoryAction::Hibernate(TabId(2)), MemoryAction::Hibernate(TabId(6))]);
    }

    #[test]
    fn pressure_flag_disabled() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Live, NOW - 200_000)];
        let p = MemoryPolicy { hibernate_on_os_pressure: false, ..Default::default() };
        let a = evaluate_memory_policy(&tabs, Some(TabId(1)), NOW, MemoryPressure::Critical, &p);
        assert_eq!(a, vec![MemoryAction::Throttle(TabId(2))]);
    }

    #[test]
    fn already_hibernated_or_lazy_ignored() {
        let tabs = [tab(1, Lifecycle::Live, NOW), tab(2, Lifecycle::Hibernated, 0), tab(3, Lifecycle::Lazy, 0)];
        assert!(run(&tabs, Some(1), MemoryPressure::Critical).is_empty());
    }
}
