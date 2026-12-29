//! État d'interface (Omnibox, menu, formulaire de raccourci) et actions de clic.

use std::collections::HashMap;

use imagine_core::catalog::CatalogItem;
use imagine_core::extensions::{ExtensionManifest, InstalledExtension};
use imagine_core::webextensions::WebExtension;
use imagine_core::{
    AccentColor, BookmarksBarMode, InternalPage, LayoutMode, PipCorner, SearchEngineId,
    SplitDividerKind, SplitEdge, SplitGroupId, SplitLayout, TabId, ThemeMode, UpdateStatus,
};
use imagine_engine::Rect;
use imagine_search::Suggestion;

use crate::onboarding::{OnboardingImportSource, OnboardingState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformChrome {
    MacOs,
    Windows,
}

impl PlatformChrome {
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::MacOs
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MainSubmenu {
    Bookmarks,
    History,
    Passwords,
    MoreTools,
    Help,
}

/// Focus clavier courant dans le menu principal ⋯ ou l'un de ses sous-menus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MainMenuFocus {
    /// Index 0-based dans les entrées focalisables du menu principal.
    /// Pour la ligne Zoom, `zoom_slot` vaut `0..=3` (−, 100 %, +, ⛶).
    Main { index: usize, zoom_slot: u8 },
    /// Sous-menu ouvert et index 0-based dans ses entrées focalisables.
    Submenu { submenu: MainSubmenu, index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsSection {
    General,
    SearchEngine,
    #[default]
    Appearance,
    Bookmarks,
    Privacy,
    Downloads,
    Languages,
    About,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BookmarkDragSurface {
    Bar,
    Manager,
}

/// Onglet actif de la page `imagine://extensions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExtensionsView {
    #[default]
    Installed,
    Catalog,
}

/// Métadonnées vérifiées lorsqu'un consentement porte sur une entrée du catalogue « Imagine Store ».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingCatalogConsent {
    pub sha256: String,
    pub updating_from: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BookmarkDragPreview {
    pub bookmark_id: i64,
    pub label: String,
    pub monogram: String,
    pub surface: BookmarkDragSurface,
    pub cursor: (f32, f32),
    pub grab_offset: (f32, f32),
    pub size: (f32, f32),
    pub target_index: Option<usize>,
    pub target_folder_drop: Option<i64>,
}

impl BookmarkDragPreview {
    pub fn rect(&self) -> Rect {
        crate::draw::r(
            self.cursor.0 - self.grab_offset.0,
            self.cursor.1 - self.grab_offset.1,
            self.size.0,
            self.size.1,
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkPopoverState {
    pub bookmark_id: i64,
    pub title: String,
    pub folder_id: i64,
    pub is_new: bool,
    pub folder_menu_open: bool,
}

impl BookmarkPopoverState {
    pub fn insert(&mut self, text: &str) {
        self.title.push_str(&clean(text));
    }

    pub fn backspace(&mut self) {
        self.title.pop();
    }

    pub fn clear(&mut self) {
        self.title.clear();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    ActivateTab(TabId),
    CloseTab(TabId),
    NewTab,
    NewWindow,
    DetachTabToNewWindow(TabId),
    MoveTabToWindow {
        tab: TabId,
        window_key: u32,
    },
    OpenUrlInNewWindow(String),
    DragCurrentUrl,
    GoBack,
    GoForward,
    Reload,
    OpenOmnibox,
    OpenNewTabSearch,
    CloseOmnibox,
    SelectSuggestion(usize),
    OpenUrl(String),
    OpenAddShortcut,
    SubmitAddShortcut,
    CancelAddShortcut,
    FocusAddShortcutTitle,
    FocusAddShortcutUrl,
    RemoveShortcut(String),
    ToggleLayout,
    SetLayout(LayoutMode),
    ToggleMenu,
    CheckForUpdates,
    InstallUpdate,
    CycleTheme,
    SetTheme(ThemeMode),
    OpenInternalPage(InternalPage),
    ToggleReaderMode,
    TogglePip,
    ToggleTabPip(TabId),
    ClosePip,
    FocusPipTab,
    CyclePipCorner,
    HibernateTab(TabId),
    TogglePinTab(TabId),
    ToggleAdblock,
    ToggleGoogleSuggestions,
    AdjustMaxLiveWebviews(i32),
    WindowMinimize,
    WindowMaximize,
    WindowClose,
    StartWindowDrag,
    /// Consomme un clic sur le fond d'un panneau (ne ferme rien).
    NoOp,
    StopLoading,
    ToggleBookmark,
    DeleteBookmark(i64),
    OpenBookmark {
        id: i64,
        url: String,
    },
    OpenEditBookmarkPopover(i64),
    OpenBookmarkRowMenu(i64),
    DeleteHistoryEntry(i64),
    ClearHistory,
    FocusHistorySearch,
    SavePendingPassword,
    DismissPendingPassword,
    AutofillPassword(i64),
    TogglePasswordPicker,
    ToggleRevealPassword(i64),
    CopyPassword(i64),
    DeletePassword(i64),
    OpenAddPassword,
    CancelAddPassword,
    SubmitAddPassword,
    FocusAddPasswordField(u8),
    OpenFindInPage,
    CloseFindInPage,
    FindNext,
    FindPrev,
    ResetZoom,
    /// Hiberne tous les onglets inactifs non protégés (bouton « Libérer RAM »).
    HibernateAllBackground,
    ToggleEcoMode,
    DuplicateTab(TabId),
    CloseOtherTabs(TabId),
    OpenUrlInNewTab(String),
    SearchGoogleInNewTab(String),
    CopyText(String),
    PasteIntoOmnibox,
    PasteAndGo,
    PasteIntoPage,
    ReplaceMisspelledWord(String),
    CloseContextMenu,
    /// Importe le profil du navigateur détecté à l'index donné.
    ImportBrowserProfile(usize),
    OpenGooglePasswordManager,
    ImportPasswordsCsv,
    ImportCookiesFile,
    ImportBookmarksHtml,
    OpenOnboarding,
    OnboardingNext,
    OnboardingBack,
    OnboardingSkip,
    OnboardingFinish,
    OnboardingDismiss,
    OnboardingSelectImportSource(OnboardingImportSource),
    OnboardingToggleImportBookmarks,
    OnboardingToggleImportHistory,
    OnboardingToggleImportPasswords,
    OnboardingRunImport,
    RequestDefaultBrowser,
    ToggleLaunchAtLogin,
    ToggleRestoreTabs,
    ToggleOsKeychainSync,
    LookupOsKeychain,
    ImportFromOsKeychain,
    NewPrivateWindow,
    HoverMainSubmenu(MainSubmenu),
    KeepSubmenuOpen,
    ZoomIn,
    ZoomOut,
    ToggleWindowFullscreen,
    PrintPage,
    SavePage,
    CreateShortcutFromActive,
    TakeScreenshot,
    OpenDevTools,
    ViewPageSource,
    OpenCustomize,
    CloseCustomize,
    OpenSettingsSection(SettingsSection),
    /// Index dans `BrowserState::closed_tabs`, en ordre de stockage.
    ReopenClosedTabAt(usize),
    BookmarkAllTabs,
    OpenHelpCenter,
    ReportIssue,
    OpenWhatsNew,
    QuitApp,
    SetAccent(AccentColor),
    ToggleHomeButton,
    ToggleDownloadsButton,
    ToggleBookmarksBar,
    SetBookmarksBarMode(BookmarksBarMode),
    ToggleChromeTranslucency,
    SetChromeOpacity(u8),
    DragChromeOpacitySlider,
    ToggleNewTabShortcuts,
    ToggleNewTabTintedBg,
    ResetAppearanceDefaults,
    GoHome,
    SetSearchEngine(SearchEngineId),
    ToggleAutocompleteUrls,
    CycleFontSize,
    CycleDefaultZoom,
    ToggleThirdPartyCookies,
    CycleSafeBrowsing,
    ToggleAlwaysHttps,
    ToggleDoNotTrack,
    CycleStartupBehavior,
    ClearBrowsingData,
    FocusSettingsSearch,
    FocusBookmarkPopoverTitle,
    OpenBookmarkPopover,
    CloseBookmarkPopover,
    RemovePopoverBookmark,
    TogglePopoverFolderMenu,
    SetPopoverBookmarkFolder(i64),
    OpenBookmarkBarFolder {
        folder_id: i64,
        anchor_x: f32,
    },
    HoverBookmarkSubfolder(i64),
    OpenFolderInTabs(i64),
    OpenFolderInNewWindow(i64),
    ToggleSidebarFolder(i64),
    SelectBookmarkFolder(i64),
    FocusBookmarksSearch,
    ToggleSelectBookmark(i64),
    ToggleSelectAllBookmarks,
    ClearBookmarkSelection,
    OpenSelectedBookmarksInTabs,
    OpenSelectedBookmarksInNewWindow,
    OpenSelectedBookmarksPrivate,
    CopySelectedBookmarksUrls,
    DeleteSelectedBookmarks,
    ToggleMoveBookmarksMenu,
    MoveSelectedBookmarksToFolder(i64),
    OpenAddBookmarkModal,
    CancelAddBookmarkModal,
    FocusAddBookmarkField(u8),
    SubmitAddBookmarkModal,
    OpenNewFolderModal,
    FocusNewFolderField,
    CancelNewFolderModal,
    SubmitNewFolderModal,
    DeleteBookmarkFolder(i64),
    OpenBookmarkFolderInManager(i64),
    ToggleCompactTabsPinned,
    /// Disposition Classique : active ou non le masquage automatique de la rangée d'onglets.
    ToggleClassicTabsAutohide,
    ExpandCompactPill,
    DismissCompactHint,
    ToggleSplitPopover,
    SetSplitLayout(SplitLayout),
    ExitSplitView,
    ActivateSplitPane(TabId),
    CloseSplitGroup(SplitGroupId),
    StartSplitDividerDrag(usize),
    PaneGoBack(TabId),
    PaneReload(TabId),
    PaneStopLoading(TabId),
    PaneOpenOmnibox(TabId),
    TogglePaneMenu(TabId),
    SwapSplitPaneNext(TabId),
    OpenSplitPopoverFromPane,
    DetachSplitPane(TabId),
    CloseSplitPane(TabId),
    SplitTabWithActive {
        tab: TabId,
        edge: SplitEdge,
    },
    SplitPickerChooseTab {
        picker: TabId,
        chosen: TabId,
    },
    SplitPickerFocusInput(TabId),
    /// Ouvre le sélecteur de fichier d'extension (hors navigation privée).
    AddExtension,
    ConfirmExtensionInstall,
    CancelExtensionInstall,
    /// Active/désactive l'extension portant cet identifiant.
    ToggleExtension(String),
    /// Demande la confirmation de suppression de l'extension `id`.
    RequestRemoveExtension(String),
    ConfirmRemoveExtension,
    CancelRemoveExtension,
    /// Affiche la page `n` (0-based) de la liste des extensions installées ou du catalogue.
    ExtensionsPage(usize),
    /// Affiche la page `n` (0-based) des droits dans la fenêtre de consentement.
    ExtensionConsentPage(usize),
    /// Bascule entre les vues `Installées` et `Catalogue` de `imagine://extensions`.
    SetExtensionsView(ExtensionsView),
    /// Demande l'installation ou la mise à jour vérifiée de l'extension du catalogue `id`.
    InstallCatalogExtension(String),
    OpenDownload(u64),
    OpenDownloadFolder(u64),
    RetryDownload(u64),
    RemoveDownload(u64),
    /// Exécute l'action destructive décrite par `UiState::pending_confirmation`.
    ConfirmPendingAction,
    /// Referme la confirmation sans rien effacer.
    CancelConfirmation,
}

impl UiAction {
    /// Commande qui supprime une donnée : elle porte la couleur `danger` partout où elle apparaît
    /// (menus, barres d'actions), qu'elle demande ou non une confirmation.
    pub fn is_deletion(&self) -> bool {
        matches!(
            self,
            Self::DeleteBookmark(_)
                | Self::DeleteSelectedBookmarks
                | Self::DeleteBookmarkFolder(_)
                | Self::RemovePopoverBookmark
                | Self::RemoveShortcut(_)
                | Self::DeletePassword(_)
                | Self::DeleteHistoryEntry(_)
                | Self::ClearHistory
                | Self::ClearBrowsingData
        )
    }

    /// Vrai si l'action correspond à un contrôle interactif atteignable par `Tab`.
    pub fn is_focusable(&self) -> bool {
        !matches!(
            self,
            Self::NoOp
                | Self::StartWindowDrag
                | Self::StartSplitDividerDrag(_)
                | Self::KeepSubmenuOpen
                | Self::HoverMainSubmenu(_)
                | Self::HoverBookmarkSubfolder(_)
                | Self::DragCurrentUrl
        )
    }

    /// Vrai si l'action représente un champ de saisie de texte (hors Omnibox).
    pub fn is_text_input(&self) -> bool {
        matches!(
            self,
            Self::FocusBookmarkPopoverTitle
                | Self::FocusAddBookmarkField(_)
                | Self::FocusNewFolderField
                | Self::FocusAddPasswordField(_)
                | Self::FocusAddShortcutTitle
                | Self::FocusAddShortcutUrl
                | Self::OpenFindInPage
                | Self::FocusHistorySearch
                | Self::FocusSettingsSearch
                | Self::FocusBookmarksSearch
        )
    }

    /// Empreinte stable de l'action pour indexer les transitions (`Toggle`, `Hover`).
    pub fn anim_tag(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::mem::discriminant(self).hash(&mut h);
        match self {
            Self::ActivateTab(id)
            | Self::CloseTab(id)
            | Self::ActivateSplitPane(id)
            | Self::ToggleTabPip(id)
            | Self::HibernateTab(id)
            | Self::TogglePinTab(id) => id.0.hash(&mut h),
            Self::ToggleExtension(id)
            | Self::InstallCatalogExtension(id)
            | Self::RemoveShortcut(id) => id.hash(&mut h),
            Self::OpenBookmark { id, .. }
            | Self::DeleteBookmark(id)
            | Self::OpenBookmarkRowMenu(id)
            | Self::ToggleSelectBookmark(id)
            | Self::SelectBookmarkFolder(id)
            | Self::ToggleSidebarFolder(id) => id.hash(&mut h),
            Self::SetTheme(m) => std::mem::discriminant(m).hash(&mut h),
            Self::SetAccent(a) => std::mem::discriminant(a).hash(&mut h),
            Self::SetLayout(l) => std::mem::discriminant(l).hash(&mut h),
            Self::SetBookmarksBarMode(m) => std::mem::discriminant(m).hash(&mut h),
            Self::OpenInternalPage(p) => std::mem::discriminant(p).hash(&mut h),
            Self::OpenSettingsSection(s) => std::mem::discriminant(s).hash(&mut h),
            _ => {}
        }
        h.finish()
    }
}

/// Nature sémantique d'un message toast (couleur, icône et durée).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

impl ToastTone {
    pub const fn duration(self) -> std::time::Duration {
        match self {
            Self::Info | Self::Success => std::time::Duration::from_millis(2400),
            Self::Warning | Self::Error => std::time::Duration::from_millis(4000),
        }
    }

    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Info => "i",
            Self::Success => "✓",
            Self::Warning => "!",
            Self::Error => "✕",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastMessage {
    pub text: String,
    pub tone: ToastTone,
}

impl ToastMessage {
    pub fn new(text: impl Into<String>, tone: ToastTone) -> Self {
        Self {
            text: text.into(),
            tone,
        }
    }

    pub fn info(text: impl Into<String>) -> Self {
        Self::new(text, ToastTone::Info)
    }

    pub fn success(text: impl Into<String>) -> Self {
        Self::new(text, ToastTone::Success)
    }

    pub fn warning(text: impl Into<String>) -> Self {
        Self::new(text, ToastTone::Warning)
    }

    pub fn error(text: impl Into<String>) -> Self {
        Self::new(text, ToastTone::Error)
    }
}

/// Action destructive suspendue jusqu'à une confirmation explicite.
///
/// Règle : tout effacement irréversible portant sur plusieurs éléments, ou sur une donnée qui ne
/// se retrouve pas ailleurs (un mot de passe), passe par cette étape. Retirer une seule entrée
/// d'historique ou un seul favori reste direct.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingConfirmation {
    ClearHistory,
    ClearBrowsingData,
    DeletePassword {
        id: i64,
        site: String,
        username: String,
    },
    DeleteBookmarks(Vec<i64>),
    DeleteBookmarkFolder {
        id: i64,
        name: String,
        /// Favoris contenus, sous-dossiers compris.
        bookmarks: usize,
        subfolders: usize,
    },
}

/// Ligne d'un menu contextuel.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenuItem {
    pub label: String,
    pub shortcut: Option<String>,
    pub action: UiAction,
    pub disabled: bool,
    pub separator_before: bool,
}

/// Menu contextuel (clic droit) ancré en coordonnées fenêtre.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextMenuState {
    pub x: f32,
    pub y: f32,
    pub items: Vec<ContextMenuItem>,
}

/// Identifiants détectés lors d'une soumission de formulaire, en attente de confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPassword {
    pub origin: String,
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone)]
pub struct HitBox {
    pub rect: Rect,
    pub action: UiAction,
}

pub const DEFAULT_PIP_ASPECT: f32 = 16.0 / 9.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SplitDividerDragVisual {
    pub divider_index: usize,
    pub kind: SplitDividerKind,
    pub ratio_pair: (u8, u8),
    pub snapped: bool,
    pub anchor: (f32, f32),
}

/// Capacité fixe d'export des interrupteurs animés dans [`MotionSnapshot`].
pub const MAX_TOGGLE_ANIMATIONS: usize = 16;

/// Valeurs d'animation transmises à l'interface pour l'image courante.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSnapshot {
    pub main_menu: f32,
    pub omnibox: f32,
    pub dialog: f32,
    pub toast: f32,
    pub find_bar: f32,
    pub password_bar: f32,
    pub page_transition: f32,
    pub tab_indicator: f32,
    pub toggles: [(u64, f32); MAX_TOGGLE_ANIMATIONS],
    pub toggle_count: u8,
}

impl Default for MotionSnapshot {
    fn default() -> Self {
        Self {
            main_menu: 1.0,
            omnibox: 1.0,
            dialog: 1.0,
            toast: 1.0,
            find_bar: 1.0,
            password_bar: 1.0,
            page_transition: 1.0,
            tab_indicator: 1.0,
            toggles: [(0, 0.0); MAX_TOGGLE_ANIMATIONS],
            toggle_count: 0,
        }
    }
}

impl MotionSnapshot {
    /// Progression `[0.0, 1.0]` de l'interrupteur `key`, ou valeur posée selon `on`.
    pub fn toggle_value(&self, key: u64, on: bool) -> f32 {
        let count = usize::from(self.toggle_count).min(self.toggles.len());
        self.toggles[..count]
            .iter()
            .find(|&&(k, _)| k == key)
            .map_or(if on { 1.0 } else { 0.0 }, |&(_, v)| v.clamp(0.0, 1.0))
    }

    pub fn clear_toggles(&mut self) {
        self.toggle_count = 0;
    }

    pub fn set_toggle(&mut self, key: u64, value: f32) {
        let count = usize::from(self.toggle_count).min(self.toggles.len());
        let clamped = value.clamp(0.0, 1.0);
        if let Some(slot) = self.toggles[..count].iter_mut().find(|(k, _)| *k == key) {
            slot.1 = clamped;
            return;
        }
        if count < self.toggles.len() {
            self.toggles[count] = (key, clamped);
            self.toggle_count = (count + 1) as u8;
        }
    }
}

#[derive(Debug, Clone)]
pub struct UiState {
    pub onboarding: Option<OnboardingState>,
    pub content_fullscreen: bool,
    pub pip_tab: Option<TabId>,
    pub pip_corner: PipCorner,
    pub pip_aspect: f32,
    pub pip_custom_rect: Option<Rect>,
    pub active_tab_has_video: bool,
    pub dragging_tab: Option<TabId>,
    /// Position d'insertion dans la liste complète des onglets.
    pub tab_drop_index: Option<usize>,
    pub split_popover_open: bool,
    pub split_pane_menu: Option<(TabId, Rect)>,
    pub split_selected_tabs: Vec<TabId>,
    pub split_drop_edge: Option<SplitEdge>,
    pub split_drop_label: Option<String>,
    pub split_drop_cursor: Option<(f32, f32)>,
    pub split_dragging_divider: Option<SplitDividerDragVisual>,
    pub split_animated_panes: HashMap<TabId, Rect>,
    pub omnibox_open: bool,
    pub omnibox_from_newtab: bool,
    pub omnibox_input: String,
    /// Index en `char`, toujours `<= omnibox_input.chars().count()`.
    pub omnibox_cursor: usize,
    pub omnibox_suggestions: Vec<Suggestion>,
    pub omnibox_selected: usize,
    /// Largeur mesurée du texte situé avant le curseur.
    pub omnibox_cursor_x_px: f32,
    /// Tout le texte de l'Omnibox est sélectionné (la prochaine frappe le remplace).
    pub omnibox_all_selected: bool,
    pub menu_open: bool,
    pub update_status: UpdateStatus,
    pub password_picker_open: bool,
    pub password_picker_scroll_y: f32,
    pub active_submenu: Option<MainSubmenu>,
    pub main_menu_focus: Option<MainMenuFocus>,
    pub main_menu_scroll_y: f32,
    pub main_submenu_scroll_y: f32,
    pub open_bookmark_folder: Option<(i64, f32)>,
    pub open_bookmark_subfolder: Option<i64>,
    pub bookmark_dropdown_scroll_y: f32,
    pub bookmark_subfolder_scroll_y: HashMap<i64, f32>,
    pub bookmark_drag: Option<BookmarkDragPreview>,
    pub bookmark_anim_offsets: HashMap<i64, (f32, f32)>,
    pub bookmark_anim_surface: Option<BookmarkDragSurface>,
    pub expanded_sidebar_folders: Vec<i64>,
    pub bookmark_popover: Option<BookmarkPopoverState>,
    pub customize_open: bool,
    pub customize_scroll_y: f32,
    pub settings_section: SettingsSection,
    pub settings_search: String,
    pub settings_search_focused: bool,
    /// Une valeur <= 0 désigne la barre de favoris.
    pub bookmarks_selected_folder: i64,
    pub bookmarks_search: String,
    pub bookmarks_search_focused: bool,
    pub bookmarks_selected_ids: Vec<i64>,
    pub add_bookmark_modal_open: bool,
    pub add_bookmark_title: String,
    pub add_bookmark_url: String,
    pub add_bookmark_field: u8,
    pub new_folder_modal_open: bool,
    pub new_folder_name: String,
    pub move_bookmarks_menu_open: bool,
    pub add_shortcut_open: bool,
    pub add_shortcut_title: String,
    pub add_shortcut_url: String,
    pub add_shortcut_focus_url: bool,
    pub hovered_action: Option<UiAction>,
    pub hover_tooltip_visible: bool,
    pub reader_scroll_y: f32,
    /// Progression de chargement animée, 0.0..=1.0.
    pub load_progress: f32,
    /// Opacité de sortie de la barre de progression (1.0 pendant le chargement, 1.0→0.0 au fondu).
    pub load_progress_alpha: f32,
    pub find_open: bool,
    pub find_query: String,
    pub find_results: Option<(usize, usize)>,
    pub history_search: String,
    pub history_search_focused: bool,
    pub page_scroll_y: f32,
    pub revealed_password: Option<(i64, String)>,
    pub add_password_open: bool,
    pub add_password_origin: String,
    pub add_password_user: String,
    pub add_password_secret: String,
    /// Champ actif : 0 = site, 1 = identifiant, 2 = mot de passe.
    pub add_password_field: u8,
    pub pending_password: Option<PendingPassword>,
    pub toast: Option<ToastMessage>,
    pub context_menu: Option<ContextMenuState>,
    /// Rangée d'onglets temporairement révélée (Compact, ou Classique à onglets masqués).
    pub compact_tabs_revealed: bool,
    /// 0.0 = masqué, 1.0 = affiché (Compact, ou Classique à onglets masqués).
    pub compact_tabs_anim: f32,
    pub compact_reading: bool,
    /// `true` quand la souris survole la pastille réduite pour la ré-agrandir.
    pub compact_pill_expanded: bool,
    /// 0.0 = barre complète, 1.0 = pastille réduite domaine.
    pub compact_pill_anim: f32,
    /// Repli de sécurité si la couche flottante échoue sur WebView.
    pub compact_force_classic: bool,
    pub reduce_transparency: bool,
    /// Extensions installées (affichées par `imagine://extensions`).
    pub extensions: Vec<InstalledExtension>,
    /// WebExtensions MV3 expérimentales, affichées à la suite des extensions Imagine.
    pub webextensions: Vec<WebExtension>,
    /// Catalogue intégré hors ligne « Imagine Store ».
    pub extension_catalog: Vec<CatalogItem>,
    /// Vue active de `imagine://extensions` (`Installées` ou `Catalogue`).
    pub extensions_view: ExtensionsView,
    /// Manifeste lu depuis un fichier ou issu du catalogue, en attente de consentement.
    pub extension_pending: Option<ExtensionManifest>,
    /// Métadonnées du catalogue associées à `extension_pending`, le cas échéant.
    pub extension_pending_catalog: Option<PendingCatalogConsent>,
    /// Paquet MV3 vérifié en attente de consentement, exclusif de `extension_pending`.
    pub webextension_pending: Option<WebExtension>,
    /// Message de statut ou d'erreur de la dernière opération sur les extensions.
    pub extension_status: Option<String>,
    /// Identifiant d'extension dont la suppression attend une confirmation.
    pub extension_pending_remove: Option<String>,
    /// Fenêtre privée : aucune extension, aucune modification.
    pub extension_private: bool,
    /// Page courante (0-based) de la liste des extensions ; bornée au rendu.
    pub extensions_page: usize,
    /// Page courante (0-based) des droits du consentement ; bornée au rendu.
    pub extension_consent_page: usize,
    /// Effacement en attente ; sa boîte de dialogue passe au-dessus de toute l'interface.
    pub pending_confirmation: Option<PendingConfirmation>,
    /// Bouton visé par le clavier dans une confirmation : `false` = « Annuler » (par défaut).
    pub dialog_confirm_focused: bool,
    /// Tout le contenu du champ en cours de saisie est sélectionné (Cmd/Ctrl+A).
    pub field_all_selected: bool,
    /// Action enfoncée au pointeur, déclenchée seulement au relâchement sur la même zone.
    pub pressed_action: Option<UiAction>,
    /// Contrôle actuellement focusé au clavier (parcours Tab / Maj+Tab).
    pub focused_action: Option<UiAction>,
    /// Vrai après une navigation clavier, masqué au prochain clic souris.
    pub keyboard_focus_visible: bool,
    /// Instantané des progressions d'animation calculées par `MotionEngine`.
    pub motion: MotionSnapshot,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            onboarding: None,
            content_fullscreen: false,
            pip_tab: None,
            pip_corner: PipCorner::default(),
            pip_aspect: DEFAULT_PIP_ASPECT,
            pip_custom_rect: None,
            active_tab_has_video: false,
            dragging_tab: None,
            tab_drop_index: None,
            split_popover_open: false,
            split_pane_menu: None,
            split_selected_tabs: Vec::new(),
            split_drop_edge: None,
            split_drop_label: None,
            split_drop_cursor: None,
            split_dragging_divider: None,
            split_animated_panes: HashMap::new(),
            omnibox_open: false,
            omnibox_from_newtab: false,
            omnibox_input: String::new(),
            omnibox_cursor: 0,
            omnibox_suggestions: Vec::new(),
            omnibox_selected: 0,
            omnibox_cursor_x_px: 0.0,
            omnibox_all_selected: false,
            menu_open: false,
            update_status: UpdateStatus::default(),
            password_picker_open: false,
            password_picker_scroll_y: 0.0,
            active_submenu: None,
            main_menu_focus: None,
            main_menu_scroll_y: 0.0,
            main_submenu_scroll_y: 0.0,
            open_bookmark_folder: None,
            open_bookmark_subfolder: None,
            bookmark_dropdown_scroll_y: 0.0,
            bookmark_subfolder_scroll_y: HashMap::new(),
            bookmark_drag: None,
            bookmark_anim_offsets: HashMap::new(),
            bookmark_anim_surface: None,
            expanded_sidebar_folders: Vec::new(),
            bookmark_popover: None,
            customize_open: false,
            customize_scroll_y: 0.0,
            settings_section: SettingsSection::default(),
            settings_search: String::new(),
            settings_search_focused: false,
            bookmarks_selected_folder: 0,
            bookmarks_search: String::new(),
            bookmarks_search_focused: false,
            bookmarks_selected_ids: Vec::new(),
            add_bookmark_modal_open: false,
            add_bookmark_title: String::new(),
            add_bookmark_url: String::new(),
            add_bookmark_field: 0,
            new_folder_modal_open: false,
            new_folder_name: String::new(),
            move_bookmarks_menu_open: false,
            add_shortcut_open: false,
            add_shortcut_title: String::new(),
            add_shortcut_url: String::new(),
            add_shortcut_focus_url: false,
            hovered_action: None,
            hover_tooltip_visible: false,
            reader_scroll_y: 0.0,
            load_progress: 0.0,
            load_progress_alpha: 1.0,
            find_open: false,
            find_query: String::new(),
            find_results: None,
            history_search: String::new(),
            history_search_focused: false,
            page_scroll_y: 0.0,
            revealed_password: None,
            add_password_open: false,
            add_password_origin: String::new(),
            add_password_user: String::new(),
            add_password_secret: String::new(),
            add_password_field: 0,
            pending_password: None,
            toast: None,
            context_menu: None,
            compact_tabs_revealed: false,
            compact_tabs_anim: 0.0,
            compact_reading: false,
            compact_pill_expanded: false,
            compact_pill_anim: 0.0,
            compact_force_classic: false,
            reduce_transparency: false,
            extensions: Vec::new(),
            webextensions: Vec::new(),
            extension_catalog: Vec::new(),
            extensions_view: ExtensionsView::Installed,
            extension_pending: None,
            extension_pending_catalog: None,
            webextension_pending: None,
            extension_status: None,
            extension_pending_remove: None,
            extension_private: false,
            extensions_page: 0,
            extension_consent_page: 0,
            pending_confirmation: None,
            dialog_confirm_focused: false,
            field_all_selected: false,
            pressed_action: None,
            focused_action: None,
            keyboard_focus_visible: false,
            motion: MotionSnapshot::default(),
        }
    }
}

