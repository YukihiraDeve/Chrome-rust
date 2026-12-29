use serde::{Deserialize, Deserializer, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentSearch {
    pub query: String,
    pub search_count: u32,
    pub last_used_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    pub tag: String,
    pub release_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub checksum_url: String,
    pub asset_size: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(AvailableUpdate),
    Downloading {
        version: String,
        progress_pct: Option<u8>,
    },
    Installing {
        version: String,
    },
    Error(String),
}

impl UpdateStatus {
    pub fn has_actionable_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_) | Self::Downloading { .. } | Self::Installing { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TabId(pub u64);

/// URL et titre d'un onglet fermé.
pub type ClosedTab = (String, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SplitGroupId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SplitLayout {
    #[default]
    Single,
    TwoColumns,
    TwoRows,
    ThreeColumns,
    OnePlusTwo,
    GridFour,
}

impl SplitLayout {
    pub const ALL: [Self; 6] = [
        Self::Single,
        Self::TwoColumns,
        Self::TwoRows,
        Self::ThreeColumns,
        Self::OnePlusTwo,
        Self::GridFour,
    ];

    pub fn pane_count(self) -> usize {
        match self {
            Self::Single => 1,
            Self::TwoColumns | Self::TwoRows => 2,
            Self::ThreeColumns | Self::OnePlusTwo => 3,
            Self::GridFour => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Single => "Une page",
            Self::TwoColumns => "2 colonnes",
            Self::TwoRows => "2 lignes",
            Self::ThreeColumns => "3 colonnes",
            Self::OnePlusTwo => "1 + 2",
            Self::GridFour => "Grille de 4",
        }
    }

    pub fn is_split(self) -> bool {
        self != Self::Single
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SplitEdge {
    Left,
    Right,
    Bottom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SplitGroup {
    pub id: SplitGroupId,
    pub layout: SplitLayout,
    pub panes: Vec<TabId>,
    pub primary_ratio: f32,
    pub secondary_ratio: f32,
    pub active_pane: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EngineKind {
    Native,
    Reader,
    WebView,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Lifecycle {
    Lazy,
    Live,
    Throttled,
    Hibernated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
pub enum LayoutMode {
    #[default]
    Compact,
    Horizontal,
    Vertical,
}

impl<'de> Deserialize<'de> for LayoutMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match String::deserialize(deserializer)?.as_str() {
            "Horizontal" => Self::Horizontal,
            "Vertical" => Self::Vertical,
            _ => Self::Compact,
        })
    }
}

impl LayoutMode {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Horizontal, Self::Vertical];

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compacte",
            Self::Horizontal => "Classique",
            Self::Vertical => "Verticale",
        }
    }

    pub fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    pub fn is_horizontal(self) -> bool {
        matches!(self, Self::Compact | Self::Horizontal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum BookmarksBarMode {
    #[default]
    NewTabOnly,
    Always,
    Never,
}

impl BookmarksBarMode {
    pub const ALL: [Self; 3] = [Self::NewTabOnly, Self::Always, Self::Never];

    pub fn label(self) -> &'static str {
        match self {
            Self::NewTabOnly => "Nouvel onglet",
            Self::Always => "Toujours",
            Self::Never => "Masquée",
        }
    }

    pub fn is_visible(self, on_new_tab: bool) -> bool {
        match self {
            Self::NewTabOnly => on_new_tab,
            Self::Always => true,
            Self::Never => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ResolvedTheme {
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum AccentColor {
    #[default]
    Rust,
    Blue,
    Green,
    Purple,
    Raspberry,
    Graphite,
}

impl AccentColor {
    pub const ALL: [Self; 6] = [
        Self::Rust,
        Self::Blue,
        Self::Green,
        Self::Purple,
        Self::Raspberry,
        Self::Graphite,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rust => "Rouille",
            Self::Blue => "Bleu",
            Self::Green => "Vert",
            Self::Purple => "Violet",
            Self::Raspberry => "Framboise",
            Self::Graphite => "Graphite",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SearchEngineId {
    #[default]
    Google,
    Bing,
    DuckDuckGo,
    Qwant,
    Ecosia,
}

impl SearchEngineId {
    pub const ALL: [Self; 5] = [
        Self::Google,
        Self::Bing,
        Self::DuckDuckGo,
        Self::Qwant,
        Self::Ecosia,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::DuckDuckGo => "DuckDuckGo",
            Self::Qwant => "Qwant",
            Self::Ecosia => "Ecosia",
        }
    }

    pub fn domain(self) -> &'static str {
        match self {
            Self::Google => "google.com",
            Self::Bing => "bing.com",
            Self::DuckDuckGo => "duckduckgo.com",
            Self::Qwant => "qwant.com",
            Self::Ecosia => "ecosia.org",
        }
    }

    pub fn monogram(self) -> &'static str {
        match self {
            Self::Google => "G",
            Self::Bing => "B",
            Self::DuckDuckGo => "D",
            Self::Qwant => "Q",
            Self::Ecosia => "E",
        }
    }

    pub fn search_url(self, query: &str) -> String {
        let base = match self {
            Self::Google => "https://www.google.com/search?q=",
            Self::Bing => "https://www.bing.com/search?q=",
            Self::DuckDuckGo => "https://duckduckgo.com/?q=",
            Self::Qwant => "https://www.qwant.com/?q=",
            Self::Ecosia => "https://www.ecosia.org/search?q=",
        };
        let mut url = String::with_capacity(base.len() + query.len());
        url.push_str(base);
        // Conserve les caractères non réservés de RFC 3986 et encode l'espace en `+`.
        for byte in query.bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    url.push(char::from(byte));
                }
                b' ' => url.push('+'),
                _ => url.push_str(&format!("%{byte:02X}")),
            }
        }
        url
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum FontSizeSetting {
    Small,
    #[default]
    Medium,
    Large,
    VeryLarge,
}

impl FontSizeSetting {
    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "Petite",
            Self::Medium => "Moyenne (recommandée)",
            Self::Large => "Grande",
            Self::VeryLarge => "Très grande",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large => Self::VeryLarge,
            Self::VeryLarge => Self::Small,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SafeBrowsingMode {
    #[default]
    Standard,
    Enhanced,
    Off,
}

impl SafeBrowsingMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Protection standard",
            Self::Enhanced => "Protection renforcée",
            Self::Off => "Aucune protection",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Standard => Self::Enhanced,
            Self::Enhanced => Self::Off,
            Self::Off => Self::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StartupBehavior {
    #[default]
    RestoreSession,
    NewTab,
}

impl StartupBehavior {
    pub fn label(self) -> &'static str {
        match self {
            Self::RestoreSession => "Reprendre là où vous vous êtes arrêté",
            Self::NewTab => "Ouvrir la page Nouvel onglet",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InternalPage {
    NewTab,
    Memory,
    Settings,
    History,
    Bookmarks,
    Passwords,
    Downloads,
    Import,
    Welcome,
    SplitPicker,
    Extensions,
}

impl InternalPage {
    pub fn url(&self) -> &'static str {
        match self {
            InternalPage::NewTab => "imagine://newtab",
            InternalPage::Memory => "imagine://memory",
            InternalPage::Settings => "imagine://settings",
            InternalPage::History => "imagine://history",
            InternalPage::Bookmarks => "imagine://bookmarks",
            InternalPage::Passwords => "imagine://passwords",
            InternalPage::Downloads => "imagine://downloads",
            InternalPage::Import => "imagine://import",
            InternalPage::Welcome => "imagine://welcome",
            InternalPage::SplitPicker => "imagine://split-picker",
            InternalPage::Extensions => "imagine://extensions",
        }
    }

    pub fn from_url(url: &str) -> Option<Self> {
        let u = url.trim().trim_end_matches('/').to_ascii_lowercase();
        match u.as_str() {
            "imagine://newtab" => Some(InternalPage::NewTab),
            "imagine://memory" => Some(InternalPage::Memory),
            "imagine://settings" | "imagine://parametres" => Some(InternalPage::Settings),
            "imagine://history" => Some(InternalPage::History),
            "imagine://bookmarks" | "imagine://favoris" => Some(InternalPage::Bookmarks),
            "imagine://passwords" => Some(InternalPage::Passwords),
            "imagine://downloads" => Some(InternalPage::Downloads),
            "imagine://import" => Some(InternalPage::Import),
            "imagine://welcome" => Some(InternalPage::Welcome),
            "imagine://split-picker" => Some(InternalPage::SplitPicker),
            "imagine://extensions" | "imagine://store" | "imagine://catalogue" => {
                Some(InternalPage::Extensions)
            }
            _ => None,
        }
    }

    pub fn is_catalog_alias(url: &str) -> bool {
        let u = url.trim().trim_end_matches('/').to_ascii_lowercase();
        matches!(u.as_str(), "imagine://store" | "imagine://catalogue")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserSource {
    Chrome,
    Safari,
    Arc,
    Edge,
    Firefox,
}

impl BrowserSource {
    pub fn label(&self) -> &'static str {
        match self {
            BrowserSource::Chrome => "Google Chrome",
            BrowserSource::Safari => "Safari",
            BrowserSource::Arc => "Arc",
            BrowserSource::Edge => "Microsoft Edge",
            BrowserSource::Firefox => "Firefox",
        }
    }

    pub fn monogram(&self) -> &'static str {
        match self {
            Self::Chrome => "C",
            Self::Safari => "S",
            Self::Arc => "A",
            Self::Edge => "E",
            Self::Firefox => "F",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedBrowser {
    pub source: BrowserSource,
    pub profile_name: String,
    pub has_history: bool,
    pub has_bookmarks: bool,
    pub history_path: Option<String>,
    pub bookmarks_path: Option<String>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub source_label: String,
    pub history_imported: usize,
    pub bookmarks_imported: usize,
    pub passwords_imported: usize,
    pub cookies_imported: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedCookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub expires_unix: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabProtection {
    pub audio_playing: bool,
    pub media_capture: bool,
    pub downloading: bool,
    pub form_dirty: bool,
    pub pinned: bool,
    #[serde(skip)]
    pub pip: bool,
}

impl TabProtection {
    pub fn is_protected(&self) -> bool {
        self.audio_playing
            || self.media_capture
            || self.downloading
            || self.form_dirty
            || self.pinned
            || self.pip
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PipCorner {
    #[default]
    BottomRight,
    BottomLeft,
    TopRight,
    TopLeft,
}

impl PipCorner {
    pub fn next(self) -> Self {
        match self {
            Self::BottomRight => Self::BottomLeft,
            Self::BottomLeft => Self::TopLeft,
            Self::TopLeft => Self::TopRight,
            Self::TopRight => Self::BottomRight,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PipDragMode {
    Move,
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shortcut {
    pub id: String,
    pub title: String,
    pub url: String,
    pub monogram: String,
}

pub fn default_shortcuts() -> Vec<Shortcut> {
    [
        ("github", "GitHub", "https://github.com", "G"),
        ("youtube", "YouTube", "https://www.youtube.com", "Y"),
        ("gmail", "Gmail", "https://mail.google.com", "M"),
        ("wikipedia", "Wikipédia", "https://fr.wikipedia.org", "W"),
    ]
    .into_iter()
    .map(|(id, title, url, monogram)| Shortcut {
        id: id.into(),
        title: title.into(),
        url: url.into(),
        monogram: monogram.into(),
    })
    .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TabMeta {
    pub id: TabId,
    pub title: String,
    pub url: String,
    pub engine: EngineKind,
    pub lifecycle: Lifecycle,
    pub protection: TabProtection,
    pub scroll_y: f64,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub is_loading: bool,
    pub last_active_ms: u64,
    pub created_at_ms: u64,
    pub approx_ram_bytes: u64,
    pub monogram: String,
    /// Pixels RGBA8 droits du favicon 32 × 32, conservés en mémoire seulement.
    #[serde(skip)]
    pub favicon: Option<std::sync::Arc<[u8]>>,
    pub snapshot_path: Option<String>,
    pub zoom_factor: f64,
}

impl TabMeta {
    /// Page à ne jamais décharger automatiquement (paiement, banque, administration, services
    /// publics, identité / connexion / validation). Analyse locale de `self.url`, sans effet
    /// de bord ni journalisation.
    pub fn is_sensitive_page(&self) -> bool {
        crate::sensitive_page::is_sensitive_url(&self.url)
    }
}

pub const BOOKMARKS_BAR_FOLDER_ID: i64 = 1;
pub const OTHER_BOOKMARKS_FOLDER_ID: i64 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkFolder {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub created_at_ms: u64,
}

fn default_bookmarks_bar_id() -> i64 {
    BOOKMARKS_BAR_FOLDER_ID
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub folder: String,
    #[serde(default = "default_bookmarks_bar_id")]
    pub folder_id: i64,
    pub created_at_ms: u64,
    #[serde(default)]
    pub position: i64,
}

/// Métadonnées d'un identifiant enregistré (jamais de mot de passe en clair).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasswordMeta {
    pub id: i64,
    pub origin: String,
    pub username: String,
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: u64,
    pub url: String,
    pub filename: String,
    pub path: String,
    pub status: DownloadStatus,
    pub started_at_ms: u64,
    #[serde(default)]
    pub received_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
}

impl DownloadItem {
    /// Progression dans `[0.0, 1.0]` lorsque `total_bytes > 0`.
    pub fn progress(&self) -> Option<f32> {
        (self.total_bytes > 0)
            .then(|| (self.received_bytes as f32 / self.total_bytes as f32).clamp(0.0, 1.0))
    }

    /// Pourcentage entier (`0..=100`) lorsque `total_bytes > 0`.
    pub fn progress_pct(&self) -> Option<u8> {
        self.progress().map(|p| (p * 100.0).round() as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_page_roundtrip() {
        for p in [
            InternalPage::NewTab,
            InternalPage::Memory,
            InternalPage::Settings,
            InternalPage::History,
            InternalPage::Bookmarks,
            InternalPage::Passwords,
            InternalPage::Downloads,
            InternalPage::Import,
            InternalPage::Welcome,
            InternalPage::SplitPicker,
            InternalPage::Extensions,
        ] {
            assert_eq!(InternalPage::from_url(p.url()), Some(p));
        }
        assert_eq!(InternalPage::from_url("imagine://nope"), None);
    }

    #[test]
    fn new_internal_pages_urls() {
        assert_eq!(InternalPage::History.url(), "imagine://history");
        assert_eq!(
            InternalPage::from_url("imagine://bookmarks/"),
            Some(InternalPage::Bookmarks)
        );
        assert_eq!(
            InternalPage::from_url("IMAGINE://Passwords"),
            Some(InternalPage::Passwords)
        );
        assert_eq!(
            InternalPage::from_url("imagine://downloads"),
            Some(InternalPage::Downloads)
        );
        assert_eq!(
            InternalPage::from_url("IMAGINE://PARAMETRES/"),
            Some(InternalPage::Settings),
        );
        assert_eq!(
            InternalPage::from_url("imagine://favoris"),
            Some(InternalPage::Bookmarks),
        );
    }

    #[test]
    fn layout_modes_match_the_available_choices() {
        assert_eq!(
            LayoutMode::ALL.map(LayoutMode::label),
            ["Compacte", "Classique", "Verticale"],
        );
        assert_eq!(
            LayoutMode::ALL.map(LayoutMode::is_compact),
            [true, false, false],
        );
        assert_eq!(
            LayoutMode::ALL.map(LayoutMode::is_horizontal),
            [true, true, false],
        );
    }

    #[test]
    fn split_layouts_match_the_available_choices() {
        assert_eq!(
            SplitLayout::ALL.map(SplitLayout::label),
            [
                "Une page",
                "2 colonnes",
                "2 lignes",
                "3 colonnes",
                "1 + 2",
                "Grille de 4"
            ],
        );
        assert_eq!(
            SplitLayout::ALL.map(SplitLayout::pane_count),
            [1, 2, 2, 3, 3, 4]
        );
        assert_eq!(
            SplitLayout::ALL.map(SplitLayout::is_split),
            [false, true, true, true, true, true]
        );
    }

    #[test]
    fn accent_colors_match_the_available_choices() {
        assert_eq!(
            AccentColor::ALL.map(AccentColor::label),
            ["Rouille", "Bleu", "Vert", "Violet", "Framboise", "Graphite"],
        );
    }

    #[test]
    fn search_engines_match_the_available_choices() {
        assert_eq!(
            SearchEngineId::ALL.map(SearchEngineId::label),
            ["Google", "Bing", "DuckDuckGo", "Qwant", "Ecosia"],
        );
        assert_eq!(
            SearchEngineId::ALL.map(SearchEngineId::domain),
            [
                "google.com",
                "bing.com",
                "duckduckgo.com",
                "qwant.com",
                "ecosia.org"
            ],
        );
        assert_eq!(
            SearchEngineId::ALL.map(SearchEngineId::monogram),
            ["G", "B", "D", "Q", "E"],
        );
    }

    #[test]
    fn protection_flags() {
        assert!(!TabProtection::default().is_protected());
        assert!(TabProtection {
            pinned: true,
            ..Default::default()
        }
        .is_protected());
        assert!(TabProtection {
            form_dirty: true,
            ..Default::default()
        }
        .is_protected());
        assert!(TabProtection {
            pip: true,
            ..Default::default()
        }
        .is_protected());
    }

    #[test]
    fn pip_corner_cycles_through_all_four_corners() {
        let mut corner = PipCorner::default();
        for expected in [
            PipCorner::BottomRight,
            PipCorner::BottomLeft,
            PipCorner::TopLeft,
            PipCorner::TopRight,
        ] {
            assert_eq!(corner, expected);
            corner = corner.next();
        }
        assert_eq!(corner, PipCorner::BottomRight);
    }

    #[test]
    fn pip_protection_is_ignored_when_deserializing() {
        use serde::de::value::{Error, MapDeserializer};

        let flags = [
            ("audio_playing", false),
            ("media_capture", false),
            ("downloading", false),
            ("form_dirty", false),
            ("pinned", true),
        ];
        let expected = TabProtection {
            pinned: true,
            ..Default::default()
        };
        let without_pip = MapDeserializer::<_, Error>::new(flags.into_iter());
        assert_eq!(TabProtection::deserialize(without_pip).unwrap(), expected);
        let with_pip = MapDeserializer::<_, Error>::new(flags.into_iter().chain([("pip", true)]));
        assert_eq!(TabProtection::deserialize(with_pip).unwrap(), expected);
    }

    #[test]
    fn default_shortcuts_match_mockups() {
        let s = default_shortcuts();
        let got: Vec<_> = s
            .iter()
            .map(|x| (x.title.as_str(), x.url.as_str(), x.monogram.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("GitHub", "https://github.com", "G"),
                ("YouTube", "https://www.youtube.com", "Y"),
                ("Gmail", "https://mail.google.com", "M"),
                ("Wikipédia", "https://fr.wikipedia.org", "W"),
            ]
        );
    }
}
