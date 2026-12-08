use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TabId(pub u64);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayoutMode {
    Horizontal,
    Vertical,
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
        }
    }

    pub fn from_url(url: &str) -> Option<Self> {
        let u = url.trim().trim_end_matches('/').to_ascii_lowercase();
        match u.as_str() {
            "imagine://newtab" => Some(InternalPage::NewTab),
            "imagine://memory" => Some(InternalPage::Memory),
            "imagine://settings" => Some(InternalPage::Settings),
            "imagine://history" => Some(InternalPage::History),
            "imagine://bookmarks" => Some(InternalPage::Bookmarks),
            "imagine://passwords" => Some(InternalPage::Passwords),
            "imagine://downloads" => Some(InternalPage::Downloads),
            "imagine://import" => Some(InternalPage::Import),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserSource {
    Chrome,
    Safari,
    Arc,
    Edge,
}

impl BrowserSource {
    pub fn label(&self) -> &'static str {
        match self {
            BrowserSource::Chrome => "Google Chrome",
            BrowserSource::Safari => "Safari",
            BrowserSource::Arc => "Arc",
            BrowserSource::Edge => "Microsoft Edge",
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
}

impl TabProtection {
    pub fn is_protected(&self) -> bool {
        self.audio_playing || self.media_capture || self.downloading || self.form_dirty || self.pinned
    }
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
    pub snapshot_path: Option<String>,
    pub zoom_factor: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub folder: String,
    pub created_at_ms: u64,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: u64,
    pub url: String,
    pub filename: String,
    pub path: String,
    pub status: DownloadStatus,
    pub started_at_ms: u64,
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
        ] {
            assert_eq!(InternalPage::from_url(p.url()), Some(p));
        }
        assert_eq!(InternalPage::from_url("imagine://nope"), None);
    }

    #[test]
    fn new_internal_pages_urls() {
        assert_eq!(InternalPage::History.url(), "imagine://history");
        assert_eq!(InternalPage::from_url("imagine://bookmarks/"), Some(InternalPage::Bookmarks));
        assert_eq!(InternalPage::from_url("IMAGINE://Passwords"), Some(InternalPage::Passwords));
        assert_eq!(InternalPage::from_url("imagine://downloads"), Some(InternalPage::Downloads));
    }

    #[test]
    fn protection_flags() {
        assert!(!TabProtection::default().is_protected());
        assert!(TabProtection { pinned: true, ..Default::default() }.is_protected());
        assert!(TabProtection { form_dirty: true, ..Default::default() }.is_protected());
    }

    #[test]
    fn default_shortcuts_match_mockups() {
        let s = default_shortcuts();
        let got: Vec<_> = s.iter().map(|x| (x.title.as_str(), x.url.as_str(), x.monogram.as_str())).collect();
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