fn byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map_or(s.len(), |(i, _)| i)
}

/// Début du mot précédant la fin de `chars` (espaces finaux puis mot jusqu'à séparateur).
fn word_start(chars: &[char]) -> usize {
    let mut i = chars.len();
    while i > 0 && chars[i - 1].is_whitespace() {
        i -= 1;
    }
    while i > 0 && !chars[i - 1].is_whitespace() && chars[i - 1].is_alphanumeric() {
        i -= 1;
    }
    if i == chars.len() || (i > 0 && chars[i..].iter().all(|c| c.is_whitespace())) {
        // Que des séparateurs : supprime un bloc de séparateurs non-espaces.
        while i > 0 && !chars[i - 1].is_whitespace() && !chars[i - 1].is_alphanumeric() {
            i -= 1;
        }
    }
    i
}

fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

impl UiState {
    pub fn close_main_menu(&mut self) {
        self.menu_open = false;
        self.active_submenu = None;
        self.main_menu_focus = None;
        self.main_menu_scroll_y = 0.0;
        self.main_submenu_scroll_y = 0.0;
    }

    pub fn close_all_menus(&mut self) {
        self.pressed_action = None;
        self.hover_tooltip_visible = false;
        self.omnibox_from_newtab = false;
        self.split_popover_open = false;
        self.split_pane_menu = None;
        self.close_main_menu();
        self.password_picker_open = false;
        self.password_picker_scroll_y = 0.0;
        self.close_bookmark_dropdown();
        self.bookmark_popover = None;
        self.context_menu = None;
        self.close_confirmation();
    }

