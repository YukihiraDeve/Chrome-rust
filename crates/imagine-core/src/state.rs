use std::ops::Range;

use serde::{Deserialize, Deserializer, Serialize};

use crate::input::{classify_input, classify_input_with_engine, extract_monogram, InputIntent};
use crate::memory::MemoryPolicy;
use crate::split::equalize_ratios;
use crate::types::{
    default_shortcuts, AccentColor, BookmarksBarMode, ClosedTab, EngineKind, FontSizeSetting,
    InternalPage, LayoutMode, Lifecycle, SafeBrowsingMode, SearchEngineId, Shortcut, SplitEdge,
    SplitGroup, SplitGroupId, SplitLayout, StartupBehavior, TabId, TabMeta, TabProtection,
    ThemeMode,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub layout: LayoutMode,
    #[serde(default)]
    pub compact_tabs_pinned: bool,
    #[serde(default)]
    pub compact_hint_dismissed: bool,
    /// Disposition Classique : la rangée d'onglets se masque et se révèle au bord haut.
    /// Absent des anciens profils : activé.
    #[serde(default = "default_true")]
    pub classic_tabs_autohide: bool,
    pub theme: ThemeMode,
    #[serde(default)]
    pub memory_policy: MemoryPolicy,
    pub google_suggestions_enabled: bool,
    pub adblock_enabled: bool,
    pub search_engine_name: String,
    #[serde(default = "default_true")]
    pub sync_os_keychain: bool,
    #[serde(default)]
    pub accent: AccentColor,
    #[serde(default)]
    pub show_home_button: bool,
    #[serde(default)]
    pub show_downloads_button: bool,
    #[serde(default = "default_true")]
    pub show_bookmarks_bar: bool,
    #[serde(default)]
    pub bookmarks_bar_mode: BookmarksBarMode,
    #[serde(default = "default_true")]
    pub chrome_translucent: bool,
    #[serde(
        default = "default_chrome_opacity",
        deserialize_with = "deserialize_chrome_opacity"
    )]
    pub chrome_opacity: u8,
    #[serde(default = "default_true")]
    pub show_newtab_shortcuts: bool,
    #[serde(default)]
    pub newtab_tinted_bg: bool,
    #[serde(default)]
    pub search_engine: SearchEngineId,
    #[serde(default = "default_true")]
    pub autocomplete_urls: bool,
    #[serde(default)]
    pub font_size: FontSizeSetting,
    #[serde(default = "default_zoom")]
    pub default_zoom: u16,
    #[serde(default = "default_true")]
    pub block_third_party_cookies: bool,
    #[serde(default)]
    pub safe_browsing: SafeBrowsingMode,
    #[serde(default = "default_true")]
    pub always_https: bool,
    #[serde(default)]
    pub do_not_track: bool,
    #[serde(default)]
    pub startup_behavior: StartupBehavior,
    #[serde(default = "default_true")]
    pub onboarding_completed: bool,
    #[serde(default)]
    pub launch_at_login: bool,
    #[serde(default = "default_language")]
    pub language: String,
}

fn default_true() -> bool {
    true
}

fn default_zoom() -> u16 {
    100
}

pub const MIN_CHROME_OPACITY: u8 = 20;
pub const MAX_CHROME_OPACITY: u8 = 100;
pub const DEFAULT_CHROME_OPACITY: u8 = 68;

fn default_chrome_opacity() -> u8 {
    DEFAULT_CHROME_OPACITY
}

fn deserialize_chrome_opacity<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    let opacity = i64::deserialize(deserializer)?;
    Ok(opacity.clamp(i64::from(MIN_CHROME_OPACITY), i64::from(MAX_CHROME_OPACITY)) as u8)
}

fn default_language() -> String {
    "Français (France)".into()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            layout: LayoutMode::Compact,
            compact_tabs_pinned: false,
            compact_hint_dismissed: false,
            classic_tabs_autohide: true,
            theme: ThemeMode::System,
            memory_policy: MemoryPolicy::default(),
            google_suggestions_enabled: true,
            adblock_enabled: true,
            search_engine_name: "Google".to_string(),
            sync_os_keychain: true,
            accent: AccentColor::default(),
            show_home_button: false,
            show_downloads_button: false,
            show_bookmarks_bar: true,
            bookmarks_bar_mode: BookmarksBarMode::default(),
            chrome_translucent: true,
            chrome_opacity: default_chrome_opacity(),
            show_newtab_shortcuts: true,
            newtab_tinted_bg: false,
            search_engine: SearchEngineId::default(),
            autocomplete_urls: true,
            font_size: FontSizeSetting::default(),
            default_zoom: default_zoom(),
            block_third_party_cookies: true,
            safe_browsing: SafeBrowsingMode::default(),
            always_https: true,
            do_not_track: false,
            startup_behavior: StartupBehavior::default(),
            onboarding_completed: true,
            launch_at_login: false,
            language: default_language(),
        }
    }
}

