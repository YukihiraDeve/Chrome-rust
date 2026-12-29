//! Onglets vivants (WebView / Reader), synchronisation, événements, gouverneur mémoire, session.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender};
use imagine_core::extensions::InstalledExtension;
use imagine_core::{
    evaluate_memory_policy_with_visible, extract_monogram, soft_budget_release_candidate,
    soft_memory_budget_exceeded, AppSettings, BrowserState, EngineKind, InternalPage, Lifecycle,
    MemoryAction, MemoryPolicy, MemoryPressure, PipCorner, Shortcut, TabId, TabMeta, TabProtection,
    SOFT_MEMORY_SETTLE_MS,
};
use imagine_engine::{
    EngineEvent, EngineResult, NavRequest, PipAction, ReaderDocument, Rect, TabRenderer,
};
use imagine_engine_reader::ReaderTabRenderer;
use imagine_engine_webview::{WebViewHub, WebViewOptions, WebViewTabRenderer};
use imagine_storage::{SavedSession, SavedSplitGroup, SavedTab, Storage};
use imagine_ui::{UiState, DEFAULT_PIP_ASPECT};
use url::Url;
use winit::window::{Window, WindowId};

use crate::shortcuts::WEBVIEW_PIP_SHORTCUT;

#[cfg(target_os = "windows")]
#[path = "web_preferences.rs"]
mod web_preferences;

pub enum LiveTab {
    WebView(WebViewTabRenderer),
    Reader(ReaderTabRenderer),
}

impl LiveTab {
    fn renderer_mut(&mut self) -> &mut dyn TabRenderer {
        match self {
            LiveTab::WebView(w) => w,
            LiveTab::Reader(r) => r,
        }
    }
}

/// Effet de bord applicatif produit par un événement moteur, drainé par `app.rs`.
#[derive(Debug, Clone, PartialEq)]
pub enum TabSideEffect {
    CredentialsSubmitted {
        origin: String,
        username: String,
        password: String,
    },
    DownloadStarted {
        tab: TabId,
        url: String,
        path: String,
    },
    DownloadCompleted {
        tab: TabId,
        url: String,
        path: String,
        success: bool,
    },
    /// L'URL de l'onglet actif a changé (favori / identifiants à rafraîchir).
    ActiveUrlChanged,
    /// L'URL de l'onglet actif a changé sans changer de document (route SPA lue nativement) :
    /// seules les données de page sont à rafraîchir, plein écran et recherche restent intacts.
    ActiveRouteChanged,
    PaneActivated(TabId),
    TabCreated(TabId),
    FullscreenChanged {
        tab: TabId,
        active: bool,
    },
    Pip {
        tab: TabId,
        action: PipAction,
    },
    VideoPresence {
        tab: TabId,
        present: bool,
    },
    TabMediaReset(TabId),
    FindResults {
        current: usize,
        total: usize,
    },
    /// Raccourci clavier capté dans une WebView.
    Shortcut {
        key: String,
        meta: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    /// Clic droit dans un panneau web visible (coordonnées relatives à la WebView).
    ContextMenu {
        tab: TabId,
        x: f32,
        y: f32,
        link_url: Option<String>,
        selection_text: Option<String>,
        image_url: Option<String>,
        is_editable: bool,
        spell_word: Option<String>,
    },
    /// Chargement terminé : permet d'injecter les cookies importés du domaine.
    PageLoadFinished {
        tab: TabId,
        url: String,
    },
    /// État de défilement compact (hystérésis pastille URL).
    ChromeScrollState {
        tab: TabId,
        reading: bool,
    },
}

pub struct TabManager {
    pub pending_effects: Vec<TabSideEffect>,
    live: HashMap<TabId, LiveTab>,
    hub: WebViewHub,
    event_tx: Sender<EngineEvent>,
    event_rx: Receiver<EngineEvent>,
    webview_events: HashMap<TabId, Receiver<EngineEvent>>,
    focused_tabs: HashMap<WindowId, TabId>,
    failed_webviews: HashSet<TabId>,
    /// Extensions du profil normal, appliquées aux vues web non privées.
    extensions: Vec<InstalledExtension>,
    /// Pas de nouvelle libération au seuil souple avant cet instant (mesures encore périmées).
    soft_budget_settle_until_ms: u64,
    /// Doublure de la lecture native d'URL (valeur brute, filtrée comme en production).
    #[cfg(test)]
    test_document_urls: HashMap<TabId, String>,
}

/// Applique les extensions à une vue web vivante du profil normal ; jamais en navigation
/// privée ni dans le profil de secours WebView2, qui reste sans extensions.
fn apply_extensions_to(view: &mut WebViewTabRenderer, items: &[InstalledExtension]) {
    if !view.uses_main_profile() {
        return;
    }
    if let Err(e) = view.apply_extensions(items) {
        tracing::warn!("application des extensions : {e}");
    }
}

/// Efface les deux profils persistants WebView2 (normal puis secours) : chacun est tenté
/// même si l'autre échoue, et chaque échec est remonté avec le profil concerné.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn clear_persistent_profiles<S>(
    state: &mut S,
    main: impl FnOnce(&mut S) -> EngineResult<()>,
    fallback: impl FnOnce(&mut S) -> EngineResult<()>,
) -> EngineResult<()> {
    let main = main(state);
    let fallback = fallback(state);
    let errors: Vec<String> = [("profil normal", main), ("profil de secours", fallback)]
        .into_iter()
        .filter_map(|(profile, result)| result.err().map(|e| format!("{profile} : {e}")))
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(imagine_engine::EngineError::Other(errors.join(" · ")))
    }
}

fn event_tab_id(event: &EngineEvent) -> Option<TabId> {
    match event {
        EngineEvent::UrlChanged { tab, .. }
        | EngineEvent::FaviconChanged { tab, .. }
        | EngineEvent::PaneActivated { tab }
        | EngineEvent::TitleChanged { tab, .. }
        | EngineEvent::LoadStateChanged { tab, .. }
        | EngineEvent::NavigationState { tab, .. }
        | EngineEvent::AudioPlaying { tab, .. }
        | EngineEvent::FullscreenChanged { tab, .. }
        | EngineEvent::FormDirty { tab, .. }
        | EngineEvent::ScrollChanged { tab, .. }
        | EngineEvent::ChromeScrollState { tab, .. }
        | EngineEvent::FindResults { tab, .. }
        | EngineEvent::Crashed { tab, .. }
        | EngineEvent::NewWindowRequested { tab, .. }
        | EngineEvent::SecureNavigationRequested { tab, .. }
        | EngineEvent::CredentialsSubmitted { tab, .. }
        | EngineEvent::DownloadStarted { tab, .. }
        | EngineEvent::DownloadCompleted { tab, .. }
        | EngineEvent::ShortcutPressed { tab, .. }
        | EngineEvent::ContextMenuRequested { tab, .. } => Some(*tab),
        EngineEvent::Pip(_) | EngineEvent::VideoPresenceChanged(_) => None,
    }
}

impl TabManager {
    pub fn new(
        hub: WebViewHub,
        event_tx: Sender<EngineEvent>,
        event_rx: Receiver<EngineEvent>,
    ) -> Self {
        Self {
            pending_effects: Vec::new(),
            live: HashMap::new(),
            hub,
            event_tx,
            event_rx,
            webview_events: HashMap::new(),
            focused_tabs: HashMap::new(),
            failed_webviews: HashSet::new(),
            soft_budget_settle_until_ms: 0,
            extensions: Vec::new(),
            #[cfg(test)]
            test_document_urls: HashMap::new(),
        }
    }

    /// Publie la liste des extensions et l'applique aux vues vivantes concernées.
    /// Sans effet (ni réapplication) si la liste n'a pas changé. Renvoie `true` si elle a changé.
    pub fn set_extensions(&mut self, items: &[InstalledExtension]) -> bool {
        if self.extensions.as_slice() == items {
            return false;
        }
        self.extensions = items.to_vec();
        for tab in self.live.values_mut() {
            if let LiveTab::WebView(view) = tab {
                apply_extensions_to(view, &self.extensions);
            }
        }
        true
    }

    pub fn webview_hub(&mut self) -> &mut WebViewHub {
        &mut self.hub
    }

    pub fn try_event(&self) -> Option<(TabId, EngineEvent)> {
        if let Ok(event) = self.event_rx.try_recv() {
            if let Some(tab) = event_tab_id(&event) {
                return Some((tab, event));
            }
        }
        // Les événements PiP et vidéo ne portent pas d'identifiant. Un canal par WebView
        // conserve aussi l'ordre de ces événements par rapport aux navigations du même onglet.
        self.webview_events
            .iter()
            .find_map(|(&tab, rx)| rx.try_recv().ok().map(|event| (tab, event)))
    }

    /// Retire le focus mémorisé pour `window_id` afin que la prochaine synchro rende le focus.
    pub fn invalidate_focus(&mut self, window_id: WindowId) {
        self.focused_tabs.remove(&window_id);
    }

    /// Libère immédiatement le renderer (WebView incluse) d'un onglet.
    pub fn drop_tab(&mut self, id: TabId) {
        self.focused_tabs.retain(|_, tab| *tab != id);
        self.failed_webviews.remove(&id);
        self.webview_events.remove(&id);
        self.live.remove(&id);
    }

    pub fn clear(&mut self) {
        self.focused_tabs.clear();
        self.failed_webviews.clear();
        self.webview_events.clear();
        self.live.clear();
    }