    pub fn show_toast(&mut self, text: impl Into<String>, tone: ToastTone) {
        self.toast = Some(ToastMessage::new(text, tone));
    }

    pub fn show_info_toast(&mut self, text: impl Into<String>) {
        self.show_toast(text, ToastTone::Info);
    }

    pub fn show_success_toast(&mut self, text: impl Into<String>) {
        self.show_toast(text, ToastTone::Success);
    }

    pub fn show_warning_toast(&mut self, text: impl Into<String>) {
        self.show_toast(text, ToastTone::Warning);
    }

    pub fn show_error_toast(&mut self, text: impl Into<String>) {
        self.show_toast(text, ToastTone::Error);
    }

    pub fn clear_focus(&mut self) {
        self.focused_action = None;
        self.keyboard_focus_visible = false;
    }

    pub fn modal_form_open(&self) -> bool {
        self.add_bookmark_modal_open
            || self.new_folder_modal_open
            || self.add_password_open
            || self.add_shortcut_open
    }

    /// Suspend un effacement : rien n'est supprimé tant que `ConfirmPendingAction` n'arrive pas.
    pub fn request_confirmation(&mut self, pending: PendingConfirmation) {
        self.close_omnibox();
        self.close_all_menus();
        self.move_bookmarks_menu_open = false;
        self.pending_confirmation = Some(pending);
        self.hovered_action = None;
        self.hover_tooltip_visible = false;
        self.focused_action = None;
    }