impl AppSettings {
    pub fn reset_appearance_defaults(&mut self) {
        let defaults = Self::default();
        self.theme = defaults.theme;
        self.accent = defaults.accent;
        self.layout = defaults.layout;
        self.compact_tabs_pinned = defaults.compact_tabs_pinned;
        self.classic_tabs_autohide = defaults.classic_tabs_autohide;
        self.show_home_button = defaults.show_home_button;
        self.show_downloads_button = defaults.show_downloads_button;
        self.show_bookmarks_bar = defaults.show_bookmarks_bar;
        self.bookmarks_bar_mode = defaults.bookmarks_bar_mode;
        self.chrome_translucent = defaults.chrome_translucent;
        self.chrome_opacity = defaults.chrome_opacity;
        self.show_newtab_shortcuts = defaults.show_newtab_shortcuts;
        self.newtab_tinted_bg = defaults.newtab_tinted_bg;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserState {
    pub tabs: Vec<TabMeta>,
    pub active_tab: Option<TabId>,
    pub shortcuts: Vec<Shortcut>,
    pub settings: AppSettings,
    pub next_tab_id: u64,
    /// Onglets fermés récemment `(url, title)`, le plus récent en dernier (max 20).
    pub closed_tabs: Vec<ClosedTab>,
    pub split_groups: Vec<SplitGroup>,
    next_split_group_id: u64,
}

impl BrowserState {
    /// État initial : réglages et raccourcis par défaut, un onglet « Nouvel onglet » actif.
    pub fn new_with_defaults(now_ms: u64) -> Self {
        Self::with_id_base(1, now_ms)
    }

    /// Ouvre un premier onglet en commençant l'allocation des identifiants à `base`.
    pub fn with_id_base(base: u64, now_ms: u64) -> Self {
        let mut state = Self::new_empty_with_id_base(base);
        state.open_new_tab(now_ms);
        state
    }

    /// Initialise une fenêtre sans onglet, prête à en accueillir un.
    pub fn new_empty_with_id_base(base: u64) -> Self {
        Self {
            tabs: Vec::new(),
            active_tab: None,
            shortcuts: default_shortcuts(),
            settings: AppSettings::default(),
            next_tab_id: base.max(1),
            closed_tabs: Vec::new(),
            split_groups: Vec::new(),
            next_split_group_id: 1,
        }
    }

    fn alloc_id(&mut self) -> TabId {
        loop {
            let id = TabId(self.next_tab_id);
            self.next_tab_id = self.next_tab_id.wrapping_add(1).max(1);
            if self.tab(id).is_none() {
                return id;
            }
        }
    }

    fn tab_mut(&mut self, id: TabId) -> Option<&mut TabMeta> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn tab(&self, id: TabId) -> Option<&TabMeta> {
        self.tabs.iter().find(|t| t.id == id)
    }

    /// Ouvre et active un onglet « Nouvel onglet » (page interne, moteur Native).
    pub fn open_new_tab(&mut self, now_ms: u64) -> TabId {
        self.insert_tab(InputIntent::Internal(InternalPage::NewTab), now_ms)
    }

    /// Ouvre et active un onglet à partir d'une saisie (URL, recherche ou page interne).
    pub fn open_url_in_new_tab(&mut self, raw: &str, now_ms: u64) -> TabId {
        let intent = classify_input_with_engine(raw, self.settings.search_engine);
        self.insert_tab(intent, now_ms)
    }

    fn insert_tab(&mut self, intent: InputIntent, now_ms: u64) -> TabId {
        let before = self.visible_tabs();
        let id = self.alloc_id();
        let (url, engine, title) = match intent {
            InputIntent::Internal(p) => (
                p.url().to_string(),
                EngineKind::Native,
                internal_title(p).to_string(),
            ),
            InputIntent::DirectUrl(u) => (u, EngineKind::WebView, String::new()),
            InputIntent::Search { url, query } => (url, EngineKind::WebView, query),
        };
        let monogram = extract_monogram(&url, &title);
        self.tabs.push(TabMeta {
            id,
            title,
            is_loading: engine != EngineKind::Native,
            url,
            engine,
            lifecycle: Lifecycle::Live,
            protection: TabProtection::default(),
            scroll_y: 0.0,
            can_go_back: false,
            can_go_forward: false,
            last_active_ms: now_ms,
            created_at_ms: now_ms,
            approx_ram_bytes: 0,
            monogram,
            favicon: None,
            snapshot_path: None,
            zoom_factor: 1.0,
        });
        self.active_tab = Some(id);
        self.touch_left_visibility(&before, now_ms);
        id
    }

    /// Date de sortie du premier plan : les onglets visibles dans `before` qui ne le sont plus
    /// reçoivent `now_ms`. Les onglets déjà cachés gardent leur date.
    fn touch_left_visibility(&mut self, before: &[TabId], now_ms: u64) {
        let after = self.visible_tabs();
        for id in before.iter().filter(|id| !after.contains(id)) {
            if let Some(t) = self.tab_mut(*id) {
                t.last_active_ms = now_ms;
            }
        }
    }

    /// Ferme un onglet. L'actif est remplacé par son voisin ; fermer le dernier ouvre un nouvel onglet.
    pub fn close_tab(&mut self, id: TabId, now_ms: u64) -> bool {
        self.close_tab_with_details(id, now_ms).is_some()
    }

    fn close_tab_with_details(&mut self, id: TabId, now_ms: u64) -> Option<ClosedTab> {
        let closed = self.detach_tab(id, now_ms)?;
        let closed = (closed.url, closed.title);
        if is_reopenable(&closed.0) {
            self.closed_tabs.push(closed.clone());
            if self.closed_tabs.len() > 20 {
                self.closed_tabs.remove(0);
            }
        }
        if self.tabs.is_empty() {
            self.open_new_tab(now_ms);
        }
        Some(closed)
    }

    /// Retire un onglet pour le transférer vers une autre fenêtre.
    pub fn detach_tab(&mut self, id: TabId, now_ms: u64) -> Option<TabMeta> {
        let pos = self.tabs.iter().position(|t| t.id == id)?;
        let before = self.visible_tabs();
        let neighbor_in_group = self.split_membership(id).and_then(|(group, pane)| {
            let panes = &self.split_groups[group].panes;
            panes
                .get(pane + 1)
                .or_else(|| panes[..pane].last())
                .copied()
        });
        self.remove_split_memberships(&[id]);
        let tab = self.tabs.remove(pos);
        if self.active_tab == Some(id) {
            let neighbor = neighbor_in_group.or_else(|| {
                self.tabs
                    .get(pos.min(self.tabs.len().saturating_sub(1)))
                    .map(|t| self.tab_or_group_focus(t.id))
            });
            self.active_tab = None;
            if let Some(neighbor) = neighbor {
                self.activate_tab(neighbor, now_ms);
            }
        }
        self.touch_left_visibility(&before, now_ms);
        Some(tab)
    }

    /// Insère un onglet transféré en conservant son identifiant.
    pub fn adopt_tab(&mut self, meta: TabMeta, index: Option<usize>, activate: bool, now_ms: u64) {
        let id = meta.id;
        if self.tab(id).is_some() {
            return;
        }
        let index = index.map_or(self.tabs.len(), |i| {
            self.split_tab_range(i.min(self.tabs.len())).start
        });
        self.tabs.insert(index, meta);
        if activate || self.active_tab.is_none() {
            self.activate_tab(id, now_ms);
        }
    }

    /// Change la position d'un onglet ou du groupe qui le contient dans la fenêtre.
    pub fn move_tab(&mut self, id: TabId, to_index: usize) -> bool {
        let Some(from_index) = self.tabs.iter().position(|t| t.id == id) else {
            return false;
        };
        let to_index = to_index.min(self.tabs.len().saturating_sub(1));
        let source = self.split_tab_range(from_index);
        if source.contains(&to_index) {
            return false;
        }
        let target = self.split_tab_range(to_index);
        let destination = if to_index < source.start {
            target.start
        } else {
            target.end - source.len()
        };
        let tabs: Vec<_> = self.tabs.drain(source).collect();
        self.tabs.splice(destination..destination, tabs);
        true
    }

    /// Duplique l'onglet `id` juste à côté et l'active.
    pub fn duplicate_tab(&mut self, id: TabId, now_ms: u64) -> Option<TabId> {
        let pos = self.tabs.iter().position(|t| t.id == id)?;
        let before = self.visible_tabs();
        let src = self.tabs[pos].clone();
        let new_id = self.alloc_id();
        let mut copy = src;
        copy.id = new_id;
        copy.protection = TabProtection::default();
        copy.lifecycle = Lifecycle::Live;
        copy.scroll_y = 0.0;
        copy.can_go_back = false;
        copy.can_go_forward = false;
        copy.is_loading = copy.engine != EngineKind::Native;
        copy.last_active_ms = now_ms;
        copy.created_at_ms = now_ms;
        copy.approx_ram_bytes = 0;
        copy.snapshot_path = None;
        self.tabs.insert(self.split_tab_range(pos).end, copy);
        self.active_tab = Some(new_id);
        self.touch_left_visibility(&before, now_ms);
        Some(new_id)
    }

    /// Ferme tous les onglets non épinglés sauf `keep_id` ; renvoie les ids fermés.
    pub fn close_other_tabs(&mut self, keep_id: TabId, now_ms: u64) -> Vec<TabId> {
        if self.tab(keep_id).is_none() {
            return Vec::new();
        }
        let mut closed_ids = Vec::new();
        let mut kept = Vec::new();
        for t in std::mem::take(&mut self.tabs) {
            if t.id == keep_id || t.protection.pinned {
                kept.push(t);
            } else {
                closed_ids.push(t.id);
                if is_reopenable(&t.url) {
                    self.closed_tabs.push((t.url, t.title));
                }
            }
        }
        self.tabs = kept;
        self.remove_split_memberships(&closed_ids);
        let excess = self.closed_tabs.len().saturating_sub(20);
        self.closed_tabs.drain(..excess);
        self.activate_tab(keep_id, now_ms);
        closed_ids
    }

    /// Rouvre le dernier onglet fermé et restaure son titre.
    pub fn reopen_closed_tab(&mut self, now_ms: u64) -> Option<TabId> {
        let (url, title) = self.closed_tabs.pop()?;
        let id = self.open_url_in_new_tab(&url, now_ms);
        if !title.is_empty() {
            if let Some(t) = self.tab_mut(id) {
                t.title = title;
            }
        }
        Some(id)
    }

    fn activate_offset(&mut self, forward: bool, now_ms: u64) -> Option<TabId> {
        let current = self
            .active_tab
            .and_then(|a| self.tabs.iter().position(|t| t.id == a))
            .unwrap_or(0);
        let range = self.split_tab_range(current);
        let next = if forward {
            if range.end < self.tabs.len() {
                range.end
            } else {
                0
            }
        } else {
            range
                .start
                .checked_sub(1)
                .unwrap_or_else(|| self.tabs.len().saturating_sub(1))
        };
        let id = self.tab_or_group_focus(self.tabs.get(next)?.id);
        self.activate_tab(id, now_ms).then_some(id)
    }

    /// Active l'onglet suivant (boucle au début).
    pub fn activate_next_tab(&mut self, now_ms: u64) -> Option<TabId> {
        self.activate_offset(true, now_ms)
    }

    /// Active l'onglet précédent (boucle à la fin).
    pub fn activate_prev_tab(&mut self, now_ms: u64) -> Option<TabId> {
        self.activate_offset(false, now_ms)
    }

    /// Active le dernier onglet.
    pub fn activate_last_tab(&mut self, now_ms: u64) -> Option<TabId> {
        let id = self.tab_or_group_focus(self.tabs.last()?.id);
        self.activate_tab(id, now_ms).then_some(id)
    }

    /// Active un onglet ; un onglet WebView hibernée/throttled repasse `Live`.
    pub fn activate_tab(&mut self, id: TabId, now_ms: u64) -> bool {
        let before = self.visible_tabs();
        let Some(t) = self.tab_mut(id) else {
            return false;
        };
        t.last_active_ms = now_ms;
        if matches!(
            t.lifecycle,
            Lifecycle::Throttled | Lifecycle::Hibernated | Lifecycle::Lazy
        ) {
            t.lifecycle = Lifecycle::Live;
        }
        self.active_tab = Some(id);
        if let Some((group, pane)) = self.split_membership(id) {
            self.split_groups[group].active_pane = pane;
        }
        self.touch_left_visibility(&before, now_ms);
        true
    }

    pub fn split_group_for_tab(&self, tab: TabId) -> Option<&SplitGroup> {
        self.split_membership(tab)
            .map(|(group, _)| &self.split_groups[group])
    }

    pub fn active_split_group(&self) -> Option<&SplitGroup> {
        self.split_group_for_tab(self.active_tab?)
    }

    pub fn visible_tabs(&self) -> Vec<TabId> {
        self.active_split_group().map_or_else(
            || self.active_tab.into_iter().collect(),
            |group| group.panes.clone(),
        )
    }

    pub fn activate_split_pane(&mut self, tab: TabId, now: u64) -> bool {
        self.split_group_for_tab(tab).is_some() && self.activate_tab(tab, now)
    }

    pub fn set_active_split_layout(&mut self, layout: SplitLayout, now: u64) {
        let before = self.visible_tabs();
        self.set_active_split_layout_inner(layout, now);
        self.touch_left_visibility(&before, now);
    }

    fn set_active_split_layout_inner(&mut self, layout: SplitLayout, now: u64) {
        let Some(active) = self.active_tab else {
            return;
        };
        let group = self.split_membership(active).map(|(index, _)| index);
        let mut panes = group.map_or_else(
            || vec![active],
            |index| self.split_groups[index].panes.clone(),
        );
        let anchor = panes[0];
        if layout == SplitLayout::Single {
            if let Some(index) = group {
                self.split_groups.remove(index);
                self.remove_split_pickers(&panes);
                let focus = self
                    .tab(active)
                    .map(|tab| tab.id)
                    .or_else(|| panes.into_iter().find(|&pane| self.tab(pane).is_some()))
                    .or_else(|| self.tabs.first().map(|tab| self.tab_or_group_focus(tab.id)));
                if let Some(focus) = focus {
                    self.activate_tab(focus, now);
                } else {
                    self.open_new_tab(now);
                }
            }
            return;
        }

        let count = layout.pane_count();
        let mut focus = active;
        if count > panes.len() {
            let first_new = panes.len();
            panes.resize_with(count, || {
                self.insert_tab(InputIntent::Internal(InternalPage::SplitPicker), now)
            });
            focus = panes[first_new];
        } else if count < panes.len() {
            if !panes[..count].contains(&active) {
                let active_index = panes.iter().position(|&pane| pane == active).unwrap();
                panes.swap(count - 1, active_index);
            }
            let discarded = panes.split_off(count);
            self.remove_split_pickers(&discarded);
        }
        self.place_split_group(group, layout, panes, anchor, focus, now);
    }

    pub fn split_tabs_together(
        &mut self,
        tabs: &[TabId],
        layout: Option<SplitLayout>,
        now: u64,
    ) -> Option<SplitGroupId> {
        let layout = match (layout, tabs.len()) {
            (None, 2) => SplitLayout::TwoColumns,
            (None, 3) => SplitLayout::ThreeColumns,
            (None, 4) => SplitLayout::GridFour,
            (Some(layout), count) if layout.is_split() && layout.pane_count() == count => layout,
            _ => return None,
        };
        for (index, &tab) in tabs.iter().enumerate() {
            if tabs[..index].contains(&tab) || self.tab(tab).is_none() {
                return None;
            }
        }
        let before = self.visible_tabs();
        let first = self.tabs.iter().position(|tab| tabs.contains(&tab.id))?;
        let anchor = self.tabs[self.split_tab_range(first).start].id;
        let focus = self
            .active_tab
            .filter(|tab| tabs.contains(tab))
            .unwrap_or(tabs[0]);
        self.remove_split_memberships(tabs);
        let group = self.place_split_group(None, layout, tabs.to_vec(), anchor, focus, now);
        self.touch_left_visibility(&before, now);
        Some(group)
    }

    pub fn split_tab_with_active(
        &mut self,
        dragged_or_other: TabId,
        partner: TabId,
        edge: SplitEdge,
        now: u64,
    ) -> Option<SplitGroupId> {
        if dragged_or_other == partner
            || self.tab(dragged_or_other).is_none()
            || self.tab(partner).is_none()
        {
            return None;
        }
        let mut panes = self
            .split_group_for_tab(partner)
            .map_or_else(|| vec![partner], |group| group.panes.clone());
        let layout = match (panes.len(), edge) {
            (1, SplitEdge::Bottom) => SplitLayout::TwoRows,
            (1, _) => SplitLayout::TwoColumns,
            (2, SplitEdge::Bottom) => SplitLayout::OnePlusTwo,
            (2, _) => SplitLayout::ThreeColumns,
            (3, _) => SplitLayout::GridFour,
            _ => return None,
        };
        if panes.contains(&dragged_or_other) {
            return None;
        }
        let anchor = panes[0];
        if edge == SplitEdge::Left {
            panes.insert(0, dragged_or_other);
        } else {
            panes.push(dragged_or_other);
        }
        let focus = self
            .active_tab
            .filter(|tab| panes.contains(tab))
            .unwrap_or(partner);
        let before = self.visible_tabs();
        self.remove_split_memberships(&[dragged_or_other]);
        let group = self.split_membership(partner).map(|(index, _)| index);
        let id = self.place_split_group(group, layout, panes, anchor, focus, now);
        self.touch_left_visibility(&before, now);
        Some(id)
    }

    pub fn replace_split_pane_with_tab(
        &mut self,
        picker_tab: TabId,
        chosen_tab: TabId,
        now: u64,
    ) -> bool {
        if picker_tab == chosen_tab
            || self.tab(chosen_tab).is_none()
            || self.split_group_for_tab(picker_tab).is_none()
            || !self.is_split_picker(picker_tab)
        {
            return false;
        }
        let before = self.visible_tabs();
        self.remove_split_memberships(&[chosen_tab]);
        if let Some((group, pane)) = self.split_membership(picker_tab) {
            self.split_groups[group].panes[pane] = chosen_tab;
        }
        self.place_split_panes(&[chosen_tab], picker_tab);
        self.tabs.retain(|tab| tab.id != picker_tab);
        let activated = self.activate_tab(chosen_tab, now);
        self.touch_left_visibility(&before, now);
        activated
    }

    pub fn swap_split_pane_next(&mut self, tab: TabId) -> bool {
        let Some((group, pane)) = self.split_membership(tab) else {
            return false;
        };
        let group = &mut self.split_groups[group];
        let next = (pane + 1) % group.panes.len();
        let start = self
            .tabs
            .iter()
            .position(|tab| tab.id == group.panes[0])
            .unwrap();
        group.panes.swap(pane, next);
        group.active_pane = match group.active_pane {
            index if index == pane => next,
            index if index == next => pane,
            index => index,
        };
        self.tabs.swap(start + pane, start + next);
        true
    }

    pub fn cycle_active_split_pane(&mut self, delta: isize, now: u64) -> Option<TabId> {
        let group = self.active_split_group()?;
        let count = group.panes.len() as isize;
        let pane = (group.active_pane as isize + delta.rem_euclid(count)) % count;
        let tab = group.panes[pane as usize];
        self.activate_split_pane(tab, now).then_some(tab)
    }

    pub fn detach_split_pane(&mut self, tab: TabId, now: u64) -> bool {
        let Some(group) = self.split_group_for_tab(tab) else {
            return false;
        };
        let last = *group.panes.last().unwrap();
        let before = self.visible_tabs();
        self.remove_split_memberships(&[tab]);
        if tab != last {
            let from = self.tabs.iter().position(|meta| meta.id == tab).unwrap();
            let to = self.tabs.iter().position(|meta| meta.id == last).unwrap();
            let detached = self.tabs.remove(from);
            self.tabs.insert(to, detached);
        }
        if self.active_tab == Some(tab) {
            self.activate_tab(tab, now);
        }
        self.touch_left_visibility(&before, now);
        true
    }

    pub fn close_split_pane(&mut self, tab: TabId, now: u64) -> Option<ClosedTab> {
        self.split_group_for_tab(tab)?;
        self.close_tab_with_details(tab, now)
    }

    pub fn set_split_ratios(&mut self, group_id: SplitGroupId, primary: f32, secondary: f32) {
        if let Some(group) = self
            .split_groups
            .iter_mut()
            .find(|group| group.id == group_id)
        {
            let (default_p, default_s) = equalize_ratios(group.layout);
            let clamp = |ratio: f32, fallback| {
                if ratio.is_nan() {
                    fallback
                } else {
                    ratio.clamp(0.0, 1.0)
                }
            };
            group.primary_ratio = clamp(primary, default_p);
            group.secondary_ratio = clamp(secondary, default_s);
            if group.layout == SplitLayout::ThreeColumns {
                group.secondary_ratio = group.secondary_ratio.max(group.primary_ratio);
            }
        }
    }

    pub fn equalize_split_group(&mut self, group_id: SplitGroupId) {
        if let Some(group) = self
            .split_groups
            .iter_mut()
            .find(|group| group.id == group_id)
        {
            (group.primary_ratio, group.secondary_ratio) = equalize_ratios(group.layout);
        }
    }

    fn split_membership(&self, tab: TabId) -> Option<(usize, usize)> {
        self.split_groups
            .iter()
            .enumerate()
            .find_map(|(group, split)| {
                split
                    .panes
                    .iter()
                    .position(|&pane| pane == tab)
                    .map(|pane| (group, pane))
            })
    }

    fn split_tab_range(&self, index: usize) -> Range<usize> {
        if let Some((group, pane)) = self
            .tabs
            .get(index)
            .and_then(|tab| self.split_membership(tab.id))
        {
            let start = index - pane;
            start..start + self.split_groups[group].panes.len()
        } else {
            index..index + 1
        }
    }

    fn tab_or_group_focus(&self, tab: TabId) -> TabId {
        self.split_group_for_tab(tab)
            .map_or(tab, |group| group.panes[group.active_pane])
    }

    fn is_tab_visible(&self, tab: TabId) -> bool {
        self.active_tab == Some(tab)
            || self
                .active_split_group()
                .is_some_and(|group| group.panes.contains(&tab))
    }

    fn is_split_picker(&self, tab: TabId) -> bool {
        self.tab(tab).is_some_and(|meta| {
            InternalPage::from_url(&meta.url) == Some(InternalPage::SplitPicker)
        })
    }

    fn remove_split_pickers(&mut self, panes: &[TabId]) {
        self.tabs.retain(|tab| {
            !panes.contains(&tab.id)
                || InternalPage::from_url(&tab.url) != Some(InternalPage::SplitPicker)
        });
    }

    fn remove_split_memberships(&mut self, tabs: &[TabId]) {
        self.split_groups.retain_mut(|group| {
            let count = group.panes.len();
            let active_index = group.panes[..group.active_pane]
                .iter()
                .filter(|tab| !tabs.contains(tab))
                .count();
            group.panes.retain(|tab| !tabs.contains(tab));
            if group.panes.len() < 2 {
                return false;
            }
            if group.panes.len() != count {
                group.layout = if group.panes.len() == 3 {
                    SplitLayout::OnePlusTwo
                } else {
                    SplitLayout::TwoColumns
                };
                (group.primary_ratio, group.secondary_ratio) = equalize_ratios(group.layout);
                group.active_pane = active_index.min(group.panes.len() - 1);
            }
            true
        });
    }

    fn place_split_panes(&mut self, panes: &[TabId], anchor: TabId) {
        let mut start = self.tabs.iter().position(|tab| tab.id == anchor).unwrap();
        let mut ordered = Vec::with_capacity(panes.len());
        for pane in panes {
            let position = self.tabs.iter().position(|tab| tab.id == *pane).unwrap();
            if position < start {
                start -= 1;
            }
            ordered.push(self.tabs.remove(position));
        }
        self.tabs.splice(start..start, ordered);
    }

    fn place_split_group(
        &mut self,
        index: Option<usize>,
        layout: SplitLayout,
        panes: Vec<TabId>,
        anchor: TabId,
        focus: TabId,
        now: u64,
    ) -> SplitGroupId {
        self.place_split_panes(&panes, anchor);
        let active_pane = panes.iter().position(|&tab| tab == focus).unwrap();
        let id = if let Some(index) = index {
            let group = &mut self.split_groups[index];
            if group.layout != layout {
                group.layout = layout;
                (group.primary_ratio, group.secondary_ratio) = equalize_ratios(layout);
            }
            group.panes = panes;
            group.active_pane = active_pane;
            group.id
        } else {
            let id = loop {
                let id = SplitGroupId(self.next_split_group_id);
                self.next_split_group_id = self.next_split_group_id.wrapping_add(1).max(1);
                if !self.split_groups.iter().any(|group| group.id == id) {
                    break id;
                }
            };
            let (primary_ratio, secondary_ratio) = equalize_ratios(layout);
            self.split_groups.push(SplitGroup {
                id,
                layout,
                panes,
                primary_ratio,
                secondary_ratio,
                active_pane,
            });
            id
        };
        self.activate_tab(focus, now);
        id
    }

    /// Navigue l'onglet actif selon la saisie ; renvoie l'intention résolue.
    pub fn navigate_active(&mut self, raw: &str, now_ms: u64) -> Option<InputIntent> {
        let id = self.active_tab?;
        let intent = classify_input_with_engine(raw, self.settings.search_engine);
        let (url, engine, title) = match &intent {
            InputIntent::Internal(p) => (
                p.url().to_string(),
                EngineKind::Native,
                internal_title(*p).to_string(),
            ),
            InputIntent::DirectUrl(u) => (u.clone(), EngineKind::WebView, String::new()),
            InputIntent::Search { url, query } => (url.clone(), EngineKind::WebView, query.clone()),
        };
        let monogram = extract_monogram(&url, &title);
        let t = self.tab_mut(id)?;
        if t.favicon.is_some()
            && favicon_origin(&url).is_none_or(|origin| favicon_origin(&t.url) != Some(origin))
        {
            t.favicon = None;
        }
        // On garde Reader si l'onglet l'utilisait déjà et que la cible est externe.
        t.engine = if engine == EngineKind::WebView && t.engine == EngineKind::Reader {
            EngineKind::Reader
        } else {
            engine
        };
        t.is_loading = t.engine != EngineKind::Native;
        t.url = url;
        t.title = title;
        t.monogram = monogram;
        t.scroll_y = 0.0;
        t.lifecycle = Lifecycle::Live;
        t.last_active_ms = now_ms;
        t.snapshot_path = None;
        Some(intent)
    }

    /// Fixe le zoom de l'onglet actif (borné à 0.5..=2.5, arrondi au centième) ; renvoie la valeur appliquée.
    pub fn set_active_zoom(&mut self, factor: f64) -> Option<f64> {
        let id = self.active_tab?;
        let z = if factor.is_finite() {
            (factor.clamp(0.5, 2.5) * 100.0).round() / 100.0
        } else {
            1.0
        };
        self.tab_mut(id)?.zoom_factor = z;
        Some(z)
    }

    /// Ajuste le zoom de l'onglet actif de `delta`.
    pub fn adjust_active_zoom(&mut self, delta: f64) -> Option<f64> {
        let cur = self.active_tab_meta()?.zoom_factor;
        self.set_active_zoom(cur + delta)
    }

    pub fn active_tab_meta(&self) -> Option<&TabMeta> {
        self.active_tab.and_then(|id| self.tab(id))
    }

    pub fn toggle_layout(&mut self) -> LayoutMode {
        self.settings.layout = match self.settings.layout {
            LayoutMode::Vertical => LayoutMode::Compact,
            LayoutMode::Compact | LayoutMode::Horizontal => LayoutMode::Vertical,
        };
        self.settings.layout
    }

    pub fn cycle_theme(&mut self) -> ThemeMode {
        self.settings.theme = match self.settings.theme {
            ThemeMode::System => ThemeMode::Light,
            ThemeMode::Light => ThemeMode::Dark,
            ThemeMode::Dark => ThemeMode::System,
        };
        self.settings.theme
    }

    /// Ajoute un raccourci (URL normalisée via `classify_input`) ; renvoie `None` si la saisie n'est pas une URL.
    pub fn add_shortcut(&mut self, title: &str, raw_url: &str) -> Option<String> {
        let InputIntent::DirectUrl(url) = classify_input(raw_url) else {
            return None;
        };
        if self.shortcuts.iter().any(|s| s.url == url) {
            return None;
        }
        let id = format!("custom-{}", self.next_tab_id_hint());
        let title = if title.trim().is_empty() {
            url.clone()
        } else {
            title.trim().to_string()
        };
        let monogram = extract_monogram(&url, &title);
        self.shortcuts.push(Shortcut {
            id: id.clone(),
            title,
            url,
            monogram,
        });
        Some(id)
    }

    fn next_tab_id_hint(&self) -> usize {
        let mut n = self.shortcuts.len() + 1;
        while self.shortcuts.iter().any(|s| s.id == format!("custom-{n}")) {
            n += 1;
        }
        n
    }

    pub fn remove_shortcut(&mut self, id: &str) -> bool {
        let before = self.shortcuts.len();
        self.shortcuts.retain(|s| s.id != id);
        self.shortcuts.len() != before
    }

    /// Bascule l'épinglage ; renvoie le nouvel état.
    pub fn toggle_pin(&mut self, id: TabId) -> Option<bool> {
        let t = self.tab_mut(id)?;
        t.protection.pinned = !t.protection.pinned;
        Some(t.protection.pinned)
    }

    /// Change le moteur de l'onglet actif (WebView ↔ Reader). Native est réservé aux pages internes.
    pub fn switch_active_engine(&mut self, engine: EngineKind) -> bool {
        let Some(id) = self.active_tab else {
            return false;
        };
        let Some(t) = self.tab_mut(id) else {
            return false;
        };
        let internal = InternalPage::from_url(&t.url).is_some();
        if (engine == EngineKind::Native) != internal {
            return false;
        }
        t.engine = engine;
        t.is_loading = engine != EngineKind::Native;
        t.lifecycle = Lifecycle::Live;
        true
    }

    pub fn mark_tab_throttled(&mut self, id: TabId) -> bool {
        !self.is_tab_visible(id) && self.set_lifecycle(id, Lifecycle::Throttled)
    }

    pub fn mark_tab_hibernated(&mut self, id: TabId) -> bool {
        if self.is_tab_visible(id) {
            return false;
        }
        match self.tab_mut(id) {
            Some(t) if t.engine != EngineKind::Native => {
                t.lifecycle = Lifecycle::Hibernated;
                t.approx_ram_bytes = 0;
                true
            }
            _ => false,
        }
    }

    pub fn mark_tab_live(&mut self, id: TabId) -> bool {
        self.set_lifecycle(id, Lifecycle::Live)
    }

    fn set_lifecycle(&mut self, id: TabId, l: Lifecycle) -> bool {
        match self.tab_mut(id) {
            Some(t) => {
                t.lifecycle = l;
                true
            }
            None => false,
        }
    }
}

fn internal_title(p: InternalPage) -> &'static str {
    match p {
        InternalPage::NewTab => "Nouvel onglet",
        InternalPage::Memory => "Moniteur Mémoire",
        InternalPage::Settings => "Paramètres",
        InternalPage::History => "Historique",
        InternalPage::Bookmarks => "Favoris",
        InternalPage::Passwords => "Mots de passe",
        InternalPage::Downloads => "Téléchargements",
        InternalPage::Import => "Importer",
        InternalPage::Welcome => "Bienvenue",
        InternalPage::SplitPicker => "Nouveau panneau",
        InternalPage::Extensions => "Extensions",
    }
}

fn is_reopenable(url: &str) -> bool {
    !url.is_empty()
        && !matches!(
            InternalPage::from_url(url),
            Some(InternalPage::NewTab | InternalPage::SplitPicker)
        )
}

fn favicon_origin(url: &str) -> Option<url::Origin> {
    let url = url::Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin())
}