    pub fn request_pip(&mut self, tab: TabId) -> bool {
        let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) else {
            return false;
        };
        if !resume_pip_view(view) {
            return false;
        }
        view.request_pip();
        true
    }

    pub fn exit_pip(&mut self, tab: TabId) {
        if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) {
            view.exit_pip();
        }
    }

    pub fn set_pip_overlay(&mut self, tab: TabId, floating: bool) {
        if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) {
            view.set_pip_overlay(floating);
        }
    }

    pub fn set_pip_detached(&mut self, tab: TabId, detached: bool) {
        if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) {
            view.set_pip_detached(detached);
        }
    }

    pub fn has_live_webview(&self, tab: TabId) -> bool {
        matches!(self.live.get(&tab), Some(LiveTab::WebView(_)))
    }

    pub fn sync_detached_pip(
        &mut self,
        b: &mut BrowserState,
        tab: TabId,
        bounds: Rect,
        window: &Window,
    ) -> bool {
        let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) else {
            return false;
        };
        if !resume_pip_view(view) {
            return false;
        }
        b.mark_tab_live(tab);
        let bounds = Rect {
            x: 0.0,
            y: 0.0,
            width: bounds.width.max(1.0),
            height: bounds.height.max(1.0),
        };
        let _ = view.set_pane_bounds(bounds, window);
        view.set_pip_detached(true);
        view.set_pip_overlay(true);
        let _ = view.set_visible(true);
        view.raise_to_top();
        true
    }

    pub fn set_detached_pip_bounds(&mut self, tab: TabId, bounds: Rect, window: &Window) {
        if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) {
            if let Err(e) = view.set_pane_bounds(bounds, window) {
                tracing::warn!("action moteur échouée : {e}");
            }
            view.set_pip_overlay(true);
        }
    }

    pub fn enter_pip(&mut self, browser: &mut BrowserState, ui: &mut UiState, tab: TabId) -> bool {
        if !browser.tab(tab).is_some_and(|t| {
            t.engine == EngineKind::WebView && t.lifecycle != Lifecycle::Hibernated
        }) {
            return false;
        }
        if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab) {
            if !resume_pip_view(view) {
                view.exit_pip();
                return false;
            }
        }
        if let Some(old) = ui.pip_tab.filter(|&old| old != tab) {
            self.stop_pip(browser, ui, old, true);
        }
        browser.mark_tab_live(tab);
        if let Some(meta) = browser.tabs.iter_mut().find(|t| t.id == tab) {
            meta.protection.pip = true;
        }
        ui.pip_tab = Some(tab);
        ui.pip_corner = PipCorner::BottomRight;
        ui.pip_aspect = DEFAULT_PIP_ASPECT;
        ui.pip_custom_rect = None;
        true
    }

    pub fn stop_pip(
        &mut self,
        browser: &mut BrowserState,
        ui: &mut UiState,
        tab: TabId,
        exit: bool,
    ) {
        if ui.pip_tab == Some(tab) {
            ui.pip_tab = None;
            ui.pip_corner = PipCorner::BottomRight;
            ui.pip_aspect = DEFAULT_PIP_ASPECT;
            ui.pip_custom_rect = None;
            if let Some(meta) = browser.tabs.iter_mut().find(|t| t.id == tab) {
                meta.protection.pip = false;
            }
            self.set_pip_detached(tab, false);
            self.set_pip_overlay(tab, false);
            if exit {
                self.exit_pip(tab);
            }
        }
    }

    pub fn reparent_tab(&mut self, id: TabId, window: &Window) -> EngineResult<()> {
        match self.live.get_mut(&id) {
            Some(LiveTab::WebView(w)) => w.reparent(window),
            _ => Ok(()),
        }
    }

    pub fn set_content_fullscreen(&mut self, id: TabId, active: bool) {
        if let Some(LiveTab::WebView(w)) = self.live.get_mut(&id) {
            w.set_content_fullscreen(active);
        }
    }

    pub fn reader_doc(&self, id: Option<TabId>) -> Option<&ReaderDocument> {
        match self.live.get(&id?)? {
            LiveTab::Reader(r) => r.reader_document(),
            LiveTab::WebView(_) => None,
        }
    }

    /// `true` si l'onglet actif est (ou va être) rendu par une WebView.
    pub fn active_is_webview(&self, b: &BrowserState) -> bool {
        b.active_tab_meta().is_some_and(|t| {
            t.engine == EngineKind::WebView && t.lifecycle != Lifecycle::Hibernated
        })
    }

    /// Applique `f` au renderer vivant de l'onglet `id` ; `false` s'il n'y en a pas.
    pub fn with_tab<F>(&mut self, id: TabId, f: F) -> bool
    where
        F: FnOnce(&mut dyn TabRenderer) -> imagine_engine::EngineResult<()>,
    {
        let Some(tab) = self.live.get_mut(&id) else {
            return false;
        };
        if let Err(e) = f(tab.renderer_mut()) {
            tracing::warn!("action moteur échouée : {e}");
        }
        true
    }

    /// Applique `f` au renderer vivant de l'onglet actif ; `false` s'il n'y en a pas.
    pub fn with_active<F>(&mut self, b: &BrowserState, f: F) -> bool
    where
        F: FnOnce(&mut dyn TabRenderer) -> imagine_engine::EngineResult<()>,
    {
        let Some(id) = b.active_tab else { return false };
        let Some(tab) = self.live.get_mut(&id) else {
            return false;
        };
        if let Err(e) = f(tab.renderer_mut()) {
            tracing::warn!("action moteur échouée : {e}");
        }
        true
    }

    pub fn replace_spell_word(&mut self, tab: TabId, replacement: &str) {
        self.with_tab(tab, |renderer| renderer.replace_spell_word(replacement));
    }

    pub fn active_webview(&self, browser: &BrowserState) -> Option<&WebViewTabRenderer> {
        match self.live.get(&browser.active_tab?)? {
            LiveTab::WebView(view) => Some(view),
            LiveTab::Reader(_) => None,
        }
    }

    pub fn apply_settings(&mut self, browser: &mut BrowserState, settings: &AppSettings) {
        let old_zoom = default_zoom(&browser.settings);
        let new_zoom = default_zoom(settings);
        let rebuild_adblock = browser.settings.adblock_enabled != settings.adblock_enabled;
        for tab in &mut browser.tabs {
            if rebuild_adblock && tab.engine == EngineKind::WebView {
                self.drop_tab(tab.id);
            }
            if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab.id) {
                view.apply_preferences(settings);
                #[cfg(target_os = "windows")]
                if browser.settings.do_not_track != settings.do_not_track
                    || browser.settings.block_third_party_cookies
                        != settings.block_third_party_cookies
                    || browser.settings.safe_browsing != settings.safe_browsing
                {
                    web_preferences::apply(view.native_view(), settings);
                }
            }
            if old_zoom != new_zoom && tab.zoom_factor == old_zoom {
                tab.zoom_factor = new_zoom;
                self.with_tab(tab.id, |r| r.set_zoom(new_zoom));
            }
        }
        browser.settings.clone_from(settings);
    }

    pub fn clear_browsing_data(&mut self, window: &Window) -> EngineResult<()> {
        #[cfg(target_os = "macos")]
        {
            let _ = window;
            self.hub.clear_browsing_data()
        }
        #[cfg(target_os = "windows")]
        {
            // Vue vivante du bon profil si elle existe, sinon vue cachée temporaire. Le profil
            // privé n'est jamais touché ; un profil de secours absent n'est pas créé.
            let live_view = |wanted: fn(&WebViewTabRenderer) -> bool| {
                self.live.values().find_map(|tab| match tab {
                    LiveTab::WebView(view) if wanted(view) => Some(view.native_view()),
                    _ => None,
                })
            };
            let main_view = live_view(WebViewTabRenderer::uses_main_profile);
            let fallback_view = live_view(WebViewTabRenderer::uses_fallback_profile);
            clear_persistent_profiles(
                &mut self.hub,
                |hub| match main_view {
                    Some(view) => web_preferences::clear_profile_data(view),
                    None => {
                        web_preferences::clear_profile_data(&hub.temporary_profile_view(window)?)
                    }
                },
                |hub| match fallback_view {
                    Some(view) => web_preferences::clear_profile_data(view),
                    None => match hub.temporary_fallback_profile_view(window)? {
                        Some(view) => web_preferences::clear_profile_data(&view),
                        None => Ok(()),
                    },
                },
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = window;
            Err(imagine_engine::EngineError::Unsupported(
                "effacement des données Web",
            ))
        }
    }

    /// Répercute une navigation de l'onglet actif sur son renderer vivant.
    pub fn apply_navigation(&mut self, b: &mut BrowserState, ui: &mut UiState) {
        let Some(id) = b.active_tab else { return };
        self.stop_pip(b, ui, id, true);
        let Some(meta) = b.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        meta.protection.form_dirty = false;
        meta.protection.audio_playing = false;
        let (engine, url) = (meta.engine, meta.url.clone());
        match (self.live.get_mut(&id), engine) {
            (Some(LiveTab::WebView(w)), EngineKind::WebView) => {
                if let Err(e) = w.navigate(NavRequest { url }) {
                    tracing::warn!("navigation WebView : {e}");
                }
            }
            (Some(LiveTab::Reader(r)), EngineKind::Reader) => {
                if let Err(e) = r.navigate(NavRequest { url }) {
                    tracing::warn!("navigation Reader : {e}");
                }
            }
            (Some(_), _) => self.drop_tab(id),
            (None, _) => {}
        }
    }

    /// Hiberne un onglet (jamais l'actif) : la WebView est détruite.
    pub fn hibernate(&mut self, b: &mut BrowserState, id: TabId) -> bool {
        if b.visible_tabs().contains(&id) || b.tab(id).is_some_and(|t| t.protection.pip) {
            return false;
        }
        // Les routes SPA (pushState/replaceState) n'émettent aucun événement de navigation :
        // l'URL réellement affichée est relue avant destruction, sinon le réveil rechargerait
        // une URL périmée (souvent la racine du site).
        self.capture_document_url(b, id);
        // Paiement, banque, connexion… : jamais détruite, même sur demande manuelle ou sous
        // pression critique, jugée sur la route réelle qui vient d'être relue.
        if b.tab(id).is_some_and(TabMeta::is_sensitive_page) || !b.mark_tab_hibernated(id) {
            return false;
        }
        self.drop_tab(id);
        true
    }

    /// URL du document lue nativement dans la WebView vivante (`None` sans WebView ou si la
    /// lecture est vide, transitoire ou en erreur).
    fn live_document_url(&self, id: TabId) -> Option<String> {
        #[cfg(test)]
        if let Some(raw) = self.test_document_urls.get(&id) {
            return imagine_engine_webview::restorable_document_url(raw);
        }
        match self.live.get(&id) {
            Some(LiveTab::WebView(view)) => view.document_url(),
            _ => None,
        }
    }

    /// Reporte sur l'onglet l'URL du document lue nativement dans sa WebView vivante.
    /// Sans WebView ou sur lecture inutilisable, l'URL connue est conservée.
    fn capture_document_url(&self, b: &mut BrowserState, id: TabId) -> bool {
        let native = self.live_document_url(id);
        b.tabs
            .iter_mut()
            .find(|t| t.id == id)
            .is_some_and(|t| adopt_document_url(t, native))
    }

    pub fn close(&mut self, b: &mut BrowserState, ui: &mut UiState, id: TabId, now: u64) -> bool {
        self.stop_pip(b, ui, id, true);
        let closed = if b.split_group_for_tab(id).is_some() {
            b.close_split_pane(id, now).is_some()
        } else {
            b.close_tab(id, now)
        };
        if !closed {
            return false;
        }
        self.drop_tab(id);
        true
    }

    pub fn detach(
        &mut self,
        b: &mut BrowserState,
        ui: &mut UiState,
        id: TabId,
        now: u64,
    ) -> Option<TabMeta> {
        self.stop_pip(b, ui, id, true);
        b.detach_tab(id, now)
    }

    pub fn hide_webviews(&mut self, browser: &BrowserState) {
        for tab in &browser.tabs {
            if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab.id) {
                let _ = view.set_visible(false);
                view.set_pip_overlay(false);
            }
        }
    }

    /// Synchronise toutes les vues visibles et indique si une WebView vient d'être créée.
    #[allow(clippy::too_many_arguments)]
    pub fn sync_visible(
        &mut self,
        b: &mut BrowserState,
        window: &Window,
        panes: &[(TabId, Rect)],
        active: Option<TabId>,
        pip: Option<(TabId, Rect)>,
        detached_pip: Option<TabId>,
        hide: bool,
        chrome_holds_focus: bool,
        private: bool,
    ) -> bool {
        let pip = pip.filter(|(id, _)| {
            !hide && detached_pip != Some(*id) && !panes.iter().any(|&(pane, _)| pane == *id)
        });
        for tab in &b.tabs {
            if tab_should_hide_in_sync_visible(tab.id, panes, pip.map(|(id, _)| id), detached_pip) {
                if let Some(LiveTab::WebView(view)) = self.live.get_mut(&tab.id) {
                    let _ = view.set_visible(false);
                    view.set_pip_overlay(false);
                }
            }
        }
        let mut created_webview = false;
        for &(id, content) in panes {
            created_webview |= self.sync_pane(b, window, id, content, hide, private);
        }
        // Les Readers visibles ont leur propre renderer, sans sous-vue native à positionner.
        for id in b.visible_tabs() {
            if b.tab(id)
                .is_some_and(|tab| tab.engine == EngineKind::Reader)
                && !panes.iter().any(|&(pane, _)| pane == id)
            {
                self.sync_pane(b, window, id, Rect::default(), hide, private);
            }
        }
        if let Some((id, rect)) = pip {
            if let Some(LiveTab::WebView(view)) = self.live.get_mut(&id) {
                if resume_pip_view(view) {
                    b.mark_tab_live(id);
                    let _ = view.set_bounds(rect);
                    view.set_pip_overlay(true);
                    let _ = view.set_visible(true);
                    view.raise_to_top();
                }
            }
        }
        let decision = decide_sync_focus(
            self.focused_tabs.get(&window.id()).copied(),
            active,
            hide,
            chrome_holds_focus,
            window.has_focus(),
            active.and_then(|id| b.tab(id)).map(|tab| tab.engine),
            active.is_some_and(|id| panes.iter().any(|&(pane, _)| pane == id)),
        );
        match decision {
            SyncFocusDecision::Clear => {
                self.focused_tabs.remove(&window.id());
            }
            SyncFocusDecision::FocusWebView(id) => {
                if let Some(LiveTab::WebView(view)) = self.live.get(&id) {
                    if let Err(e) = view.native_view().focus() {
                        tracing::warn!("focus WebView : {e}");
                    } else {
                        self.focused_tabs.insert(window.id(), id);
                    }
                }
            }
            SyncFocusDecision::FocusChrome(id) => {
                imagine_platform::focus_chrome(window);
                self.focused_tabs.insert(window.id(), id);
            }
            SyncFocusDecision::Keep => {}
        }
        created_webview
    }

    fn sync_pane(
        &mut self,
        b: &mut BrowserState,
        window: &Window,
        id: TabId,
        content: Rect,
        hide: bool,
        private: bool,
    ) -> bool {
        let Some(meta) = b.tab(id).cloned() else {
            return false;
        };
        // Une WebView indisponible après un plantage peut être relancée par une activation.
        let hibernated =
            meta.lifecycle == Lifecycle::Hibernated && self.failed_webviews.contains(&id);
        let mut created_webview = false;
        match meta.engine {
            EngineKind::Native => {}
            EngineKind::WebView => {
                if !self.live.contains_key(&id) && !hibernated {
                    let options = WebViewOptions {
                        settings: &b.settings,
                        private,
                    };
                    let (tx, rx) = crossbeam_channel::unbounded();
                    match self
                        .hub
                        .create_tab(id, window, &meta.url, content, options, tx)
                    {
                        Ok(mut w) => {
                            #[cfg(target_os = "windows")]
                            {
                                web_preferences::apply(w.native_view(), &b.settings);
                                if let Err(e) = w.navigate(NavRequest {
                                    url: meta.url.clone(),
                                }) {
                                    tracing::warn!("navigation WebView : {e}");
                                }
                            }
                            if meta.scroll_y > 1.0 {
                                let _ = w.restore_scroll(meta.scroll_y);
                            }
                            if (meta.zoom_factor - 1.0).abs() > 0.01 {
                                let _ = w.set_zoom(meta.zoom_factor);
                            }
                            apply_extensions_to(&mut w, &self.extensions);
                            self.failed_webviews.remove(&id);
                            self.focused_tabs.retain(|_, focused| *focused != id);
                            self.live.insert(id, LiveTab::WebView(w));
                            self.webview_events.insert(id, rx);
                            b.mark_tab_live(id);
                            created_webview = true;
                        }
                        Err(e) => {
                            tracing::error!("création WebView impossible : {e}");
                            self.failed_webviews.insert(id);
                            mark_hibernated_forced(b, id);
                        }
                    }
                }
                if let Some(LiveTab::WebView(w)) = self.live.get_mut(&id) {
                    w.set_pip_overlay(false);
                    if w.is_throttled() && w.resume().is_ok() {
                        if (meta.zoom_factor - 1.0).abs() > 0.01 {
                            let _ = w.set_zoom(meta.zoom_factor);
                        }
                        apply_extensions_to(w, &self.extensions);
                        b.mark_tab_live(id);
                    }
                    let _ = w.set_pane_bounds(content, window);
                    let _ = w.set_visible(!hide);
                }
            }
            EngineKind::Reader => {
                if !self.live.contains_key(&id) && !hibernated {
                    let mut r = ReaderTabRenderer::new(id, self.event_tx.clone());
                    if let Err(e) = r.navigate(NavRequest {
                        url: meta.url.clone(),
                    }) {
                        tracing::warn!("Reader : {e}");
                    }
                    self.live.insert(id, LiveTab::Reader(r));
                    b.mark_tab_live(id);
                }
            }
        }
        created_webview
    }

    /// Intègre un événement moteur ; `true` si l'interface doit être redessinée.
    pub fn handle_event(
        &mut self,
        b: &mut BrowserState,
        storage: &Storage,
        (tab_id, ev): (TabId, EngineEvent),
        now: u64,
        record_history: bool,
    ) -> bool {
        // Événements tardifs d'un renderer déjà détruit : ignorés.
        if !self.live.contains_key(&tab_id) {
            return false;
        }
        if let EngineEvent::NewWindowRequested { url, .. } = &ev {
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return false;
            }
            let id = open_tab(b, url, now);
            self.pending_effects.push(TabSideEffect::TabCreated(id));
            return true;
        }
        if let EngineEvent::Crashed { reason, .. } = &ev {
            tracing::error!("onglet {tab_id:?} planté : {reason}");
            self.pending_effects
                .push(TabSideEffect::TabMediaReset(tab_id));
            // La relance doit viser la dernière route affichée, pas la dernière navigation.
            self.capture_document_url(b, tab_id);
            self.drop_tab(tab_id);
            self.failed_webviews.insert(tab_id);
            mark_hibernated_forced(b, tab_id);
            return true;
        }
        let is_active = b.active_tab == Some(tab_id);
        let visible = b.visible_tabs().contains(&tab_id);
        let Some(t) = b.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return false;
        };
        match ev {
            EngineEvent::PaneActivated { .. } => {
                self.pending_effects
                    .push(TabSideEffect::PaneActivated(tab_id));
                return false;
            }
            EngineEvent::UrlChanged { url, .. } => {
                if t.url == url {
                    return false;
                }
                // Un changement de fragment seul reste dans le même document.
                if t.url.split('#').next() != url.split('#').next() {
                    t.protection.form_dirty = false;
                    t.protection.audio_playing = false;
                    self.pending_effects
                        .push(TabSideEffect::TabMediaReset(tab_id));
                }
                if is_active {
                    self.pending_effects.push(TabSideEffect::ActiveUrlChanged);
                }
                set_document_url(t, url);
                if record_history {
                    if let Err(e) = storage.record_visit(&t.url, &t.title, now) {
                        tracing::warn!("historique : {e}");
                    }
                }
            }
            EngineEvent::FaviconChanged { tab, url, rgba } => {
                if tab != tab_id {
                    return false;
                }
                let native = self.live_document_url(tab_id);
                let same_http_origin = t.engine == EngineKind::WebView
                    && t.lifecycle != Lifecycle::Hibernated
                    && native
                        .as_deref()
                        .and_then(favicon_document_url)
                        .zip(favicon_document_url(&t.url))
                        .is_some_and(|(next, current)| next.origin() == current.origin());
                let route_changed = same_http_origin && adopt_document_url(t, native.clone());
                if route_changed && is_active {
                    self.pending_effects.push(TabSideEffect::ActiveRouteChanged);
                }
                let favicon_changed = update_favicon(t, native.as_deref(), &url, rgba);
                return route_changed || favicon_changed;
            }
            EngineEvent::TitleChanged { title, .. } => {
                t.title = title;
                if record_history {
                    if let Err(e) = storage.record_visit(&t.url, &t.title, now) {
                        tracing::warn!("historique : {e}");
                    }
                }
            }
            EngineEvent::LoadStateChanged { loading, .. } => {
                t.is_loading = loading;
                if loading {
                    self.pending_effects
                        .push(TabSideEffect::TabMediaReset(tab_id));
                } else {
                    if let Some(LiveTab::WebView(w)) = self.live.get_mut(&tab_id) {
                        let _ = w.on_load_finished();
                        apply_extensions_to(w, &self.extensions);
                        if let Err(e) = w.native_view().evaluate_script(WEBVIEW_PIP_SHORTCUT) {
                            tracing::warn!("installation du raccourci PiP : {e}");
                        }
                    }
                    self.pending_effects.push(TabSideEffect::PageLoadFinished {
                        tab: tab_id,
                        url: t.url.clone(),
                    });
                }
            }
            EngineEvent::NavigationState {
                can_go_back,
                can_go_forward,
                ..
            } => {
                t.can_go_back = can_go_back;
                t.can_go_forward = can_go_forward;
                // Signal du script (chargement, popstate, route SPA) : il ne fait que déclencher
                // une relecture native, l'URL déclarée par la page n'est jamais crue.
                if adopt_document_url(t, self.live_document_url(tab_id)) && is_active {
                    self.pending_effects.push(TabSideEffect::ActiveRouteChanged);
                }
            }
            EngineEvent::AudioPlaying { playing, .. } => t.protection.audio_playing = playing,
            EngineEvent::FullscreenChanged { tab, active } => {
                self.pending_effects
                    .push(TabSideEffect::FullscreenChanged { tab, active });
            }
            EngineEvent::Pip(action) => {
                self.pending_effects.push(TabSideEffect::Pip {
                    tab: tab_id,
                    action,
                });
                // Les changements de géométrie modifient directement les bornes de la WebView flottante.
                return !matches!(
                    action,
                    PipAction::AspectRatio { .. }
                        | PipAction::DragStart(_)
                        | PipAction::DragMove { .. }
                        | PipAction::DragEnd
                );
            }
            EngineEvent::VideoPresenceChanged(present) => {
                self.pending_effects.push(TabSideEffect::VideoPresence {
                    tab: tab_id,
                    present,
                });
            }
            EngineEvent::FormDirty { dirty, .. } => t.protection.form_dirty = dirty,
            EngineEvent::ScrollChanged { scroll_y, .. } => {
                t.scroll_y = scroll_y;
                return false;
            }
            EngineEvent::ChromeScrollState { reading, .. } => {
                self.pending_effects.push(TabSideEffect::ChromeScrollState {
                    tab: tab_id,
                    reading,
                });
                return is_active;
            }
            EngineEvent::FindResults { current, total, .. } => {
                if !is_active {
                    return false;
                }
                self.pending_effects
                    .push(TabSideEffect::FindResults { current, total });
            }
            EngineEvent::CredentialsSubmitted {
                origin,
                username,
                password,
                ..
            } => {
                self.pending_effects
                    .push(TabSideEffect::CredentialsSubmitted {
                        origin,
                        username,
                        password,
                    });
                return false;
            }
            EngineEvent::DownloadStarted { url, path, .. } => {
                t.protection.downloading = true;
                self.pending_effects.push(TabSideEffect::DownloadStarted {
                    tab: tab_id,
                    url,
                    path,
                });
            }
            EngineEvent::DownloadCompleted {
                url, path, success, ..
            } => {
                t.protection.downloading = false;
                self.pending_effects.push(TabSideEffect::DownloadCompleted {
                    tab: tab_id,
                    url,
                    path,
                    success,
                });
            }
            EngineEvent::ShortcutPressed {
                key,
                meta,
                ctrl,
                shift,
                alt,
                ..
            } => {
                if !is_active {
                    return false;
                }
                self.pending_effects.push(TabSideEffect::Shortcut {
                    key,
                    meta,
                    ctrl,
                    shift,
                    alt,
                });
            }
            EngineEvent::ContextMenuRequested {
                x,
                y,
                link_url,
                selection_text,
                image_url,
                is_editable,
                spell_word,
                ..
            } => {
                if !visible {
                    return false;
                }
                self.pending_effects.push(TabSideEffect::ContextMenu {
                    tab: tab_id,
                    x,
                    y,
                    link_url,
                    selection_text,
                    image_url,
                    is_editable,
                    spell_word,
                });
            }
            EngineEvent::SecureNavigationRequested { url, .. } => {
                if t.url != url {
                    self.pending_effects
                        .push(TabSideEffect::TabMediaReset(tab_id));
                    self.with_tab(tab_id, |r| r.navigate(NavRequest { url }));
                }
            }
            EngineEvent::NewWindowRequested { .. } | EngineEvent::Crashed { .. } => return false,
        }
        true
    }

    pub fn live_webview_count(&self) -> usize {
        self.live
            .values()
            .filter(|tab| matches!(tab, LiveTab::WebView(_)))
            .count()
    }

    /// Évalue le budget global en protégeant les onglets actifs de toutes les fenêtres.
    /// Le total n’est fourni que lors du relevé périodique Windows. La création
    /// d’une vue ne doit jamais relancer une hibernation sur un relevé périmé.
    pub fn memory_actions<'a>(
        &mut self,
        browsers: impl IntoIterator<Item = &'a mut BrowserState>,
        now: u64,
        pressure: MemoryPressure,
        web_bytes: u64,
        fresh_total_bytes: Option<u64>,
        policy: &MemoryPolicy,
    ) -> Vec<MemoryAction> {
        let webviews = self.live_webview_count().max(1) as u64;
        let mut tabs = Vec::new();
        let mut visible_tabs = Vec::new();
        for b in browsers {
            let visible = b.visible_tabs();
            for t in &mut b.tabs {
                // Candidats d'arrière-plan : la politique juge la route réellement affichée.
                if !visible.contains(&t.id) {
                    adopt_document_url(t, self.live_document_url(t.id));
                }
                t.approx_ram_bytes = if matches!(self.live.get(&t.id), Some(LiveTab::WebView(_))) {
                    web_bytes / webviews
                } else {
                    0
                };
                if visible.contains(&t.id) {
                    t.last_active_ms = now;
                }
                tabs.push(t.clone());
            }
            visible_tabs.extend(visible);
        }
        let mut actions =
            evaluate_memory_policy_with_visible(&tabs, &visible_tabs, now, pressure, policy);
        // Une seule libération supplémentaire par délai de stabilisation. La politique
        // normale (pression OS, plafond ou délai) garde toujours la priorité.
        if now >= self.soft_budget_settle_until_ms
            && fresh_total_bytes.is_some_and(|total| soft_memory_budget_exceeded(total, web_bytes))
            && !actions
                .iter()
                .any(|a| matches!(a, MemoryAction::Hibernate(_)))
        {
            if let Some(id) =
                soft_budget_release_candidate(&tabs, &visible_tabs, now, pressure, policy)
            {
                actions.retain(|a| *a != MemoryAction::Throttle(id));
                actions.push(MemoryAction::Hibernate(id));
                self.soft_budget_settle_until_ms = now.saturating_add(SOFT_MEMORY_SETTLE_MS);
            }
        }
        actions
    }

    pub fn apply_memory_action(&mut self, b: &mut BrowserState, action: MemoryAction) -> bool {
        match action {
            MemoryAction::Throttle(id)
                if !b.visible_tabs().contains(&id)
                    && !b.tab(id).is_some_and(|t| t.protection.pip) =>
            {
                if let Some(LiveTab::WebView(w)) = self.live.get_mut(&id) {
                    let _ = w.throttle();
                }
                b.mark_tab_throttled(id)
            }
            MemoryAction::Throttle(_) => false,
            MemoryAction::Hibernate(id) => self.hibernate(b, id),
        }
    }

    /// Fait avancer les Readers et indique les onglets à redessiner.
    pub fn poll_readers(&mut self) -> Vec<TabId> {
        let mut changed = Vec::new();
        for (&id, t) in &mut self.live {
            if let LiveTab::Reader(r) = t {
                if r.poll_updates() {
                    changed.push(id);
                }
            }
        }
        changed
    }
}