    pub fn close_confirmation(&mut self) {
        self.pending_confirmation = None;
        self.dialog_confirm_focused = false;
        self.pressed_action = None;
    }

    pub fn is_pressed(&self, action: &UiAction) -> bool {
        self.pressed_action.as_ref() == Some(action)
    }

    pub fn begin_press(&mut self, action: UiAction) {
        self.pressed_action = Some(action);
    }

    /// Termine l'appui en cours : ne renvoie l'action que si le relâchement reste dessus.
    pub fn release_press(&mut self, hit: Option<&UiAction>) -> Option<UiAction> {
        let pressed = self.pressed_action.take()?;
        (hit == Some(&pressed)).then_some(pressed)
    }

    pub fn cancel_press(&mut self) -> bool {
        self.pressed_action.take().is_some()
    }

    /// Actions `(annuler, confirmer)` de la boîte de confirmation ouverte, s'il y en a une.
    /// Les boîtes des extensions suivent les mêmes touches que les effacements.
    pub fn confirmation_actions(&self) -> Option<(UiAction, UiAction)> {
        if self.pending_confirmation.is_some() {
            Some((UiAction::CancelConfirmation, UiAction::ConfirmPendingAction))
        } else if self.extension_pending.is_some() || self.webextension_pending.is_some() {
            Some((
                UiAction::CancelExtensionInstall,
                UiAction::ConfirmExtensionInstall,
            ))
        } else if self.extension_pending_remove.is_some() {
            Some((
                UiAction::CancelRemoveExtension,
                UiAction::ConfirmRemoveExtension,
            ))
        } else {
            None
        }
    }