#[cfg(test)]
mod split_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_clamps_and_rounds() {
        let mut b = BrowserState::new_with_defaults(0);
        assert_eq!(b.active_tab_meta().unwrap().zoom_factor, 1.0);
        assert_eq!(b.set_active_zoom(1.234), Some(1.23));
        assert_eq!(b.set_active_zoom(9.0), Some(2.5));
        assert_eq!(b.set_active_zoom(0.1), Some(0.5));
        assert_eq!(b.set_active_zoom(1.0), Some(1.0));
        assert_eq!(b.adjust_active_zoom(0.1), Some(1.1));
        assert_eq!(b.adjust_active_zoom(-5.0), Some(0.5));
        b.active_tab = None;
        assert_eq!(b.set_active_zoom(1.5), None);
        assert_eq!(b.adjust_active_zoom(0.1), None);
    }

    #[test]
    fn extensions_page_title_and_url() {
        assert_eq!(internal_title(InternalPage::Extensions), "Extensions");
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("imagine://extensions", 1);
        assert_eq!(s.tab(id).unwrap().title, "Extensions");
        assert_eq!(s.tab(id).unwrap().url, "imagine://extensions");
    }

    #[test]
    fn import_page_title_and_url() {
        assert_eq!(internal_title(InternalPage::Import), "Importer");
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("imagine://import", 1);
        assert_eq!(s.tab(id).unwrap().title, "Importer");
        assert!(AppSettings::default().sync_os_keychain);
    }

    #[test]
    fn duplicate_tab_inserts_next_and_activates() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("https://a.com", 1);
        let _b = s.open_url_in_new_tab("https://b.com", 2);
        let d = s.duplicate_tab(a, 3).unwrap();
        assert_ne!(d, a);
        assert_eq!(s.tabs[2].id, d);
        assert_eq!(s.tab(d).unwrap().url, s.tab(a).unwrap().url);
        assert_eq!(s.active_tab, Some(d));
        assert!(s.duplicate_tab(TabId(999), 4).is_none());
    }

    #[test]
    fn opening_or_duplicating_dates_the_tab_leaving_the_foreground() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("https://a.com", 1_000);
        let hidden = s.open_url_in_new_tab("https://h.com", 2_000);
        let b = s.open_url_in_new_tab("https://b.com", 900_000);
        // `a` a été quitté à 2 000 puis n'a plus bougé : sa date ne change pas.
        assert_eq!(s.tab(a).unwrap().last_active_ms, 2_000);
        // `hidden` (affiché de 2 000 à 900 000) est daté à la sortie.
        assert_eq!(s.tab(hidden).unwrap().last_active_ms, 900_000);
        assert_eq!(s.tab(b).unwrap().last_active_ms, 900_000);
        let d = s.duplicate_tab(b, 1_500_000).unwrap();
        assert_eq!(s.tab(b).unwrap().last_active_ms, 1_500_000);
        assert_eq!(s.tab(d).unwrap().last_active_ms, 1_500_000);
        // Onglet déjà caché : date intacte.
        assert_eq!(s.tab(hidden).unwrap().last_active_ms, 900_000);
        assert_eq!(s.tab(a).unwrap().last_active_ms, 2_000);
    }

    #[test]
    fn activate_tab_dates_the_departing_tab_and_keeps_hidden_dates() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("https://a.com", 100);
        let b = s.open_url_in_new_tab("https://b.com", 200);
        let c = s.open_url_in_new_tab("https://c.com", 300);
        assert!(s.activate_tab(a, 600_000));
        assert_eq!(s.tab(c).unwrap().last_active_ms, 600_000);
        assert_eq!(s.tab(b).unwrap().last_active_ms, 300);
        // Réactiver l'onglet déjà actif ne date personne d'autre.
        assert!(s.activate_tab(a, 700_000));
        assert_eq!(s.tab(c).unwrap().last_active_ms, 600_000);
        assert_eq!(s.tab(b).unwrap().last_active_ms, 300);
    }

    #[test]
    fn foreground_exit_grace_is_measured_from_the_switch_not_the_first_display() {
        use crate::{evaluate_memory_policy, MemoryAction, MemoryPolicy, MemoryPressure};
        let mut s = BrowserState::new_empty_with_id_base(1);
        let a = s.open_url_in_new_tab("https://a.com", 0);
        let b = s.open_url_in_new_tab("https://b.com", 0);
        let c = s.open_url_in_new_tab("https://c.com", 0);
        s.activate_tab(a, 0);

        // `a` reste affiché 10 min, puis on bascule sur `b`.
        let switch = 600_000;
        s.activate_tab(b, switch);
        // Troisième WebView vivante, plus récente : `a` est le seul candidat au dépassement.
        s.tab_mut(c).unwrap().last_active_ms = switch + 1;
        let policy = MemoryPolicy::default();
        let decide = |s: &BrowserState, now, pressure| {
            evaluate_memory_policy(&s.tabs, s.active_tab, now, pressure, &policy)
                .contains(&MemoryAction::Hibernate(a))
        };
        // Dépassement de budget (une seule WebView max) : protégé jusqu'à +59 999 ms.
        let one = MemoryPolicy {
            max_live_webviews: 1,
            ..MemoryPolicy::default()
        };
        let over = |now| {
            evaluate_memory_policy(&s.tabs, s.active_tab, now, MemoryPressure::Normal, &one)
                .contains(&MemoryAction::Hibernate(a))
        };
        assert!(!over(switch + 59_999));
        assert!(over(switch + 60_000));
        // Sans dépassement (c est libérée) : veille normale à 5 min après la sortie.
        assert!(s.mark_tab_hibernated(c));
        assert!(!decide(&s, switch + 299_999, MemoryPressure::Normal));
        assert!(decide(&s, switch + 300_000, MemoryPressure::Normal));
    }

    #[test]
    fn close_other_tabs_keeps_pinned_and_target() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("https://a.com", 1);
        let b = s.open_url_in_new_tab("https://b.com", 2);
        let c = s.open_url_in_new_tab("https://c.com", 3);
        s.tab_mut(c).unwrap().protection.pinned = true;
        let closed = s.close_other_tabs(a, 4);
        assert!(closed.contains(&b) && closed.contains(&TabId(1)));
        assert!(!closed.contains(&a) && !closed.contains(&c));
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active_tab, Some(a));
        assert_eq!(s.closed_tabs.len(), 1);
        assert!(s.close_other_tabs(TabId(999), 5).is_empty());
    }

    #[test]
    fn defaults() {
        let s = BrowserState::new_with_defaults(10);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.active_tab, Some(TabId(1)));
        assert_eq!(s.shortcuts.len(), 4);
        assert_eq!(s.active_tab_meta().unwrap().url, "imagine://newtab");
        assert_eq!(s.active_tab_meta().unwrap().engine, EngineKind::Native);
        assert_eq!(s.settings.search_engine_name, "Google");
        assert_eq!(s.settings.layout, LayoutMode::Compact);
        assert!(!s.settings.compact_tabs_pinned);
        assert!(!s.settings.compact_hint_dismissed);
        assert!(s.settings.classic_tabs_autohide);
        assert_eq!(s.settings.bookmarks_bar_mode, BookmarksBarMode::NewTabOnly);
        assert!(s.settings.chrome_translucent);
        assert_eq!(s.settings.chrome_opacity, DEFAULT_CHROME_OPACITY);
    }

    #[test]
    fn bookmarks_bar_modes_follow_the_active_page() {
        let [new_tab, always, never] = BookmarksBarMode::ALL;
        assert_eq!(BookmarksBarMode::default(), new_tab);
        assert_eq!(new_tab.label(), "Nouvel onglet");
        assert_eq!(always.label(), "Toujours");
        assert_eq!(never.label(), "Masquée");
        assert!(new_tab.is_visible(true));
        assert!(!new_tab.is_visible(false));
        assert!(always.is_visible(true) && always.is_visible(false));
        assert!(!never.is_visible(true) && !never.is_visible(false));
    }

    #[test]
    fn reset_appearance_restores_only_appearance_defaults() {
        let expected = AppSettings {
            compact_hint_dismissed: true,
            search_engine: SearchEngineId::Qwant,
            default_zoom: 110,
            font_size: FontSizeSetting::Large,
            do_not_track: true,
            startup_behavior: StartupBehavior::NewTab,
            language: "English".into(),
            ..AppSettings::default()
        };
        let mut settings = AppSettings {
            theme: ThemeMode::Dark,
            accent: AccentColor::Green,
            layout: LayoutMode::Vertical,
            compact_tabs_pinned: true,
            classic_tabs_autohide: false,
            show_home_button: true,
            show_downloads_button: true,
            show_bookmarks_bar: false,
            bookmarks_bar_mode: BookmarksBarMode::Never,
            chrome_translucent: false,
            chrome_opacity: MIN_CHROME_OPACITY,
            show_newtab_shortcuts: false,
            newtab_tinted_bg: true,
            ..expected.clone()
        };
        settings.reset_appearance_defaults();
        assert_eq!(settings, expected);
    }

    #[test]
    fn navigation_uses_the_configured_search_engine() {
        let mut state = BrowserState::new_with_defaults(0);
        state.settings.search_engine = SearchEngineId::Bing;
        let id = state.open_url_in_new_tab("rust lang", 1);
        assert_eq!(
            state.tab(id).unwrap().url,
            "https://www.bing.com/search?q=rust+lang",
        );

        state.settings.search_engine = SearchEngineId::DuckDuckGo;
        assert_eq!(
            state.navigate_active("rust lang", 2),
            Some(InputIntent::Search {
                query: "rust lang".into(),
                url: "https://duckduckgo.com/?q=rust+lang".into(),
            }),
        );
        assert_eq!(
            state.tab(id).unwrap().url,
            "https://duckduckgo.com/?q=rust+lang",
        );
    }

    #[test]
    fn window_id_bases_seed_both_constructors() {
        let mut first = BrowserState::with_id_base(0, 5);
        let mut second = BrowserState::with_id_base(1000, 6);
        assert_eq!(first.active_tab, Some(TabId(1)));
        assert_eq!(first.open_new_tab(7), TabId(2));
        assert_eq!(second.active_tab, Some(TabId(1000)));
        assert_eq!(second.active_tab_meta().unwrap().last_active_ms, 6);
        assert_eq!(second.open_new_tab(8), TabId(1001));
        assert_eq!(first.settings, second.settings);
        assert_eq!(first.shortcuts, second.shortcuts);

        let mut empty = BrowserState::new_empty_with_id_base(2000);
        assert!(empty.tabs.is_empty());
        assert_eq!(empty.active_tab, None);
        assert_eq!(empty.open_new_tab(9), TabId(2000));
        assert_eq!(
            BrowserState::with_id_base(u64::MAX, 10).active_tab,
            Some(TabId(u64::MAX))
        );
    }

    #[test]
    fn detach_tab_activates_a_neighbor_and_leaves_the_window_empty_at_the_end() {
        let mut s = BrowserState::new_empty_with_id_base(10);
        let left = s.open_url_in_new_tab("https://a.com", 1);
        let middle = s.open_url_in_new_tab("https://b.com", 2);
        let right = s.open_url_in_new_tab("https://c.com", 3);
        s.activate_tab(middle, 4);
        s.tab_mut(right).unwrap().lifecycle = Lifecycle::Hibernated;

        let meta = s.detach_tab(middle, 5).unwrap();
        assert_eq!(meta.id, middle);
        assert_eq!(meta.url, "https://b.com");
        assert_eq!(s.active_tab, Some(right));
        assert_eq!(s.active_tab_meta().unwrap().lifecycle, Lifecycle::Live);
        assert_eq!(s.active_tab_meta().unwrap().last_active_ms, 5);
        assert!(s.detach_tab(middle, 6).is_none());
        assert_eq!(s.detach_tab(right, 7).unwrap().id, right);
        assert_eq!(s.active_tab, Some(left));
        assert_eq!(s.detach_tab(left, 8).unwrap().id, left);
        assert_eq!(s.active_tab, None);
        assert!(s.tabs.is_empty());
        assert!(s.closed_tabs.is_empty());
    }

    #[test]
    fn adopt_tab_preserves_identity_and_activates_only_when_needed() {
        let mut source = BrowserState::with_id_base(100, 1);
        let id = source.open_url_in_new_tab("https://a.com", 2);
        let mut meta = source.detach_tab(id, 3).unwrap();
        meta.lifecycle = Lifecycle::Lazy;
        meta.protection.pinned = true;
        let mut target = BrowserState::with_id_base(200, 1);

        target.adopt_tab(meta.clone(), Some(0), false, 4);
        assert_eq!(target.tabs[0], meta);
        assert_eq!(target.active_tab, Some(TabId(200)));
        target.adopt_tab(meta.clone(), None, true, 5);
        assert_eq!(target.tabs.len(), 2);
        assert_eq!(target.active_tab, Some(TabId(200)));

        let mut empty = BrowserState::new_empty_with_id_base(300);
        empty.adopt_tab(meta, Some(99), false, 6);
        assert_eq!(empty.active_tab, Some(id));
        let active = empty.active_tab_meta().unwrap();
        assert_eq!(active.lifecycle, Lifecycle::Live);
        assert_eq!(active.last_active_ms, 6);
        assert!(active.protection.pinned);

        let native = source.detach_tab(TabId(100), 7).unwrap();
        target.adopt_tab(native, Some(99), true, 8);
        assert_eq!(target.tabs.last().unwrap().id, TabId(100));
        assert_eq!(target.active_tab, Some(TabId(100)));
        assert_eq!(target.active_tab_meta().unwrap().last_active_ms, 8);
        let mut overlapping_base = BrowserState::new_empty_with_id_base(100);
        overlapping_base.adopt_tab(target.detach_tab(id, 9).unwrap(), None, false, 10);
        assert_eq!(overlapping_base.open_new_tab(11), TabId(100));
        assert_eq!(overlapping_base.open_new_tab(12), TabId(102));
    }

    #[test]
    fn move_tab_clamps_the_final_index_and_keeps_the_active_tab() {
        let mut s = BrowserState::with_id_base(1, 0);
        let middle = s.open_new_tab(1);
        let last = s.open_new_tab(2);
        assert!(s.move_tab(TabId(1), usize::MAX));
        assert_eq!(
            s.tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [middle, last, TabId(1)]
        );
        assert!(s.move_tab(last, 0));
        assert_eq!(
            s.tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
            [last, middle, TabId(1)]
        );
        assert_eq!(s.active_tab, Some(last));
        assert!(!s.move_tab(last, 0));
        assert!(!s.move_tab(TabId(999), 1));
    }

    #[test]
    fn open_url_creates_webview_tab() {
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("github.com", 5);
        let t = s.tab(id).unwrap();
        assert_eq!(
            (t.url.as_str(), t.engine, t.monogram.as_str()),
            ("https://github.com", EngineKind::WebView, "G")
        );
        assert_eq!(s.active_tab, Some(id));
        assert_eq!(s.tabs.len(), 2);
    }

    #[test]
    fn close_active_activates_neighbor() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("a.com", 1);
        let b = s.open_url_in_new_tab("b.com", 2);
        assert!(s.close_tab(b, 3));
        assert_eq!(s.active_tab, Some(a));
        assert!(!s.close_tab(b, 3));
    }

    #[test]
    fn close_last_tab_opens_newtab() {
        let mut s = BrowserState::new_with_defaults(0);
        assert!(s.close_tab(TabId(1), 9));
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.active_tab_meta().unwrap().url, "imagine://newtab");
        assert_eq!(s.active_tab, Some(TabId(2)));
    }

    #[test]
    fn activate_wakes_hibernated() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("a.com", 1);
        s.open_url_in_new_tab("b.com", 2);
        assert!(s.mark_tab_hibernated(a));
        assert_eq!(s.tab(a).unwrap().lifecycle, Lifecycle::Hibernated);
        assert!(s.activate_tab(a, 100));
        let t = s.tab(a).unwrap();
        assert_eq!((t.lifecycle, t.last_active_ms), (Lifecycle::Live, 100));
        assert!(!s.activate_tab(TabId(99), 0));
    }

    #[test]
    fn cannot_hibernate_active_or_native() {
        let mut s = BrowserState::new_with_defaults(0);
        assert!(!s.mark_tab_hibernated(TabId(1)));
        let a = s.open_url_in_new_tab("a.com", 1);
        assert!(!s.mark_tab_hibernated(a));
    }

    #[test]
    fn navigate_active_updates_tab() {
        let mut s = BrowserState::new_with_defaults(0);
        let intent = s.navigate_active("rust lang", 7).unwrap();
        assert!(matches!(intent, InputIntent::Search { .. }));
        let t = s.active_tab_meta().unwrap();
        assert_eq!(t.engine, EngineKind::WebView);
        assert!(t
            .url
            .starts_with("https://www.google.com/search?q=rust+lang"));
        assert!(t.is_loading);
        s.navigate_active("imagine://settings", 8);
        assert_eq!(s.active_tab_meta().unwrap().engine, EngineKind::Native);
    }

    #[test]
    fn favicon_is_shared_when_duplicated_and_kept_when_hibernated() {
        let mut s = BrowserState::new_with_defaults(0);
        let original = s.open_url_in_new_tab("https://example.org", 1);
        let tab = s.tab_mut(original).unwrap();
        assert!(tab.favicon.is_none());
        let pixels = std::sync::Arc::<[u8]>::from(vec![255; 4096]);
        tab.favicon = Some(pixels.clone());

        let duplicate = s.duplicate_tab(original, 2).unwrap();
        assert_ne!(original, duplicate);
        assert!(s.mark_tab_hibernated(original));
        for id in [original, duplicate] {
            let favicon = s.tab(id).unwrap().favicon.as_ref().unwrap();
            assert!(std::sync::Arc::ptr_eq(favicon, &pixels));
        }
    }

    #[test]
    fn favicon_is_cleared_when_leaving_the_web_origin() {
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("https://example.org/start", 1);
        let pixels = std::sync::Arc::<[u8]>::from(vec![255; 4096]);
        s.tab_mut(id).unwrap().favicon = Some(pixels.clone());

        s.navigate_active("https://EXAMPLE.org:443/next#section", 2);
        assert!(std::sync::Arc::ptr_eq(
            s.tab(id).unwrap().favicon.as_ref().unwrap(),
            &pixels
        ));
        s.navigate_active("https://example.net", 3);
        assert!(s.tab(id).unwrap().favicon.is_none());

        s.tab_mut(id).unwrap().favicon = Some(pixels);
        s.navigate_active(InternalPage::Settings.url(), 4);
        let tab = s.tab(id).unwrap();
        assert_eq!(tab.engine, EngineKind::Native);
        assert!(tab.favicon.is_none());
    }

    #[test]
    fn favicon_is_omitted_from_serialized_tabs_and_defaults_to_none() {
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("https://example.org", 1);
        let tab = s.tab_mut(id).unwrap();
        let old_format = serde_json::to_value(&*tab).unwrap();
        tab.favicon = Some(vec![255; 4096].into());

        assert!(old_format.get("favicon").is_none());
        assert_eq!(serde_json::to_value(&*tab).unwrap(), old_format);
        let restored: TabMeta = serde_json::from_value(old_format).unwrap();
        assert!(restored.favicon.is_none());
        assert_eq!(restored.url, tab.url);
    }

    #[test]
    fn layout_and_theme_cycle() {
        let mut s = BrowserState::new_with_defaults(0);
        assert_eq!(s.toggle_layout(), LayoutMode::Vertical);
        assert_eq!(s.toggle_layout(), LayoutMode::Compact);
        s.settings.layout = LayoutMode::Horizontal;
        assert_eq!(s.toggle_layout(), LayoutMode::Vertical);
        assert_eq!(s.cycle_theme(), ThemeMode::Light);
        assert_eq!(s.cycle_theme(), ThemeMode::Dark);
        assert_eq!(s.cycle_theme(), ThemeMode::System);
    }

    #[test]
    fn shortcuts_add_remove() {
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.add_shortcut("Rust", "rust-lang.org").unwrap();
        assert_eq!(s.shortcuts.len(), 5);
        assert_eq!(s.shortcuts[4].url, "https://rust-lang.org");
        assert!(s.add_shortcut("Dup", "https://rust-lang.org").is_none());
        assert!(s.add_shortcut("x", "pas une url").is_none());
        assert!(s.remove_shortcut(&id));
        assert!(!s.remove_shortcut(&id));
        assert_eq!(s.shortcuts.len(), 4);
    }

    #[test]
    fn pin_toggle() {
        let mut s = BrowserState::new_with_defaults(0);
        assert_eq!(s.toggle_pin(TabId(1)), Some(true));
        assert!(s.tab(TabId(1)).unwrap().protection.is_protected());
        assert_eq!(s.toggle_pin(TabId(1)), Some(false));
        assert_eq!(s.toggle_pin(TabId(42)), None);
    }

    #[test]
    fn switch_engine_rules() {
        let mut s = BrowserState::new_with_defaults(0);
        assert!(!s.switch_active_engine(EngineKind::Reader)); // page interne
        s.open_url_in_new_tab("a.com", 1);
        assert!(s.switch_active_engine(EngineKind::Reader));
        assert_eq!(s.active_tab_meta().unwrap().engine, EngineKind::Reader);
        assert!(!s.switch_active_engine(EngineKind::Native));
        s.navigate_active("b.com", 2);
        assert_eq!(s.active_tab_meta().unwrap().engine, EngineKind::Reader);
        assert!(s.switch_active_engine(EngineKind::WebView));
    }

    #[test]
    fn lifecycle_marks() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.open_url_in_new_tab("a.com", 1);
        assert!(!s.mark_tab_throttled(a));
        s.open_new_tab(2);
        assert!(s.mark_tab_throttled(a));
        assert_eq!(s.tab(a).unwrap().lifecycle, Lifecycle::Throttled);
        assert!(s.mark_tab_live(a));
        assert_eq!(s.tab(a).unwrap().lifecycle, Lifecycle::Live);
        assert!(!s.mark_tab_live(TabId(77)));
    }

    #[test]
    fn reopen_closed_tab_restores_url_and_title() {
        let mut s = BrowserState::new_with_defaults(0);
        let id = s.open_url_in_new_tab("https://example.com", 1);
        s.tab_mut(id).unwrap().title = "Ex".into();
        s.close_tab(id, 2);
        assert_eq!(s.closed_tabs.len(), 1);
        let n = s.reopen_closed_tab(3).unwrap();
        assert_eq!(s.tab(n).unwrap().title, "Ex");
        assert!(s.tab(n).unwrap().url.contains("example.com"));
        assert!(s.reopen_closed_tab(4).is_none());
    }

    #[test]
    fn newtab_not_stacked_and_stack_capped() {
        let mut s = BrowserState::new_with_defaults(0);
        let first = s.active_tab.unwrap();
        s.close_tab(first, 1);
        assert!(s.closed_tabs.is_empty());
        for i in 0..25 {
            let id = s.open_url_in_new_tab(&format!("https://e{i}.com"), 1);
            s.close_tab(id, 2);
        }
        assert_eq!(s.closed_tabs.len(), 20);
    }

    #[test]
    fn next_prev_last_tab_wrap() {
        let mut s = BrowserState::new_with_defaults(0);
        let a = s.active_tab.unwrap();
        let b = s.open_url_in_new_tab("https://b.com", 1);
        let c = s.open_url_in_new_tab("https://c.com", 1);
        assert_eq!(s.activate_next_tab(2), Some(a));
        assert_eq!(s.activate_prev_tab(2), Some(c));
        assert_eq!(s.activate_prev_tab(2), Some(b));
        assert_eq!(s.activate_last_tab(2), Some(c));
        assert_eq!(s.active_tab, Some(c));
    }
}