fn resume_pip_view(view: &mut WebViewTabRenderer) -> bool {
    if view.is_throttled() {
        if let Err(e) = view.resume() {
            tracing::warn!("reprise de la WebView pour le PiP : {e}");
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncFocusDecision {
    Keep,
    FocusWebView(TabId),
    FocusChrome(TabId),
    Clear,
}

/// Décide qui reçoit le focus natif lors d'une synchronisation de vues : si la chrome retient
/// le focus (menu, omnibox, dialogue, navigation clavier), la mémorisation est effacée afin
/// que la WebView reprenne explicitement le focus dès la fermeture, même sur le même onglet.
pub(crate) fn decide_sync_focus(
    focused_tab: Option<TabId>,
    active: Option<TabId>,
    hide: bool,
    chrome_holds_focus: bool,
    window_has_focus: bool,
    active_engine: Option<EngineKind>,
    in_panes: bool,
) -> SyncFocusDecision {
    let Some(id) = active.filter(|_| !hide && !chrome_holds_focus) else {
        return SyncFocusDecision::Clear;
    };
    if !window_has_focus || focused_tab == Some(id) {
        return SyncFocusDecision::Keep;
    }
    match active_engine {
        Some(EngineKind::WebView) if in_panes => SyncFocusDecision::FocusWebView(id),
        Some(engine) if engine != EngineKind::WebView => SyncFocusDecision::FocusChrome(id),
        _ => SyncFocusDecision::Keep,
    }
}

pub(crate) fn tab_should_hide_in_sync_visible(
    tab: TabId,
    panes: &[(TabId, Rect)],
    inline_pip: Option<TabId>,
    detached_pip: Option<TabId>,
) -> bool {
    !panes.iter().any(|&(pane, _)| pane == tab)
        && inline_pip != Some(tab)
        && detached_pip != Some(tab)
}

fn favicon_document_url(raw: &str) -> Option<Url> {
    let mut url = Url::parse(raw).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

fn update_favicon(
    tab: &mut TabMeta,
    native_url: Option<&str>,
    event_url: &str,
    rgba: Option<Vec<u8>>,
) -> bool {
    const RGBA_LEN: usize = 32 * 32 * 4;
    if tab.engine != EngineKind::WebView || tab.lifecycle == Lifecycle::Hibernated {
        return false;
    }
    let Some(document) = favicon_document_url(event_url) else {
        return false;
    };
    // L'onglet peut déjà viser la prochaine page, ou la vue avoir changé de document
    // avant que l'application ait traité son événement de navigation.
    if favicon_document_url(&tab.url).as_ref() != Some(&document)
        || native_url.and_then(favicon_document_url).as_ref() != Some(&document)
        || rgba.as_ref().is_some_and(|pixels| pixels.len() != RGBA_LEN)
        || tab.favicon.as_deref() == rgba.as_deref()
    {
        return false;
    }
    tab.favicon = rgba.map(Arc::from);
    true
}

fn set_document_url(t: &mut TabMeta, url: String) {
    if t.favicon.is_some()
        && !favicon_document_url(&url).is_some_and(|next| {
            favicon_document_url(&t.url).is_some_and(|old| old.origin() == next.origin())
        })
    {
        t.favicon = None;
    }
    t.monogram = extract_monogram(&url, &t.title);
    t.url = url;
}

/// Adopte l'URL du document lue nativement : même document (route SPA ou fragment), donc ni
/// remise à zéro des protections et médias, ni entrée d'historique. Une lecture absente ou
/// inutilisable (`None`) laisse l'URL connue intacte. `true` si l'URL a changé.
fn adopt_document_url(t: &mut TabMeta, native: Option<String>) -> bool {
    match native {
        Some(url) if !url.is_empty() && url != t.url => {
            set_document_url(t, url);
            true
        }
        _ => false,
    }
}

fn mark_hibernated_forced(b: &mut BrowserState, id: TabId) {
    if let Some(t) = b.tabs.iter_mut().find(|t| t.id == id) {
        t.lifecycle = Lifecycle::Hibernated;
        t.is_loading = false;
        t.approx_ram_bytes = 0;
    }
}

// ---------- Session ----------

pub fn default_zoom(settings: &AppSettings) -> f64 {
    f64::from(settings.default_zoom.clamp(50, 250)) / 100.0
}

pub fn open_tab(browser: &mut BrowserState, url: &str, now: u64) -> TabId {
    let zoom = default_zoom(&browser.settings);
    let id = browser.open_url_in_new_tab(url, now);
    browser.set_active_zoom(zoom);
    id
}

pub fn session_from_browser(b: &BrowserState) -> SavedSession {
    let saved = b
        .tabs
        .iter()
        .filter(|tab| !tab.url.starts_with("data:text/plain,"));
    let indices: HashMap<_, _> = saved
        .clone()
        .enumerate()
        .map(|(index, tab)| (tab.id, index))
        .collect();
    let active_index = b
        .active_tab
        .and_then(|id| indices.get(&id).copied())
        .unwrap_or(0);
    let tabs = saved
        .map(|t| SavedTab {
            url: t.url.clone(),
            title: t.title.clone(),
            engine: t.engine,
            pinned: t.protection.pinned,
            scroll_y: t.scroll_y,
        })
        .collect();
    let split_groups = b
        .split_groups
        .iter()
        .filter_map(|group| {
            let pane_indices = group
                .panes
                .iter()
                .map(|tab| indices.get(tab).copied())
                .collect::<Option<_>>()?;
            Some(SavedSplitGroup {
                layout: group.layout,
                pane_indices,
                primary_ratio: group.primary_ratio,
                secondary_ratio: group.secondary_ratio,
                active_pane: group.active_pane,
            })
        })
        .collect();
    SavedSession {
        tabs,
        active_index,
        split_groups,
    }
}

/// Reconstruit l'état de la fenêtre. Les onglets de fond sont chargés à la demande.
pub fn restore_browser_with_id_base(
    session: Option<SavedSession>,
    settings: AppSettings,
    shortcuts: Vec<Shortcut>,
    base: u64,
    now: u64,
) -> BrowserState {
    let session = session.filter(|s| !s.tabs.is_empty());
    let mut b = BrowserState::new_empty_with_id_base(base);
    b.settings = settings;
    b.shortcuts = shortcuts;
    let Some(s) = session else {
        open_tab(&mut b, InternalPage::NewTab.url(), now);
        return b;
    };
    let active_index = s.active_index.min(s.tabs.len() - 1);
    let zoom_factor = default_zoom(&b.settings);
    for (i, st) in s.tabs.into_iter().enumerate() {
        let id = TabId(b.next_tab_id);
        b.next_tab_id += 1;
        let internal = InternalPage::from_url(&st.url).is_some();
        let engine = match (internal, st.engine) {
            (true, _) => EngineKind::Native,
            (false, EngineKind::Native) => EngineKind::WebView,
            (false, e) => e,
        };
        let is_active = i == active_index;
        let lifecycle = if engine == EngineKind::Native || is_active {
            Lifecycle::Live
        } else {
            Lifecycle::Lazy
        };
        b.tabs.push(TabMeta {
            id,
            monogram: extract_monogram(&st.url, &st.title),
            title: st.title,
            url: st.url,
            engine,
            lifecycle,
            protection: TabProtection {
                pinned: st.pinned,
                ..TabProtection::default()
            },
            scroll_y: st.scroll_y,
            can_go_back: false,
            can_go_forward: false,
            is_loading: is_active && engine != EngineKind::Native,
            last_active_ms: now,
            created_at_ms: now,
            approx_ram_bytes: 0,
            snapshot_path: None,
            zoom_factor,
            favicon: None,
        });
        if is_active {
            b.active_tab = Some(id);
        }
    }
    let active = b.active_tab.unwrap();
    let restored_ids: Vec<_> = b.tabs.iter().map(|tab| tab.id).collect();
    let mut grouped = HashSet::new();
    for saved in s.split_groups {
        let Some(panes) = saved
            .pane_indices
            .iter()
            .map(|&index| restored_ids.get(index).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let Some(&focus) = panes.get(saved.active_pane) else {
            continue;
        };
        if panes.iter().any(|tab| grouped.contains(tab)) {
            continue;
        }
        if let Some(id) = b.split_tabs_together(&panes, Some(saved.layout), now) {
            grouped.extend(panes);
            b.set_split_ratios(id, saved.primary_ratio, saved.secondary_ratio);
            b.activate_split_pane(focus, now);
        }
    }
    b.activate_tab(active, now);
    let visible = b.visible_tabs();
    // La reconstruction des groupes active temporairement chaque groupe en mémoire.
    for tab in &mut b.tabs {
        if tab.engine != EngineKind::Native {
            tab.lifecycle = if visible.contains(&tab.id) {
                Lifecycle::Live
            } else {
                Lifecycle::Lazy
            };
        }
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(url: &str, engine: EngineKind, pinned: bool) -> SavedTab {
        SavedTab {
            url: url.into(),
            title: "T".into(),
            engine,
            pinned,
            scroll_y: 120.0,
        }
    }

    fn manager_with_reader(tab: TabId) -> TabManager {
        let (tx, rx) = crossbeam_channel::unbounded();
        let hub = WebViewHub::new(std::env::temp_dir().join("imagine-test-webview"));
        let mut m = TabManager::new(hub, tx.clone(), rx);
        m.live
            .insert(tab, LiveTab::Reader(ReaderTabRenderer::new(tab, tx)));
        m
    }

    #[test]
    fn favicon_checks_document_url_and_pixel_length_before_updating() {
        const PAGE: &str = "https://site.test/path?q=1";
        const NEXT: &str = "https://site.test/path?q=2";
        let mut b = BrowserState::new_empty_with_id_base(1);
        let id = b.open_url_in_new_tab(PAGE, 0);
        b.open_url_in_new_tab("https://other.test/", 0);
        let t = b.tabs.iter_mut().find(|t| t.id == id).unwrap();

        assert!(update_favicon(
            t,
            Some(PAGE),
            "HTTPS://SITE.TEST:443/path?q=1#section",
            Some(vec![1; 4096]),
        ));
        let saved = Arc::clone(t.favicon.as_ref().unwrap());
        assert!(!update_favicon(t, Some(PAGE), PAGE, Some(vec![1; 4096])));
        assert!(!update_favicon(t, Some(PAGE), PAGE, Some(vec![2; 4095])));
        assert!(!update_favicon(t, Some(PAGE), NEXT, None));
        assert!(!update_favicon(t, Some(NEXT), PAGE, None));
        assert!(!update_favicon(t, None, PAGE, None));
        assert!(!update_favicon(t, Some(PAGE), "file:///page", None));
        assert!(Arc::ptr_eq(t.favicon.as_ref().unwrap(), &saved));
        assert!(update_favicon(t, Some(PAGE), PAGE, Some(vec![2; 4096])));
        assert!(update_favicon(t, Some(PAGE), PAGE, None));
        assert!(!update_favicon(t, Some(PAGE), PAGE, None));
        assert!(t.favicon.is_none());
    }

    #[test]
    fn favicon_event_updates_a_background_tab_with_a_live_native_document() {
        const PAGE: &str = "https://site.test/";
        let mut b = BrowserState::new_empty_with_id_base(1);
        let id = b.open_url_in_new_tab(PAGE, 0);
        let active = b.open_url_in_new_tab(PAGE, 0);
        let mut m = manager_with_reader(id);
        let storage = Storage::open_in_memory().unwrap();
        let event = |tab| EngineEvent::FaviconChanged {
            tab,
            url: PAGE.into(),
            rgba: Some(vec![1; 4096]),
        };

        assert_eq!(event_tab_id(&event(id)), Some(id));
        assert!(!m.handle_event(&mut b, &storage, (id, event(id)), 1, false));
        m.test_document_urls.insert(id, PAGE.into());
        assert!(!m.handle_event(&mut b, &storage, (id, event(active)), 2, false));
        assert!(m.handle_event(&mut b, &storage, (id, event(id)), 3, false));
        assert!(b.tab(id).unwrap().favicon.is_some());
        assert!(b.tab(active).unwrap().favicon.is_none());
        assert!(!m.handle_event(&mut b, &storage, (id, event(id)), 4, false));

        m.drop_tab(id);
        let late = EngineEvent::FaviconChanged {
            tab: id,
            url: PAGE.into(),
            rgba: None,
        };
        assert!(!m.handle_event(&mut b, &storage, (id, late), 5, false));
        assert!(b.tab(id).unwrap().favicon.is_some());
    }

    #[test]
    fn favicon_follows_site_navigation_and_native_url_adoption() {
        const PAGE: &str = "https://site.test/";
        const OTHER: &str = "https://other.test/";
        let (mut b, mut m, id) = background_tab_with_native_url(PAGE, Some(PAGE));
        let storage = Storage::open_in_memory().unwrap();
        let pixels: Arc<[u8]> = Arc::from(vec![1; 4096]);
        b.tabs.iter_mut().find(|t| t.id == id).unwrap().favicon = Some(Arc::clone(&pixels));

        let navigation = |url: &str| {
            (
                id,
                EngineEvent::UrlChanged {
                    tab: id,
                    url: url.into(),
                },
            )
        };
        assert!(m.handle_event(
            &mut b,
            &storage,
            navigation("https://site.test/path#top"),
            1,
            false
        ));
        assert!(Arc::ptr_eq(
            b.tab(id).unwrap().favicon.as_ref().unwrap(),
            &pixels
        ));
        assert!(m.handle_event(&mut b, &storage, navigation(OTHER), 2, false));
        assert!(b.tab(id).unwrap().favicon.is_none());

        b.tabs.iter_mut().find(|t| t.id == id).unwrap().favicon = Some(pixels);
        assert!(m.capture_document_url(&mut b, id));
        let t = b.tab(id).unwrap();
        assert_eq!(t.url, PAGE);
        assert!(t.favicon.is_none());
    }

    #[test]
    fn favicon_adopts_same_origin_spa_route_before_navigation_state_and_rejects_cross_origin() {
        let mut b = BrowserState::new_empty_with_id_base(1);
        let bg = b.open_url_in_new_tab("https://app.example/", 0);
        let active = b.open_url_in_new_tab("https://app.example/", 0);
        assert_eq!(b.active_tab, Some(active));

        let mut m = manager_with_reader(active);
        let (tx, _rx) = crossbeam_channel::unbounded();
        m.live
            .insert(bg, LiveTab::Reader(ReaderTabRenderer::new(bg, tx)));
        let storage = Storage::open_in_memory().unwrap();

        // a) SPA pushState avant NavigationState sur l'onglet actif :
        //    URL adoptée, ActiveRouteChanged émis, favicon enregistré.
        b.tabs
            .iter_mut()
            .find(|t| t.id == active)
            .unwrap()
            .protection
            .form_dirty = true;
        m.test_document_urls
            .insert(active, "https://app.example/dashboard".into());
        let spa_ev = EngineEvent::FaviconChanged {
            tab: active,
            url: "https://app.example/dashboard".into(),
            rgba: Some(vec![7; 4096]),
        };
        assert!(m.handle_event(&mut b, &storage, (active, spa_ev), 1, true));
        let active_tab = b.tab(active).unwrap();
        assert_eq!(active_tab.url, "https://app.example/dashboard");
        assert_eq!(active_tab.favicon.as_deref(), Some(&[7; 4096][..]));
        assert!(active_tab.protection.form_dirty);
        assert_eq!(m.pending_effects, vec![TabSideEffect::ActiveRouteChanged]);
        assert!(storage.recent_history(10).unwrap().is_empty());

        // Même cas SPA sur un onglet en arrière-plan : URL adoptée + favicon enregistré, sans ActiveRouteChanged.
        m.pending_effects.clear();
        m.test_document_urls
            .insert(bg, "https://app.example/settings".into());
        let bg_spa_ev = EngineEvent::FaviconChanged {
            tab: bg,
            url: "https://app.example/settings".into(),
            rgba: Some(vec![5; 4096]),
        };
        assert!(m.handle_event(&mut b, &storage, (bg, bg_spa_ev), 2, true));
        let bg_tab = b.tab(bg).unwrap();
        assert_eq!(bg_tab.url, "https://app.example/settings");
        assert_eq!(bg_tab.favicon.as_deref(), Some(&[5; 4096][..]));
        assert!(m.pending_effects.is_empty());

        // b) Navigation inter-origines non encore reflétée dans tab.url :
        //    URL NON adoptée et favicon rejeté.
        let mut b2 = BrowserState::new_empty_with_id_base(10);
        let id = b2.open_url_in_new_tab("https://app.example/", 0);
        let mut m2 = manager_with_reader(id);
        m2.test_document_urls
            .insert(id, "https://other.example/".into());
        let cross_ev = EngineEvent::FaviconChanged {
            tab: id,
            url: "https://other.example/".into(),
            rgba: Some(vec![9; 4096]),
        };
        assert!(!m2.handle_event(&mut b2, &storage, (id, cross_ev), 3, true));
        let tab = b2.tab(id).unwrap();
        assert_eq!(tab.url, "https://app.example/");
        assert!(tab.favicon.is_none());
        assert!(m2.pending_effects.is_empty());
    }

    #[test]
    fn clearing_tries_both_persistent_profiles_and_reports_each_failure() {
        use imagine_engine::EngineError;
        let fail = |what: &'static str| Err(EngineError::Other(what.into()));

        // Doublures isolées : seul l'ordre des tentatives est consigné, aucune donnée réelle.
        let mut tried = Vec::new();
        let result = clear_persistent_profiles(
            &mut tried,
            |t| {
                t.push("normal");
                fail("accès refusé")
            },
            |t| {
                t.push("secours");
                Ok(())
            },
        );
        assert_eq!(
            tried,
            ["normal", "secours"],
            "le secours est tenté malgré l'échec du normal"
        );
        let Err(EngineError::Other(message)) = result else {
            panic!("échec partiel attendu")
        };
        assert_eq!(message, "profil normal : erreur du moteur : accès refusé");

        let mut tried = Vec::new();
        let result = clear_persistent_profiles(
            &mut tried,
            |t| {
                t.push("normal");
                fail("vue impossible")
            },
            |t| {
                t.push("secours");
                fail("dossier illisible")
            },
        );
        assert_eq!(tried, ["normal", "secours"]);
        let Err(EngineError::Other(message)) = result else {
            panic!("double échec attendu")
        };
        assert!(message.contains("profil normal : erreur du moteur : vue impossible"));
        assert!(message.contains("profil de secours : erreur du moteur : dossier illisible"));

        let result = clear_persistent_profiles(&mut (), |_| Ok(()), |_| fail("profil verrouillé"));
        assert!(
            matches!(result, Err(EngineError::Other(m)) if m == "profil de secours : erreur du moteur : profil verrouillé")
        );
        // Secours absent (rien à effacer) et normal effacé : succès.
        assert!(clear_persistent_profiles(&mut (), |_| Ok(()), |_| Ok(())).is_ok());
    }

    #[test]
    fn credentials_event_becomes_side_effect() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let ev = EngineEvent::CredentialsSubmitted {
            tab: id,
            origin: "https://a.com".into(),
            username: "u".into(),
            password: "p".into(),
        };
        assert!(!m.handle_event(&mut b, &st, (id, ev), 1, true));
        assert_eq!(
            m.pending_effects,
            vec![TabSideEffect::CredentialsSubmitted {
                origin: "https://a.com".into(),
                username: "u".into(),
                password: "p".into()
            }]
        );
    }

    #[test]
    fn download_events_toggle_protection_and_emit_effects() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let start = EngineEvent::DownloadStarted {
            tab: id,
            url: "https://a.com/f".into(),
            path: "/tmp/f".into(),
        };
        assert!(m.handle_event(&mut b, &st, (id, start), 1, true));
        assert!(b.tab(id).unwrap().protection.downloading);
        let done = EngineEvent::DownloadCompleted {
            tab: id,
            url: "https://a.com/f".into(),
            path: "/tmp/f".into(),
            success: true,
        };
        assert!(m.handle_event(&mut b, &st, (id, done), 2, true));
        assert!(!b.tab(id).unwrap().protection.downloading);
        assert_eq!(m.pending_effects.len(), 2);
        assert!(matches!(
            m.pending_effects[0],
            TabSideEffect::DownloadStarted { .. }
        ));
        assert!(matches!(
            m.pending_effects[1],
            TabSideEffect::DownloadCompleted { success: true, .. }
        ));
    }

    #[test]
    fn context_menu_and_load_finished_emit_effects() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let ev = EngineEvent::ContextMenuRequested {
            tab: id,
            x: 10.0,
            y: 20.0,
            link_url: Some("https://l.com".into()),
            selection_text: None,
            image_url: None,
            is_editable: true,
            spell_word: Some("bonjouur".into()),
        };
        assert!(m.handle_event(&mut b, &st, (id, ev), 1, true));
        assert!(matches!(
            &m.pending_effects[0],
            TabSideEffect::ContextMenu { x, y, link_url: Some(l), is_editable: true, spell_word: Some(word), .. }
                if *x == 10.0 && *y == 20.0 && l == "https://l.com" && word == "bonjouur"
        ));
        m.pending_effects.clear();
        let url = b.tab(id).unwrap().url.clone();
        assert!(m.handle_event(
            &mut b,
            &st,
            (
                id,
                EngineEvent::LoadStateChanged {
                    tab: id,
                    loading: false
                }
            ),
            2,
            true
        ));
        assert_eq!(
            m.pending_effects,
            vec![TabSideEffect::PageLoadFinished { tab: id, url }]
        );
    }

    #[test]
    fn active_url_change_clears_page_protection_and_emits_effect() {
        let mut b = BrowserState::new_with_defaults(0);
        b.navigate_active("https://a.com/form", 0);
        let id = b.active_tab.unwrap();
        let protection = &mut b.tabs[0].protection;
        protection.form_dirty = true;
        protection.audio_playing = true;
        protection.pinned = true;
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let same_url = EngineEvent::UrlChanged {
            tab: id,
            url: "https://a.com/form".into(),
        };
        assert!(!m.handle_event(&mut b, &st, (id, same_url), 1, true));
        assert!(b.tab(id).unwrap().protection.form_dirty);
        assert!(b.tab(id).unwrap().protection.audio_playing);
        let anchor = EngineEvent::UrlChanged {
            tab: id,
            url: "https://a.com/form#section".into(),
        };
        assert!(m.handle_event(&mut b, &st, (id, anchor), 2, true));
        let protection = &b.tab(id).unwrap().protection;
        assert!(protection.form_dirty && protection.audio_playing);
        m.pending_effects.clear();
        let ev = EngineEvent::UrlChanged {
            tab: id,
            url: "https://a.com/next".into(),
        };
        assert!(m.handle_event(&mut b, &st, (id, ev), 3, true));
        let protection = &b.tab(id).unwrap().protection;
        assert!(!protection.form_dirty && !protection.audio_playing && protection.pinned);
        assert_eq!(
            m.pending_effects,
            vec![
                TabSideEffect::TabMediaReset(id),
                TabSideEffect::ActiveUrlChanged
            ]
        );
    }

    /// Onglet d'arrière-plan resté sur `root` pour les événements de navigation, avec une
    /// lecture native simulée (`None` : aucune URL lisible, comme un renderer non WebView).
    fn background_tab_with_native_url(
        root: &str,
        native: Option<&str>,
    ) -> (BrowserState, TabManager, TabId) {
        let mut b = BrowserState::new_empty_with_id_base(1);
        let bg = b.open_url_in_new_tab(root, 0);
        let active = b.open_url_in_new_tab("https://autre.test/", 0);
        assert_eq!(b.visible_tabs(), vec![active]);
        let mut m = manager_with_reader(bg);
        if let Some(raw) = native {
            m.test_document_urls.insert(bg, raw.into());
        }
        (b, m, bg)
    }

    #[test]
    fn spa_route_is_captured_before_hibernation_and_reused_on_wake() {
        const ROUTE: &str = "https://site.test/dossier/42?vue=detail#section";
        // pushState sans rechargement : aucun UrlChanged, seule la lecture native la connaît.
        let (mut b, mut m, bg) = background_tab_with_native_url("https://site.test/", Some(ROUTE));
        assert!(m.hibernate(&mut b, bg));
        let tab = b.tab(bg).unwrap();
        assert_eq!(tab.lifecycle, Lifecycle::Hibernated);
        assert_eq!(tab.url, ROUTE);
        assert!(!m.live.contains_key(&bg));
        // Un événement tardif de l'ancienne vue ne ramène pas l'onglet à la racine.
        let st = Storage::open_in_memory().unwrap();
        let late = EngineEvent::UrlChanged {
            tab: bg,
            url: "https://site.test/".into(),
        };
        assert!(!m.handle_event(&mut b, &st, (bg, late), 1, true));
        assert_eq!(b.tab(bg).unwrap().url, ROUTE);
        // Le réveil recrée la vue sur `meta.url` (sync_pane) ; la session persiste la même URL.
        let saved = session_from_browser(&b);
        assert!(saved.tabs.iter().any(|t| t.url == ROUTE));
    }

    #[test]
    fn unusable_native_reads_keep_the_known_url_on_hibernation() {
        const KNOWN: &str = "https://site.test/dossier/7?vue=liste#haut";
        for native in [
            None,
            Some(""),
            Some("   "),
            Some("about:blank"),
            Some("data:text/html,x"),
            Some("imagine://reglages"),
            Some("pas une url"),
        ] {
            let (mut b, mut m, bg) = background_tab_with_native_url(KNOWN, native);
            assert!(m.hibernate(&mut b, bg), "{native:?}");
            assert_eq!(b.tab(bg).unwrap().url, KNOWN, "{native:?}");
        }
    }

    #[test]
    fn spa_route_to_a_sensitive_page_keeps_the_webview_alive() {
        let (mut b, mut m, bg) = background_tab_with_native_url(
            "https://site.test/",
            Some("https://site.test/checkout"),
        );
        // Gouverneur sous pression critique : il juge la route réelle, pas la racine connue.
        let actions = m.memory_actions(
            [&mut b],
            MemoryPolicy::default().hibernate_after_ms * 2,
            MemoryPressure::Critical,
            0,
            None,
            &MemoryPolicy::default(),
        );
        assert_eq!(b.tab(bg).unwrap().url, "https://site.test/checkout");
        assert!(
            !actions.contains(&MemoryAction::Hibernate(bg)),
            "{actions:?}"
        );
        // Action explicite (gouverneur ou demande manuelle) : refusée elle aussi.
        assert!(!m.apply_memory_action(&mut b, MemoryAction::Hibernate(bg)));
        assert!(!m.hibernate(&mut b, bg));
        assert!(m.live.contains_key(&bg));
        assert_ne!(b.tab(bg).unwrap().lifecycle, Lifecycle::Hibernated);
        // Retour à une route ordinaire : l'hibernation redevient possible.
        m.test_document_urls
            .insert(bg, "https://site.test/catalogue".into());
        assert!(m.hibernate(&mut b, bg));
        assert_eq!(b.tab(bg).unwrap().url, "https://site.test/catalogue");
    }

    #[test]
    fn navigation_signal_adopts_the_native_route_without_resetting_the_document() {
        let mut b = BrowserState::new_with_defaults(0);
        b.navigate_active("https://site.test/", 0);
        let id = b.active_tab.unwrap();
        b.tabs[0].protection.form_dirty = true;
        b.tabs[0].protection.audio_playing = true;
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let signal = || EngineEvent::NavigationState {
            tab: id,
            can_go_back: true,
            can_go_forward: false,
        };
        // Lecture native indisponible : le signal ne touche pas à l'URL.
        assert!(m.handle_event(&mut b, &st, (id, signal()), 1, true));
        assert_eq!(b.tab(id).unwrap().url, "https://site.test/");
        assert!(m.pending_effects.is_empty());
        // Route SPA : URL complète reprise, barre d'adresse notifiée, même document.
        let route = "https://site.test/dossier/42?vue=detail#section";
        m.test_document_urls.insert(id, route.into());
        assert!(m.handle_event(&mut b, &st, (id, signal()), 2, true));
        let tab = b.tab(id).unwrap();
        assert_eq!(tab.url, route);
        assert!(tab.can_go_back);
        assert!(tab.protection.form_dirty && tab.protection.audio_playing);
        assert_eq!(m.pending_effects, vec![TabSideEffect::ActiveRouteChanged]);
        assert!(!m.pending_effects.contains(&TabSideEffect::ActiveUrlChanged));
        assert!(st.recent_history(10).unwrap().is_empty());
        // Signal répété sans changement de route : aucun effet supplémentaire.
        m.pending_effects.clear();
        assert!(m.handle_event(&mut b, &st, (id, signal()), 3, true));
        assert!(m.pending_effects.is_empty());
        // Fragment seul lu nativement : même document, donc même effet léger.
        m.test_document_urls
            .insert(id, "https://site.test/dossier/42?vue=detail#autre".into());
        assert!(m.handle_event(&mut b, &st, (id, signal()), 4, true));
        assert_eq!(m.pending_effects, vec![TabSideEffect::ActiveRouteChanged]);
        assert!(b.tab(id).unwrap().protection.form_dirty);
        // Navigation réelle (UrlChanged vers un autre document) : sortie du plein écran conservée.
        m.pending_effects.clear();
        let nav = EngineEvent::UrlChanged {
            tab: id,
            url: "https://site.test/ailleurs".into(),
        };
        assert!(m.handle_event(&mut b, &st, (id, nav), 5, true));
        assert!(m.pending_effects.contains(&TabSideEffect::ActiveUrlChanged));
        assert!(!m
            .pending_effects
            .contains(&TabSideEffect::ActiveRouteChanged));
    }

    #[test]
    fn private_engine_events_update_the_tab_without_visiting_history() {
        let mut browser = BrowserState::new_with_defaults(0);
        let id = browser.open_url_in_new_tab("https://initial.example/", 1);
        let mut manager = manager_with_reader(id);
        let storage = Storage::open_in_memory().unwrap();
        let private_url = "https://private.example/";
        assert!(manager.handle_event(
            &mut browser,
            &storage,
            (
                id,
                EngineEvent::UrlChanged {
                    tab: id,
                    url: private_url.into()
                }
            ),
            2,
            false
        ));
        assert!(manager.handle_event(
            &mut browser,
            &storage,
            (
                id,
                EngineEvent::TitleChanged {
                    tab: id,
                    title: "Privé".into()
                }
            ),
            3,
            false
        ));
        assert!(storage.recent_history(10).unwrap().is_empty());
        assert_eq!(browser.tab(id).unwrap().title, "Privé");
        let public_url = "https://public.example/";
        assert!(manager.handle_event(
            &mut browser,
            &storage,
            (
                id,
                EngineEvent::UrlChanged {
                    tab: id,
                    url: public_url.into()
                }
            ),
            4,
            true
        ));
        assert_eq!(storage.recent_history(10).unwrap()[0].url, public_url);
    }

    #[test]
    fn default_zoom_applies_to_new_and_restored_tabs_and_preserves_custom_zoom() {
        let before = AppSettings {
            default_zoom: 110,
            ..AppSettings::default()
        };
        let mut browser = restore_browser_with_id_base(None, before, Vec::new(), 1, 0);
        let first = browser.active_tab.unwrap();
        assert_eq!(browser.tab(first).unwrap().zoom_factor, 1.1);
        let second = open_tab(&mut browser, "https://example.org", 1);
        browser.set_active_zoom(0.9);
        let after = AppSettings {
            default_zoom: 125,
            ..AppSettings::default()
        };
        manager_with_reader(second).apply_settings(&mut browser, &after);
        assert_eq!(browser.tab(first).unwrap().zoom_factor, 1.25);
        assert_eq!(browser.tab(second).unwrap().zoom_factor, 0.9);
        let restored = restore_browser_with_id_base(
            Some(session_from_browser(&browser)),
            after,
            Vec::new(),
            1,
            2,
        );
        assert!(restored.tabs.iter().all(|tab| tab.zoom_factor == 1.25));
    }

    #[test]
    fn apply_navigation_resets_protection_before_a_renderer_is_available() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        m.drop_tab(id);
        let url = b.tab(id).unwrap().url.clone();
        let protection = &mut b.tabs[0].protection;
        protection.form_dirty = true;
        protection.audio_playing = true;
        b.navigate_active(&url, 1);
        m.apply_navigation(&mut b, &mut UiState::default());
        let protection = &b.tab(id).unwrap().protection;
        assert!(!protection.form_dirty && !protection.audio_playing);
    }

    #[test]
    fn find_results_are_forwarded_only_for_the_active_tab() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        let results = EngineEvent::FindResults {
            tab: id,
            current: 2,
            total: 14,
        };
        assert!(m.handle_event(&mut b, &st, (id, results.clone()), 1, true));
        assert_eq!(
            m.pending_effects,
            vec![TabSideEffect::FindResults {
                current: 2,
                total: 14
            }]
        );
        m.pending_effects.clear();
        b.open_new_tab(2);
        assert!(!m.handle_event(&mut b, &st, (id, results), 3, true));
        assert!(m.pending_effects.is_empty());
    }

    #[test]
    fn new_window_requests_only_open_http_urls() {
        let mut b = BrowserState::new_with_defaults(0);
        let id = b.active_tab.unwrap();
        let mut m = manager_with_reader(id);
        let st = Storage::open_in_memory().unwrap();
        for url in ["", "about:blank", "file:///tmp/index.html"] {
            let event = EngineEvent::NewWindowRequested {
                tab: id,
                url: url.into(),
            };
            assert!(!m.handle_event(&mut b, &st, (id, event), 1, true));
        }
        assert_eq!(b.tabs.len(), 1);
        for url in ["http://a.com/", "https://a.com/"] {
            let event = EngineEvent::NewWindowRequested {
                tab: id,
                url: url.into(),
            };
            assert!(m.handle_event(&mut b, &st, (id, event), 2, true));
            assert_eq!(b.active_tab_meta().unwrap().url, url);
            assert_eq!(
                m.pending_effects.pop(),
                b.active_tab.map(TabSideEffect::TabCreated)
            );
        }
        assert_eq!(b.tabs.len(), 3);
        m.drop_tab(id);
        let event = EngineEvent::NewWindowRequested {
            tab: id,
            url: "https://a.com".into(),
        };
        assert!(!m.handle_event(&mut b, &st, (id, event), 3, true));
        assert_eq!(b.tabs.len(), 3);
    }

    #[test]
    fn fullscreen_events_identify_the_originating_tab() {
        let mut b = BrowserState::new_with_defaults(0);
        let tab = b.active_tab.unwrap();
        let mut m = manager_with_reader(tab);
        let st = Storage::open_in_memory().unwrap();
        for active in [true, false] {
            let event = EngineEvent::FullscreenChanged { tab, active };
            assert_eq!(event_tab_id(&event), Some(tab));
            assert!(m.handle_event(&mut b, &st, (tab, event), 1, true));
            assert_eq!(
                m.pending_effects.pop(),
                Some(TabSideEffect::FullscreenChanged { tab, active })
            );
        }
    }

    #[test]
    fn pip_and_video_events_keep_their_webview_source() {
        let mut b = BrowserState::new_with_defaults(0);
        let source = b.open_url_in_new_tab("https://example.com/video", 1);
        b.open_new_tab(2);
        let mut manager = manager_with_reader(source);
        let storage = Storage::open_in_memory().unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        manager.webview_events.insert(source, rx);
        for (event, expected) in [
            (
                EngineEvent::VideoPresenceChanged(true),
                TabSideEffect::VideoPresence {
                    tab: source,
                    present: true,
                },
            ),
            (
                EngineEvent::Pip(PipAction::Enter),
                TabSideEffect::Pip {
                    tab: source,
                    action: PipAction::Enter,
                },
            ),
            (
                EngineEvent::Pip(PipAction::FocusTab),
                TabSideEffect::Pip {
                    tab: source,
                    action: PipAction::FocusTab,
                },
            ),
        ] {
            tx.send(event).unwrap();
            let routed = manager.try_event().unwrap();
            assert_eq!(routed.0, source);
            assert!(manager.handle_event(&mut b, &storage, routed, 3, true));
            assert_eq!(manager.pending_effects.pop(), Some(expected));
        }
        let action = PipAction::AspectRatio {
            width: 2560,
            height: 1080,
        };
        tx.send(EngineEvent::Pip(action)).unwrap();
        let routed = manager.try_event().unwrap();
        assert_eq!(routed.0, source);
        assert!(!manager.handle_event(&mut b, &storage, routed, 4, true));
        assert_eq!(
            manager.pending_effects.pop(),
            Some(TabSideEffect::Pip {
                tab: source,
                action
            })
        );
        manager.drop_tab(source);
        assert!(tx.send(EngineEvent::Pip(PipAction::Exit)).is_err());
    }

    #[test]
    fn pip_enter_resets_geometry_after_a_replacement_or_reopening() {
        let mut b = BrowserState::new_with_defaults(0);
        let source = b.open_url_in_new_tab("https://example.com/video", 1);
        let mut manager = manager_with_reader(source);
        let storage = Storage::open_in_memory().unwrap();
        let mut ui = UiState::default();
        let moved = Rect {
            x: 10.0,
            y: 120.0,
            width: 512.0,
            height: 288.0,
        };

        assert!(manager.enter_pip(&mut b, &mut ui, source));
        ui.pip_corner = PipCorner::TopLeft;
        ui.pip_aspect = 2560.0 / 1080.0;
        ui.pip_custom_rect = Some(moved);
        assert!(manager.handle_event(
            &mut b,
            &storage,
            (source, EngineEvent::Pip(PipAction::Enter)),
            2,
            true
        ));
        assert_eq!(
            manager.pending_effects.pop(),
            Some(TabSideEffect::Pip {
                tab: source,
                action: PipAction::Enter
            })
        );
        assert!(manager.enter_pip(&mut b, &mut ui, source));
        assert_eq!(
            (ui.pip_corner, ui.pip_custom_rect),
            (PipCorner::BottomRight, None)
        );
        assert_eq!(ui.pip_aspect, DEFAULT_PIP_ASPECT);

        ui.pip_corner = PipCorner::BottomLeft;
        ui.pip_aspect = 9.0 / 16.0;
        ui.pip_custom_rect = Some(moved);
        manager.stop_pip(&mut b, &mut ui, source, true);
        assert_eq!(
            (ui.pip_tab, ui.pip_corner, ui.pip_custom_rect),
            (None, PipCorner::BottomRight, None)
        );
        assert_eq!(ui.pip_aspect, DEFAULT_PIP_ASPECT);
        assert!(manager.enter_pip(&mut b, &mut ui, source));
        assert_eq!(
            (ui.pip_corner, ui.pip_custom_rect),
            (PipCorner::BottomRight, None)
        );
    }

    #[test]
    fn sync_visible_never_hides_a_detached_pip_tab() {
        let active = TabId(1);
        let detached = TabId(2);
        let inline = TabId(3);
        let background = TabId(4);
        let panes = [(active, Rect::default())];

        // L'onglet en PiP détaché n'est jamais masqué par sync_visible, même sans PiP inline.
        assert!(!tab_should_hide_in_sync_visible(
            active,
            &panes,
            None,
            Some(detached)
        ));
        assert!(!tab_should_hide_in_sync_visible(
            detached,
            &panes,
            None,
            Some(detached)
        ));
        assert!(tab_should_hide_in_sync_visible(
            background,
            &panes,
            None,
            Some(detached)
        ));
        // Un PiP inline reste protégé lorsqu'il n'est pas masqué ; les autres sont masqués.
        assert!(!tab_should_hide_in_sync_visible(
            inline,
            &panes,
            Some(inline),
            Some(detached)
        ));
        assert!(tab_should_hide_in_sync_visible(
            inline,
            &panes,
            None,
            Some(detached)
        ));
        // Même si aucun panneau n'est affiché (ex. repli inline d'un menu), le PiP détaché reste intouché.
        assert!(!tab_should_hide_in_sync_visible(
            detached,
            &[],
            None,
            Some(detached)
        ));
    }

    #[test]
    fn pip_survives_memory_actions_and_is_cleared_on_replacement_navigation_transfer_and_close() {
        let mut b = BrowserState::new_with_defaults(0);
        let first = b.open_url_in_new_tab("https://example.com/first", 1);
        let second = b.open_url_in_new_tab("https://example.com/second", 2);
        let mut manager = manager_with_reader(first);
        let mut ui = UiState::default();

        assert!(manager.enter_pip(&mut b, &mut ui, first));
        assert_eq!(ui.pip_tab, Some(first));
        assert!(b.tab(first).unwrap().protection.pip);
        assert!(!manager.apply_memory_action(&mut b, MemoryAction::Throttle(first)));
        assert!(!manager.apply_memory_action(&mut b, MemoryAction::Hibernate(first)));

        assert!(manager.enter_pip(&mut b, &mut ui, second));
        manager.stop_pip(&mut b, &mut ui, first, false);
        assert_eq!(ui.pip_tab, Some(second));
        assert!(!b.tab(first).unwrap().protection.pip);
        assert!(b.tab(second).unwrap().protection.pip);
        b.navigate_active("https://example.com/next", 3);
        manager.apply_navigation(&mut b, &mut ui);
        assert_eq!(ui.pip_tab, None);
        assert!(!b.tab(second).unwrap().protection.pip);

        assert!(manager.enter_pip(&mut b, &mut ui, first));
        let moved = manager.detach(&mut b, &mut ui, first, 4).unwrap();
        assert_eq!(ui.pip_tab, None);
        assert!(!moved.protection.pip);
        let mut target = BrowserState::with_id_base(100, 4);
        target.adopt_tab(moved, None, true, 4);
        assert!(!target.tab(first).unwrap().protection.pip);
        let mut target_ui = UiState::default();
        assert!(manager.enter_pip(&mut target, &mut target_ui, first));
        assert!(manager.close(&mut target, &mut target_ui, first, 5));
        assert_eq!(target_ui.pip_tab, None);
        assert!(target.tab(first).is_none());
    }

    #[test]
    fn closing_a_foreign_tab_keeps_its_renderer_alive() {
        let mut b = BrowserState::with_id_base(1, 0);
        let foreign = TabId((2 << 32) | 1);
        let mut m = manager_with_reader(foreign);
        assert!(!m.close(&mut b, &mut UiState::default(), foreign, 1));
        assert!(m.live.contains_key(&foreign));
        assert_eq!(b.active_tab, Some(TabId(1)));
    }

    #[test]
    fn soft_budget_needs_a_fresh_sample_and_waits_for_memory_to_settle() {
        let mut b = BrowserState::new_empty_with_id_base(1);
        let background = b.open_url_in_new_tab("https://a.example", 0);
        let active = b.open_url_in_new_tab("https://b.example", 0);
        let mut manager = manager_with_reader(active);
        let mut evaluate = |now, total| {
            manager.memory_actions(
                [&mut b],
                now,
                MemoryPressure::Normal,
                900 << 20,
                total,
                &MemoryPolicy::default(),
            )
        };
        let high = Some(1500 << 20);
        let throttle = [MemoryAction::Throttle(background)];
        let hibernate = [MemoryAction::Hibernate(background)];
        // Délais dérivés de la politique (grâce 60 s, hibernation 300 s) : la libération souple
        // n'intervient qu'après la grâce et bien avant l'hibernation normale.
        let policy = MemoryPolicy::default();
        let grace = policy.min_protect_after_active_ms;
        assert!(grace + 3_000 + SOFT_MEMORY_SETTLE_MS < policy.hibernate_after_ms);
        assert_eq!(evaluate(grace - 1, high), throttle);
        assert_eq!(evaluate(grace + 1_000, None), throttle);
        assert_eq!(evaluate(grace + 2_000, Some(1000 << 20)), throttle);
        assert_eq!(evaluate(grace + 3_000, high), hibernate);
        // Le même état est délibérément présenté à nouveau sans exécuter les actions.
        assert_eq!(
            evaluate(grace + 3_000 + SOFT_MEMORY_SETTLE_MS - 1, high),
            throttle
        );
        assert_eq!(
            evaluate(grace + 3_000 + SOFT_MEMORY_SETTLE_MS, high),
            hibernate
        );
    }

    #[test]
    fn soft_budget_does_not_add_to_normal_hibernations_or_touch_visible_windows() {
        let policy = MemoryPolicy {
            max_live_webviews: 4,
            ..MemoryPolicy::default()
        };
        // `oldest` dépasse le délai d'hibernation ; `other` a passé la grâce (candidat souple)
        // sans atteindre ce délai : seule l'hibernation normale doit être émise.
        let now = policy.hibernate_after_ms + 5_000;
        let other_since = now - (policy.min_protect_after_active_ms + 5_000);
        assert!(now - other_since < policy.hibernate_after_ms);
        let mut first = BrowserState::new_empty_with_id_base(1);
        let oldest = first.open_url_in_new_tab("https://a.example", 0);
        let other = first.open_url_in_new_tab("https://b.example", other_since);
        let active = first.open_url_in_new_tab("https://c.example", other_since);
        let mut second = BrowserState::new_empty_with_id_base(100);
        second.open_url_in_new_tab("https://d.example", 0);
        let mut manager = manager_with_reader(active);
        let actions = manager.memory_actions(
            [&mut first, &mut second],
            now,
            MemoryPressure::Normal,
            1200 << 20,
            Some(1500 << 20),
            &policy,
        );
        assert_eq!(
            actions,
            [
                MemoryAction::Throttle(other),
                MemoryAction::Hibernate(oldest)
            ]
        );
    }

    #[test]
    fn memory_budget_keeps_all_windows_active_even_under_critical_pressure() {
        let mut first = BrowserState::with_id_base(1, 0);
        let background = first.open_url_in_new_tab("https://a.com", 0);
        first.open_url_in_new_tab("https://b.com", 0);
        let mut second = BrowserState::with_id_base(100, 0);
        let active = second.open_url_in_new_tab("https://c.com", 0);
        let policy = MemoryPolicy {
            max_live_webviews: 1,
            ..MemoryPolicy::default()
        };
        let mut m = manager_with_reader(active);
        let after_grace = MemoryPolicy::default().min_protect_after_active_ms + 1_000;
        for pressure in [MemoryPressure::Normal, MemoryPressure::Critical] {
            let actions = m.memory_actions(
                [&mut first, &mut second],
                after_grace,
                pressure,
                0,
                None,
                &policy,
            );
            let expected = if pressure == MemoryPressure::Critical {
                MemoryAction::Hibernate(background)
            } else {
                MemoryAction::Throttle(background)
            };
            assert_eq!(actions, vec![expected]);
            assert!(!second.tab(active).unwrap().protection.media_capture);
        }
    }

    #[test]
    fn visible_split_panes_are_protected_by_the_governor_and_when_applying_actions() {
        let mut browser = BrowserState::new_empty_with_id_base(1);
        let ids: Vec<_> = (0..5)
            .map(|i| browser.open_url_in_new_tab(&format!("https://{i}.example"), 0))
            .collect();
        browser.split_tabs_together(&ids[..4], None, 0);
        let mut manager = manager_with_reader(ids[0]);
        let actions = manager.memory_actions(
            [&mut browser],
            200_000,
            MemoryPressure::Critical,
            0,
            None,
            &MemoryPolicy::default(),
        );
        assert_eq!(actions, [MemoryAction::Hibernate(ids[4])]);
        for &tab in &ids[..4] {
            assert_eq!(browser.tab(tab).unwrap().last_active_ms, 200_000);
            assert!(!manager.apply_memory_action(&mut browser, MemoryAction::Throttle(tab)));
            assert!(!manager.apply_memory_action(&mut browser, MemoryAction::Hibernate(tab)));
        }
    }

    #[test]
    fn pane_activation_is_routed_with_the_source_tab() {
        let storage = Storage::open_in_memory().unwrap();
        let mut browser = BrowserState::with_id_base(1, 0);
        let tab = browser.open_url_in_new_tab("https://pane.example", 0);
        let mut manager = manager_with_reader(tab);
        let event = EngineEvent::PaneActivated { tab };
        assert_eq!(event_tab_id(&event), Some(tab));
        assert!(!manager.handle_event(&mut browser, &storage, (tab, event), 1, false));
        assert_eq!(manager.pending_effects, [TabSideEffect::PaneActivated(tab)]);
    }

    #[test]
    fn split_session_keeps_independent_groups_and_rejects_invalid_indices() {
        use imagine_core::SplitLayout;

        let mut browser = BrowserState::new_empty_with_id_base(1);
        let ids: Vec<_> = (0..5)
            .map(|i| browser.open_url_in_new_tab(&format!("https://{i}.example"), 0))
            .collect();
        let first = browser
            .split_tabs_together(&ids[..2], Some(SplitLayout::TwoRows), 1)
            .unwrap();
        browser.set_split_ratios(first, 0.62, 0.5);
        browser.activate_split_pane(ids[1], 1);
        browser
            .split_tabs_together(&ids[2..], Some(SplitLayout::OnePlusTwo), 1)
            .unwrap();
        browser.activate_split_pane(ids[3], 1);
        let saved = session_from_browser(&browser);
        let mut damaged = saved.clone();
        let mut invalid = damaged.split_groups[0].clone();
        invalid.pane_indices[0] = 100;
        damaged.split_groups.insert(0, invalid);
        damaged.split_groups.push(damaged.split_groups[1].clone());
        let restored =
            restore_browser_with_id_base(Some(damaged), AppSettings::default(), Vec::new(), 100, 2);
        assert_eq!(session_from_browser(&restored), saved);
        assert_eq!(
            restored.visible_tabs(),
            [TabId(102), TabId(103), TabId(104)]
        );
        assert_eq!(restored.tab(TabId(101)).unwrap().lifecycle, Lifecycle::Lazy);
    }

    #[test]
    fn restoring_windows_keeps_tab_ids_in_their_own_ranges() {
        let session = SavedSession {
            tabs: vec![saved("https://a.com", EngineKind::WebView, false)],
            active_index: 0,
            split_groups: Vec::new(),
        };
        let a = (1_u64 << 32) | 1;
        let b = (2_u64 << 32) | 1;
        let mut first = restore_browser_with_id_base(
            Some(session.clone()),
            AppSettings::default(),
            Vec::new(),
            a,
            0,
        );
        let mut second =
            restore_browser_with_id_base(Some(session), AppSettings::default(), Vec::new(), b, 0);
        assert_eq!(first.active_tab, Some(TabId(a)));
        assert_eq!(second.active_tab, Some(TabId(b)));
        let tab = first.detach_tab(TabId(a), 1).unwrap();
        second.adopt_tab(tab, None, true, 1);
        assert_eq!(second.active_tab, Some(TabId(a)));
        assert_eq!(first.open_new_tab(2), TabId(a + 1));
        assert_eq!(second.open_new_tab(2), TabId(b + 1));
    }

    #[test]
    fn restore_marks_inactive_tabs_lazy() {
        let s = SavedSession {
            tabs: vec![
                saved("https://a.com", EngineKind::WebView, true),
                saved("imagine://newtab", EngineKind::Native, false),
                saved("https://b.com", EngineKind::Reader, false),
            ],
            active_index: 2,
            split_groups: Vec::new(),
        };
        let b = restore_browser_with_id_base(Some(s), AppSettings::default(), Vec::new(), 1, 5);
        assert_eq!(b.tabs.len(), 3);
        assert_eq!(b.active_tab, Some(TabId(3)));
        assert_eq!(b.tabs[0].lifecycle, Lifecycle::Lazy);
        assert!(b.tabs[0].protection.pinned);
        assert_eq!(b.tabs[1].lifecycle, Lifecycle::Live);
        assert_eq!(b.tabs[1].engine, EngineKind::Native);
        assert_eq!(b.tabs[2].lifecycle, Lifecycle::Live);
        assert_eq!(b.tabs[2].engine, EngineKind::Reader);
        assert_eq!(b.tabs[0].scroll_y, 120.0);
    }

    #[test]
    fn session_roundtrip() {
        let mut b = BrowserState::new_with_defaults(0);
        b.open_url_in_new_tab("github.com", 1);
        let c = b.open_url_in_new_tab("rust-lang.org", 2);
        b.toggle_pin(c);
        let s = session_from_browser(&b);
        assert_eq!(s.active_index, 2);
        let r = restore_browser_with_id_base(
            Some(s.clone()),
            b.settings.clone(),
            b.shortcuts.clone(),
            1,
            9,
        );
        assert_eq!(session_from_browser(&r), s);
        assert_eq!(
            r.tabs
                .iter()
                .filter(|t| t.lifecycle == Lifecycle::Lazy)
                .count(),
            1
        );
    }

    #[test]
    fn empty_or_missing_session_gives_defaults() {
        let b = restore_browser_with_id_base(None, AppSettings::default(), Vec::new(), 1, 0);
        assert_eq!(b.tabs.len(), 1);
        let b = restore_browser_with_id_base(
            Some(SavedSession {
                tabs: vec![],
                active_index: 3,
                split_groups: Vec::new(),
            }),
            AppSettings::default(),
            Vec::new(),
            1,
            0,
        );
        assert_eq!(b.tabs.len(), 1);
    }

    #[test]
    fn active_index_is_clamped() {
        let s = SavedSession {
            tabs: vec![saved("https://a.com", EngineKind::WebView, false)],
            active_index: 42,
            split_groups: Vec::new(),
        };
        let b = restore_browser_with_id_base(Some(s), AppSettings::default(), Vec::new(), 1, 0);
        assert_eq!(b.active_tab, Some(TabId(1)));
    }

    #[test]
    fn webview_regains_native_focus_on_same_tab_after_menu_or_dialog_closes() {
        // Tab 1 (WebView) reçoit initialement le focus.
        let initial = decide_sync_focus(
            None,
            Some(TabId(1)),
            false,
            false,
            true,
            Some(EngineKind::WebView),
            true,
        );
        assert_eq!(initial, SyncFocusDecision::FocusWebView(TabId(1)));

        // Un menu/dialogue s'ouvre : la chrome retient le focus -> la mémorisation est purgée.
        let paused = decide_sync_focus(
            Some(TabId(1)),
            Some(TabId(1)),
            false,
            true,
            true,
            Some(EngineKind::WebView),
            true,
        );
        assert_eq!(paused, SyncFocusDecision::Clear);

        // À la fermeture du menu/dialogue (focused_tab = None), le MÊME onglet WebView
        // doit recevoir explicitement le focus natif.
        let restored = decide_sync_focus(
            None,
            Some(TabId(1)),
            false,
            false,
            true,
            Some(EngineKind::WebView),
            true,
        );
        assert_eq!(restored, SyncFocusDecision::FocusWebView(TabId(1)));
    }
}