    pub fn close_bookmark_dropdown(&mut self) {
        self.open_bookmark_folder = None;
        self.open_bookmark_subfolder = None;
        self.bookmark_dropdown_scroll_y = 0.0;
        self.bookmark_subfolder_scroll_y.clear();
    }

    /// Enregistre le survol d'une ligne ouvrante et garde les sous-menus
    /// accessibles pendant le déplacement du pointeur dans leurs panneaux.
    pub fn set_hovered_action(&mut self, action: Option<UiAction>) {
        let previous_submenu = self.active_submenu;
        match action {
            Some(UiAction::HoverMainSubmenu(submenu)) if self.menu_open => {
                self.active_submenu = Some(submenu);
            }
            Some(UiAction::HoverBookmarkSubfolder(id)) if self.open_bookmark_folder.is_some() => {
                self.open_bookmark_subfolder = Some(id);
            }
            Some(
                UiAction::NoOp
                | UiAction::ToggleMenu
                | UiAction::InstallUpdate
                | UiAction::NewTab
                | UiAction::NewWindow
                | UiAction::NewPrivateWindow
                | UiAction::OpenInternalPage(
                    InternalPage::Downloads | InternalPage::Settings | InternalPage::Extensions,
                )
                | UiAction::ZoomIn
                | UiAction::ZoomOut
                | UiAction::ResetZoom
                | UiAction::ToggleWindowFullscreen
                | UiAction::PrintPage
                | UiAction::OpenFindInPage
                | UiAction::OpenCustomize
                | UiAction::ToggleClassicTabsAutohide
                | UiAction::ToggleCompactTabsPinned
                | UiAction::QuitApp,
            ) if self.menu_open => {
                self.active_submenu = None;
            }
            Some(UiAction::OpenBookmarkBarFolder { .. } | UiAction::NoOp)
                if self.open_bookmark_folder.is_some() =>
            {
                self.open_bookmark_subfolder = None;
            }
            _ => {}
        }
        if self.menu_open {
            if self.active_submenu != previous_submenu {
                self.main_submenu_scroll_y = 0.0;
            }
            if action != self.hovered_action
                && action.is_some()
                && !matches!(action, Some(UiAction::NoOp | UiAction::KeepSubmenuOpen))
            {
                self.main_menu_focus = None;
            }
        }
        self.hovered_action = action;
    }

    fn char_count(&self) -> usize {
        self.omnibox_input.chars().count()
    }

    fn edited(&mut self) {
        self.omnibox_selected = 0;
    }

    pub fn open_omnibox(&mut self, initial: &str) {
        self.close_all_menus();
        self.focused_action = None;
        self.omnibox_open = true;
        self.omnibox_from_newtab = false;
        self.omnibox_input = clean(initial);
        self.omnibox_cursor = self.char_count();
        self.omnibox_all_selected = !self.omnibox_input.is_empty();
        self.omnibox_suggestions.clear();
        self.omnibox_selected = 0;
        self.omnibox_cursor_x_px = 0.0;
    }

    pub fn open_newtab_search(&mut self) {
        self.open_omnibox("");
        self.omnibox_from_newtab = true;
    }

    /// Ouvre un menu contextuel (ferme l'Omnibox et le menu `•••`).
    pub fn open_context_menu(&mut self, menu: ContextMenuState) {
        self.close_omnibox();
        self.close_all_menus();
        self.focused_action = None;
        self.context_menu = Some(menu);
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    pub fn close_omnibox(&mut self) {
        self.omnibox_open = false;
        self.omnibox_from_newtab = false;
        self.omnibox_input.clear();
        self.omnibox_cursor = 0;
        self.omnibox_all_selected = false;
        self.omnibox_suggestions.clear();
        self.omnibox_selected = 0;
        self.omnibox_cursor_x_px = 0.0;
    }

    fn omnibox_drop_selection(&mut self) {
        if self.omnibox_all_selected {
            self.omnibox_input.clear();
            self.omnibox_cursor = 0;
            self.omnibox_all_selected = false;
        }
    }

    pub fn omnibox_select_all(&mut self) {
        self.omnibox_all_selected = !self.omnibox_input.is_empty();
        self.omnibox_cursor = self.char_count();
    }

    /// Coupe la saisie (ou la sélection) ; renvoie le texte retiré.
    pub fn omnibox_cut(&mut self) -> String {
        let out = std::mem::take(&mut self.omnibox_input);
        self.omnibox_cursor = 0;
        self.omnibox_all_selected = false;
        self.omnibox_cursor_x_px = 0.0;
        self.edited();
        out
    }

    pub fn omnibox_delete_word_backward(&mut self) {
        if self.omnibox_all_selected {
            self.omnibox_drop_selection();
            self.edited();
            return;
        }
        self.omnibox_cursor = self.omnibox_cursor.min(self.char_count());
        let chars: Vec<char> = self.omnibox_input.chars().collect();
        let start = word_start(&chars[..self.omnibox_cursor]);
        let (a, b) = (
            byte_index(&self.omnibox_input, start),
            byte_index(&self.omnibox_input, self.omnibox_cursor),
        );
        self.omnibox_input.replace_range(a..b, "");
        self.omnibox_cursor = start;
        self.edited();
    }

    pub fn omnibox_text_before_cursor(&self) -> &str {
        &self.omnibox_input[..byte_index(&self.omnibox_input, self.omnibox_cursor)]
    }

    pub fn omnibox_insert_str(&mut self, s: &str) {
        let s = clean(s);
        if s.is_empty() {
            return;
        }
        self.omnibox_drop_selection();
        self.omnibox_cursor = self.omnibox_cursor.min(self.char_count());
        let at = byte_index(&self.omnibox_input, self.omnibox_cursor);
        self.omnibox_input.insert_str(at, &s);
        self.omnibox_cursor += s.chars().count();
        self.edited();
    }

    pub fn omnibox_backspace(&mut self) {
        self.omnibox_drop_selection();
        self.omnibox_cursor = self.omnibox_cursor.min(self.char_count());
        if self.omnibox_cursor == 0 {
            return;
        }
        let at = byte_index(&self.omnibox_input, self.omnibox_cursor - 1);
        self.omnibox_input.remove(at);
        self.omnibox_cursor -= 1;
        self.edited();
    }

    pub fn omnibox_delete(&mut self) {
        self.omnibox_drop_selection();
        if self.omnibox_cursor >= self.char_count() {
            return;
        }
        let at = byte_index(&self.omnibox_input, self.omnibox_cursor);
        self.omnibox_input.remove(at);
        self.edited();
    }

    pub fn omnibox_move_left(&mut self) {
        self.omnibox_all_selected = false;
        self.omnibox_cursor = self.omnibox_cursor.min(self.char_count()).saturating_sub(1);
    }

    pub fn omnibox_move_right(&mut self) {
        self.omnibox_all_selected = false;
        self.omnibox_cursor = (self.omnibox_cursor + 1).min(self.char_count());
    }

    pub fn omnibox_move_home(&mut self) {
        self.omnibox_all_selected = false;
        self.omnibox_cursor = 0;
    }

    pub fn omnibox_move_end(&mut self) {
        self.omnibox_all_selected = false;
        self.omnibox_cursor = self.char_count();
    }

    pub fn omnibox_select_prev(&mut self) {
        let n = self.omnibox_suggestions.len();
        if n > 0 {
            self.omnibox_selected = (self.omnibox_selected + n - 1) % n;
        }
    }

    pub fn omnibox_select_next(&mut self) {
        let n = self.omnibox_suggestions.len();
        if n > 0 {
            self.omnibox_selected = (self.omnibox_selected + 1) % n;
        }
    }

    /// Remplace la saisie par la complétion de la suggestion sélectionnée.
    pub fn omnibox_apply_tab_completion(&mut self) -> bool {
        let Some(s) = self.omnibox_suggestions.get(self.omnibox_selected) else {
            return false;
        };
        if s.completion_text.is_empty() || s.completion_text == self.omnibox_input {
            return false;
        }
        self.omnibox_input = clean(&s.completion_text);
        self.omnibox_cursor = self.char_count();
        true
    }

    pub fn omnibox_selected_target(&self) -> Option<String> {
        self.omnibox_suggestions
            .get(self.omnibox_selected)
            .map(|s| s.target_url.clone())
    }

    pub fn open_add_shortcut(&mut self) {
        self.add_shortcut_open = true;
        self.add_shortcut_title.clear();
        self.add_shortcut_url.clear();
        self.add_shortcut_focus_url = false;
    }

    pub fn close_add_shortcut(&mut self) {
        self.add_shortcut_open = false;
        self.add_shortcut_title.clear();
        self.add_shortcut_url.clear();
        self.add_shortcut_focus_url = false;
    }

    /// Champ simple en cours de saisie. L'Omnibox, qui gère son propre curseur, est à part.
    pub fn active_text_field(&mut self) -> Option<&mut String> {
        let focus = self.focused_action.as_ref();
        if self.bookmark_popover.is_some() {
            return (focus.is_none() || focus == Some(&UiAction::FocusBookmarkPopoverTitle))
                .then(|| &mut self.bookmark_popover.as_mut().unwrap().title);
        }
        if self.add_bookmark_modal_open {
            if !focus.is_none_or(|a| matches!(a, UiAction::FocusAddBookmarkField(_))) {
                return None;
            }
            return Some(match self.add_bookmark_field {
                0 => &mut self.add_bookmark_title,
                _ => &mut self.add_bookmark_url,
            });
        }
        if self.new_folder_modal_open {
            return focus
                .is_none_or(|a| *a == UiAction::FocusNewFolderField)
                .then_some(&mut self.new_folder_name);
        }
        if self.add_password_open {
            if !focus.is_none_or(|a| matches!(a, UiAction::FocusAddPasswordField(_))) {
                return None;
            }
            return Some(match self.add_password_field {
                0 => &mut self.add_password_origin,
                1 => &mut self.add_password_user,
                _ => &mut self.add_password_secret,
            });
        }
        if self.add_shortcut_open {
            if !focus.is_none_or(|a| {
                matches!(
                    a,
                    UiAction::FocusAddShortcutTitle | UiAction::FocusAddShortcutUrl
                )
            }) {
                return None;
            }
            return Some(if self.add_shortcut_focus_url {
                &mut self.add_shortcut_url
            } else {
                &mut self.add_shortcut_title
            });
        }
        if self.find_open {
            return focus
                .is_none_or(|a| *a == UiAction::OpenFindInPage)
                .then_some(&mut self.find_query);
        }
        Some(if self.history_search_focused {
            &mut self.history_search
        } else if self.settings_search_focused {
            &mut self.settings_search
        } else if self.bookmarks_search_focused {
            &mut self.bookmarks_search
        } else {
            return None;
        })
    }

    /// Un formulaire (ou le popover de favori) est ouvert : il reçoit la saisie en priorité.
    pub fn form_open(&self) -> bool {
        self.bookmark_popover.is_some()
            || self.add_bookmark_modal_open
            || self.new_folder_modal_open
            || self.add_password_open
            || self.add_shortcut_open
    }

    /// Passe au champ suivant, ou précédent, du formulaire ouvert.
    pub fn move_form_focus(&mut self, back: bool) {
        self.field_all_selected = false;
        if self.add_bookmark_modal_open {
            self.add_bookmark_field = 1 - self.add_bookmark_field.min(1);
        } else if self.add_password_open {
            self.add_password_field = (self.add_password_field + if back { 2 } else { 1 }) % 3;
        } else if self.add_shortcut_open {
            self.add_shortcut_focus_url = !self.add_shortcut_focus_url;
        }
    }

    pub fn open_find(&mut self) {
        // Déjà ouverte : on conserve la requête en cours ; sinon on repart de zéro.
        if !self.find_open {
            self.find_clear();
        }
        self.find_open = true;
        self.close_omnibox();
        self.close_all_menus();
    }

    pub fn close_find(&mut self) {
        self.find_open = false;
        self.find_clear();
    }

    pub fn find_clear(&mut self) {
        self.find_query.clear();
        self.find_results = None;
    }

    pub fn open_add_password(&mut self, default_origin: &str) {
        self.add_password_open = true;
        self.add_password_origin = clean(default_origin);
        self.add_password_user.clear();
        self.add_password_secret.clear();
        self.add_password_field = if self.add_password_origin.is_empty() {
            0
        } else {
            1
        };
    }

    pub fn close_add_password(&mut self) {
        self.add_password_open = false;
        self.add_password_origin.clear();
        self.add_password_user.clear();
        self.add_password_secret.clear();
        self.add_password_field = 0;
    }

    /// Efface les secrets conservés en mémoire.
    pub fn clear_sensitive(&mut self) {
        self.revealed_password = None;
        self.add_password_secret.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn press_release_triggers_same_action_and_cancels_otherwise() {
        let mut ui = UiState::default();
        assert!(!ui.is_pressed(&UiAction::Reload));

        ui.begin_press(UiAction::Reload);
        assert!(ui.is_pressed(&UiAction::Reload));
        assert_eq!(
            ui.release_press(Some(&UiAction::Reload)),
            Some(UiAction::Reload)
        );
        assert_eq!(ui.pressed_action, None);

        ui.begin_press(UiAction::Reload);
        assert_eq!(ui.release_press(Some(&UiAction::GoBack)), None);
        assert_eq!(ui.pressed_action, None);

        ui.begin_press(UiAction::Reload);
        assert_eq!(ui.release_press(None), None);
        assert_eq!(ui.pressed_action, None);

        ui.begin_press(UiAction::NewTab);
        assert!(ui.cancel_press());
        assert!(!ui.cancel_press());
        assert_eq!(ui.pressed_action, None);
    }
}
