//! Persistance d'Imagine : historique SQLite (FTS5), réglages, raccourcis et session.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use imagine_core::extensions::{
    validate_installation, ExtensionManifest, InstalledExtension, MAX_MANIFEST_BYTES,
};
use imagine_core::password_site::PasswordSite;
use imagine_core::{
    classify_input, default_shortcuts, extract_origin, AppSettings, Bookmark, BookmarkFolder,
    DetectedBrowser, EngineKind, ImportReport, ImportedCookie, InputIntent, PasswordMeta,
    RecentSearch, Shortcut, SplitLayout, BOOKMARKS_BAR_FOLDER_ID, OTHER_BOOKMARKS_FOLDER_ID,
};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod catalog;
pub mod import;
pub mod vault;
pub mod webextensions;
pub use import::{
    detect_installed_browsers, import_chromium_bookmarks, import_chromium_history,
    import_safari_history, ImportSelection,
};
pub use vault::VaultKey;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("erreur SQLite : {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("erreur d'E/S : {0}")]
    Io(#[from] std::io::Error),
    #[error("erreur de sérialisation : {0}")]
    Json(#[from] serde_json::Error),
    #[error("coffre : {0}")]
    Vault(String),
    #[error("entrée invalide : {0}")]
    Invalid(String),
}

pub type StorageResult<T> = Result<T, StorageError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub visit_count: u32,
    pub last_visited_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub engine: EngineKind,
    pub pinned: bool,
    pub scroll_y: f64,
}

impl PartialEq for SavedTab {
    fn eq(&self, other: &Self) -> bool {
        // Traite les positions NaN comme équivalentes pour garantir la réflexivité de Eq.
        self.url == other.url
            && self.title == other.title
            && self.engine == other.engine
            && self.pinned == other.pinned
            && (self.scroll_y == other.scroll_y
                || (self.scroll_y.is_nan() && other.scroll_y.is_nan()))
    }
}

impl Eq for SavedTab {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedSplitGroup {
    pub layout: SplitLayout,
    pub pane_indices: Vec<usize>,
    pub primary_ratio: f32,
    pub secondary_ratio: f32,
    pub active_pane: usize,
}

impl PartialEq for SavedSplitGroup {
    fn eq(&self, other: &Self) -> bool {
        let same_ratio = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
        self.layout == other.layout
            && self.pane_indices == other.pane_indices
            && same_ratio(self.primary_ratio, other.primary_ratio)
            && same_ratio(self.secondary_ratio, other.secondary_ratio)
            && self.active_pane == other.active_pane
    }
}

impl Eq for SavedSplitGroup {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub tabs: Vec<SavedTab>,
    pub active_index: usize,
    #[serde(default)]
    pub split_groups: Vec<SavedSplitGroup>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedWindows {
    pub version: u32,
    pub windows: Vec<SavedSession>,
    pub focused: usize,
}

pub struct Storage {
    conn: Connection,
    dir: Option<PathBuf>,
    vault: VaultKey,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS history(
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    visit_count INTEGER NOT NULL,
    last_visited_ms INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS history_fts USING fts5(url, title, content='history', content_rowid='id');
CREATE TRIGGER IF NOT EXISTS history_ai AFTER INSERT ON history BEGIN
    INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;
CREATE TRIGGER IF NOT EXISTS history_ad AFTER DELETE ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, url, title) VALUES ('delete', old.id, old.url, old.title);
END;
CREATE TRIGGER IF NOT EXISTS history_au AFTER UPDATE ON history BEGIN
    INSERT INTO history_fts(history_fts, rowid, url, title) VALUES ('delete', old.id, old.url, old.title);
    INSERT INTO history_fts(rowid, url, title) VALUES (new.id, new.url, new.title);
END;
CREATE TABLE IF NOT EXISTS recent_searches (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    query TEXT NOT NULL UNIQUE,
    query_norm TEXT NOT NULL,
    search_count INTEGER NOT NULL DEFAULT 1,
    last_used_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_recent_searches_last ON recent_searches(last_used_ms DESC);
CREATE UNIQUE INDEX IF NOT EXISTS idx_recent_searches_norm ON recent_searches(query_norm);
CREATE TABLE IF NOT EXISTS bookmark_folders (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    parent_id INTEGER REFERENCES bookmark_folders(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_bookmark_folders_parent_name ON bookmark_folders(parent_id, name);
INSERT OR IGNORE INTO bookmark_folders (id, parent_id, name, created_at_ms)
    VALUES (1, NULL, 'Barre de favoris', 0), (2, NULL, 'Autres favoris', 0);
CREATE TABLE IF NOT EXISTS bookmarks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT 'Barre de favoris',
    created_at_ms INTEGER NOT NULL,
    folder_id INTEGER NOT NULL DEFAULT 1,
    position INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_bookmarks_created ON bookmarks(created_at_ms DESC);
CREATE TABLE IF NOT EXISTS passwords (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    origin TEXT NOT NULL,
    username TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    UNIQUE(origin, username)
);
CREATE INDEX IF NOT EXISTS idx_passwords_origin ON passwords(origin);
CREATE TABLE IF NOT EXISTS imported_cookies (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    domain TEXT NOT NULL,
    path TEXT NOT NULL,
    name TEXT NOT NULL,
    nonce BLOB NOT NULL,
    ciphertext BLOB NOT NULL,
    secure INTEGER NOT NULL,
    expires_unix INTEGER NOT NULL,
    UNIQUE(domain, path, name)
);
CREATE INDEX IF NOT EXISTS idx_cookies_domain ON imported_cookies(domain);
";

/// Hôtes parasites (pubs, télémétrie, sous-frames techniques) : exact ou sous-domaine.
const NOISE_HOSTS: &[&str] = &[
    "adtrafficquality.google",
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "adservice.google.com",
    "googletagmanager.com",
    "google-analytics.com",
    "ogs.google.com",
    "clients5.google.com",
    "clients4.google.com",
    "accounts.youtube.com",
    "gstatic.com",
    "recaptcha.net",
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "amazon-adsystem.com",
    "ads.twitter.com",
];

/// Fragments de chemin typiques d'iframes / redirections techniques.
const NOISE_PATHS: &[&str] = &[
    "/sodar/",
    "/embed/",
    "/goto?",
    "/RotateCookies",
    "/CheckConnection",
    "/ServiceLogin",
    "/recaptcha/api2/",
];

/// Anciens délais standard (veille 120 s, protection 10 s) : remplacés par les défauts actuels.
/// Seule la paire exacte est migrée ; tout autre réglage (Éco, personnalisé) reste intact.
fn migrate_legacy_memory_delays(settings: &mut AppSettings) {
    const LEGACY_HIBERNATE_AFTER_MS: u64 = 120_000;
    const LEGACY_PROTECT_AFTER_MS: u64 = 10_000;
    let policy = &mut settings.memory_policy;
    if policy.hibernate_after_ms == LEGACY_HIBERNATE_AFTER_MS
        && policy.min_protect_after_active_ms == LEGACY_PROTECT_AFTER_MS
    {
        let current = imagine_core::MemoryPolicy::default();
        policy.hibernate_after_ms = current.hibernate_after_ms;
        policy.min_protect_after_active_ms = current.min_protect_after_active_ms;
    }
}

/// `true` si l'URL est une vraie page web à mémoriser dans l'historique.
pub fn is_recordable_url(url: &str) -> bool {
    let url = url.trim();
    let lower = url.to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let hostport = authority.rsplit('@').next().unwrap_or("");
    let host = hostport
        .split(':')
        .next()
        .unwrap_or("")
        .trim_end_matches('.');
    if host.is_empty() || url.chars().any(char::is_whitespace) {
        return false;
    }
    if NOISE_HOSTS
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    {
        return false;
    }
    let tail = &rest[end..];
    if host == "play.google.com"
        && (tail == "/log" || tail.starts_with("/log?") || tail.starts_with("/log/"))
    {
        return false;
    }
    let orig_tail = &url[url.len() - tail.len()..];
    !NOISE_PATHS.iter().any(|p| orig_tail.contains(p))
}

const COLS: &str = "h.id, h.url, h.title, h.visit_count, h.last_visited_ms";
const MAX_RECENT_SEARCHES: i64 = 500;

pub fn normalize_search_query(query: &str) -> String {
    let mut norm = String::new();
    let mut space = false;
    for ch in query.chars().flat_map(char::to_lowercase) {
        if ch.is_whitespace() {
            space = !norm.is_empty();
            continue;
        }
        if matches!(ch, '\u{0300}'..='\u{036f}') {
            continue;
        }
        if space {
            norm.push(' ');
            space = false;
        }
        let folded = match ch {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => "a",
            'ç' => "c",
            'è' | 'é' | 'ê' | 'ë' => "e",
            'ì' | 'í' | 'î' | 'ï' => "i",
            'ñ' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => "o",
            'ù' | 'ú' | 'û' | 'ü' => "u",
            'ý' | 'ÿ' => "y",
            'œ' => "oe",
            'æ' => "ae",
            _ => {
                norm.push(ch);
                continue;
            }
        };
        norm.push_str(folded);
    }
    norm
}

fn is_search_query(query: &str) -> bool {
    !query.is_empty()
        && query.chars().count() <= 200
        && !query.to_ascii_lowercase().starts_with("imagine://")
        && matches!(
            classify_input(query.trim_end_matches('.')),
            InputIntent::Search { .. }
        )
}

/// Extrait la requête d'une page de résultats reconnue.
pub fn extract_search_query_from_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
        return None;
    }
    let (address, params) = rest.split('#').next()?.split_once('?')?;
    let (host, path) = address.split_once('/').unwrap_or((address, ""));
    let path = path.trim_end_matches('/');
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let supported = match host {
        "bing.com" | "ecosia.org" => path == "search",
        "duckduckgo.com" | "start.duckduckgo.com" | "html.duckduckgo.com" => {
            matches!(path, "" | "html")
        }
        "qwant.com" => matches!(path, "" | "search"),
        _ => {
            path == "search"
                && host.strip_prefix("google.").is_some_and(|suffix| {
                    suffix == "com"
                        || is_country_code(suffix)
                        || suffix
                            .strip_prefix("co.")
                            .or_else(|| suffix.strip_prefix("com."))
                            .is_some_and(is_country_code)
                })
        }
    };
    if !supported {
        return None;
    }
    let (_, value) = params
        .split('&')
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| *k == "q")?;
    let mut bytes = value.bytes();
    let mut decoded = Vec::with_capacity(value.len());
    while let Some(byte) = bytes.next() {
        decoded.push(match byte {
            b'+' => b' ',
            b'%' => {
                let high = char::from(bytes.next()?).to_digit(16)?;
                let low = char::from(bytes.next()?).to_digit(16)?;
                (high * 16 + low) as u8
            }
            _ => byte,
        });
    }
    let decoded = String::from_utf8(decoded).ok()?;
    let query = decoded.trim();
    (!query.is_empty()).then(|| query.to_owned())
}

fn is_country_code(suffix: &str) -> bool {
    suffix.len() == 2 && suffix.bytes().all(|b| b.is_ascii_alphabetic())
}

fn seed_recent_searches(tx: &Transaction<'_>) -> StorageResult<()> {
    let mut read = tx.prepare(
        "SELECT url, visit_count, last_visited_ms FROM history ORDER BY last_visited_ms DESC, id DESC",
    )?;
    let mut rows = read.query([])?;
    // L'ordre de lecture donne la casse et les accents de la visite la plus récente.
    let mut write = tx.prepare(
        "INSERT INTO recent_searches(query, query_norm, search_count, last_used_ms)
         VALUES (?1, ?2, MAX(1, MIN(?3, 4294967295)), MAX(0, ?4))
         ON CONFLICT(query_norm) DO UPDATE SET
            search_count = MIN(search_count + excluded.search_count, 4294967295)",
    )?;
    let mut seen = BTreeSet::new();
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        let Some(query) = extract_search_query_from_url(&url).filter(|q| is_search_query(q)) else {
            continue;
        };
        let norm = normalize_search_query(&query);
        if norm.is_empty() {
            continue;
        }
        seen.insert(norm.clone());
        write.execute(params![
            query,
            norm,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?
        ])?;
        if seen.len() == MAX_RECENT_SEARCHES as usize {
            break;
        }
    }
    Ok(())
}

/// Termes d'une recherche dont la ponctuation compte (« c++ », « a.com »), en minuscules.
/// Le schéma, l'apostrophe, le trait d'union et la ponctuation qui entoure un mot sont ignorés.
fn punctuated_terms(query: &str) -> Vec<String> {
    query
        .split(|c: char| c.is_whitespace() || matches!(c, '\'' | '’' | '-'))
        .map(|term| {
            let term = term.split_once("://").map_or(term, |(_, rest)| rest);
            term.trim_matches(|c: char| "\"“”«»()[],;:!?".contains(c))
                .to_lowercase()
        })
        .filter(|t| t.chars().any(char::is_alphanumeric) && t.chars().any(|c| !c.is_alphanumeric()))
        .collect()
}

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        visit_count: r.get::<_, i64>(3)?.max(0) as u32,
        last_visited_ms: r.get::<_, i64>(4)?.max(0) as u64,
    })
}

const BOOKMARKS_BAR_NAME: &str = "Barre de favoris";
const OTHER_BOOKMARKS_NAME: &str = "Autres favoris";
const SELECT_BOOKMARKS: &str =
    "SELECT b.id, b.url, b.title, f.name, b.created_at_ms, b.folder_id, b.position
    FROM bookmarks b JOIN bookmark_folders f ON f.id = b.folder_id";

fn migrate_bookmark_folders(conn: &Connection) -> StorageResult<()> {
    let columns = conn
        .prepare("PRAGMA table_info(bookmarks)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !columns.iter().any(|name| name == "folder_id") {
        conn.execute(
            "ALTER TABLE bookmarks ADD COLUMN folder_id INTEGER NOT NULL DEFAULT 1",
            [],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO bookmark_folders(parent_id, name, created_at_ms)
             SELECT ?1, folder, MIN(created_at_ms) FROM bookmarks
             WHERE folder NOT IN ('', ?2, ?3) GROUP BY folder",
            params![
                BOOKMARKS_BAR_FOLDER_ID,
                BOOKMARKS_BAR_NAME,
                OTHER_BOOKMARKS_NAME
            ],
        )?;
        conn.execute(
            "UPDATE bookmarks SET folder_id = CASE folder WHEN ?1 THEN ?2 ELSE COALESCE(
                (SELECT id FROM bookmark_folders WHERE parent_id = ?3 AND name = bookmarks.folder), ?3
             ) END",
            params![OTHER_BOOKMARKS_NAME, OTHER_BOOKMARKS_FOLDER_ID, BOOKMARKS_BAR_FOLDER_ID],
        )?;
    }
    if !columns.iter().any(|name| name == "position") {
        conn.execute_batch(
            "ALTER TABLE bookmarks ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
             WITH ranked AS (
                 SELECT id, ROW_NUMBER() OVER (PARTITION BY folder_id ORDER BY created_at_ms, id) - 1 AS position
                 FROM bookmarks
             )
             UPDATE bookmarks SET position = ranked.position
             FROM ranked WHERE bookmarks.id = ranked.id;",
        )?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_bookmarks_folder_position ON bookmarks(folder_id, position);
         DROP INDEX IF EXISTS idx_bookmarks_folder;",
    )?;
    Ok(())
}

fn row_to_bookmark(r: &rusqlite::Row<'_>) -> rusqlite::Result<Bookmark> {
    Ok(Bookmark {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        folder: r.get(3)?,
        created_at_ms: r.get::<_, i64>(4)?.max(0) as u64,
        folder_id: r.get(5)?,
        position: r.get(6)?,
    })
}

fn row_to_bookmark_folder(r: &rusqlite::Row<'_>) -> rusqlite::Result<BookmarkFolder> {
    Ok(BookmarkFolder {
        id: r.get(0)?,
        parent_id: r.get(1)?,
        name: r.get(2)?,
        created_at_ms: r.get::<_, i64>(3)?.max(0) as u64,
    })
}

fn bookmark_folder_name(conn: &Connection, id: i64) -> StorageResult<String> {
    conn.query_row(
        "SELECT name FROM bookmark_folders WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| StorageError::Invalid("Dossier de favoris introuvable".into()))
}

fn get_or_create_bookmark_folder(
    conn: &Connection,
    name: &str,
    parent_id: i64,
    now_ms: u64,
) -> StorageResult<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(StorageError::Invalid("Nom de dossier vide".into()));
    }
    bookmark_folder_name(conn, parent_id)?;
    if let Some(id) = conn
        .query_row(
            "SELECT id FROM bookmark_folders WHERE parent_id = ?1 AND name = ?2",
            params![parent_id, name],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(id);
    }
    Ok(conn.query_row(
        "INSERT INTO bookmark_folders(parent_id, name, created_at_ms) VALUES (?1, ?2, ?3)
         RETURNING id",
        params![parent_id, name, now_ms as i64],
        |r| r.get(0),
    )?)
}

fn ensure_editable_bookmark_folder(id: i64) -> StorageResult<()> {
    if matches!(id, BOOKMARKS_BAR_FOLDER_ID | OTHER_BOOKMARKS_FOLDER_ID) {
        return Err(StorageError::Invalid("Dossier racine protégé".into()));
    }
    Ok(())
}

fn bookmark_location(conn: &Connection, id: i64) -> StorageResult<Option<(i64, i64)>> {
    Ok(conn
        .prepare_cached("SELECT folder_id, position FROM bookmarks WHERE id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

fn next_bookmark_position(conn: &Connection, folder_id: i64) -> StorageResult<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM bookmarks WHERE folder_id = ?1",
        [folder_id],
        |r| r.get(0),
    )?)
}

fn compact_bookmark_positions(tx: &Transaction<'_>, folder_id: i64) -> StorageResult<()> {
    tx.prepare_cached(
        "WITH ranked AS (
             SELECT id, ROW_NUMBER() OVER (ORDER BY position, id) - 1 AS position
             FROM bookmarks WHERE folder_id = ?1
         )
         UPDATE bookmarks SET position = ranked.position FROM ranked
         WHERE bookmarks.id = ranked.id AND bookmarks.position != ranked.position",
    )?
    .execute([folder_id])?;
    Ok(())
}

fn upsert_bookmark(
    tx: &Transaction<'_>,
    url: &str,
    title: &str,
    folder_id: i64,
    now_ms: u64,
) -> StorageResult<Bookmark> {
    let url = url.trim();
    if url.is_empty() {
        return Err(StorageError::Invalid("URL vide".into()));
    }
    let title = match title.trim() {
        "" => url,
        title => title,
    };
    let folder = bookmark_folder_name(tx, folder_id)?;
    let old_folder_id: Option<i64> = tx
        .query_row(
            "SELECT folder_id FROM bookmarks WHERE url = ?1",
            [url],
            |r| r.get(0),
        )
        .optional()?;
    let next_position = next_bookmark_position(tx, folder_id)?;
    let bookmark = tx.query_row(
        "INSERT INTO bookmarks(url, title, folder, created_at_ms, folder_id, position)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(url) DO UPDATE SET title = excluded.title, folder = excluded.folder,
             folder_id = excluded.folder_id,
             position = CASE WHEN bookmarks.folder_id = excluded.folder_id
                             THEN bookmarks.position ELSE excluded.position END
         RETURNING id, url, title, folder, created_at_ms, folder_id, position",
        params![url, title, folder, now_ms as i64, folder_id, next_position],
        row_to_bookmark,
    )?;
    if let Some(old_folder_id) = old_folder_id.filter(|&old| old != folder_id) {
        compact_bookmark_positions(tx, old_folder_id)?;
    }
    Ok(bookmark)
}

fn row_to_pwmeta(r: &rusqlite::Row<'_>) -> rusqlite::Result<PasswordMeta> {
    Ok(PasswordMeta {
        id: r.get(0)?,
        origin: r.get(1)?,
        username: r.get(2)?,
        updated_at_ms: r.get::<_, i64>(3)?.max(0) as u64,
    })
}

fn normalize_origin(s: &str) -> String {
    let s = s.trim();
    // Dans une URL HTTP(S), un antislash peut terminer l'autorité avant un « @ ».
    if s.contains('\\') || s.contains(char::is_control) {
        return s.to_lowercase();
    }
    extract_origin(s).unwrap_or_else(|| s.to_lowercase())
}

/// Hôte normalisé, domaine enregistrable et domaines racines de la même famille.
pub fn related_password_hosts(origin_or_url: &str) -> Vec<String> {
    PasswordSite::parse(origin_or_url).map_or_else(Vec::new, |site| site.related_hosts())
}

const EXTENSIONS_DIR: &str = "extensions";
const EXTENSIONS_FILE: &str = "installed.json";
/// Borne du fichier des extensions installées (20 manifestes de 64 Kio au plus, indentés).
const MAX_EXTENSIONS_FILE_BYTES: u64 = 2 * 1024 * 1024;

enum ReadError {
    Missing,
    Other(String),
}

/// Lit un fichier ordinaire en refusant d'allouer plus de `max` octets.
fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, ReadError> {
    use std::io::Read;

    let file = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ReadError::Missing,
        _ => ReadError::Other(e.to_string()),
    })?;
    let meta = file
        .metadata()
        .map_err(|e| ReadError::Other(e.to_string()))?;
    if !meta.is_file() {
        return Err(ReadError::Other(
            "ce n'est pas un fichier ordinaire".to_string(),
        ));
    }
    if meta.len() > max {
        return Err(ReadError::Other(format!(
            "fichier trop volumineux (plus de {} Kio)",
            max / 1024
        )));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ReadError::Other(e.to_string()))?;
    if bytes.len() as u64 > max {
        return Err(ReadError::Other(format!(
            "fichier trop volumineux (plus de {} Kio)",
            max / 1024
        )));
    }
    Ok(bytes)
}

/// Écriture atomique durable : fichier temporaire synchronisé puis renommage.
fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

    let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.{}.{id}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, dir.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Lit et valide un manifeste `.imagine-ext` (JSON, 64 Kio au plus, vérifié avant lecture).
pub fn read_extension_manifest(path: &Path) -> Result<ExtensionManifest, String> {
    let bytes = match read_bounded(path, MAX_MANIFEST_BYTES) {
        Ok(bytes) => bytes,
        Err(ReadError::Missing) => return Err("fichier d'extension introuvable".to_string()),
        Err(ReadError::Other(e)) => return Err(format!("fichier d'extension illisible : {e}")),
    };
    let manifest: ExtensionManifest = serde_json::from_slice(&bytes)
        .map_err(|e| format!("manifeste d'extension invalide : {e}"))?;
    manifest.validate()?;
    Ok(manifest)
}

impl Storage {
    pub fn open_default() -> StorageResult<Self> {
        let dir = dirs::data_local_dir()
            .map(|d| d.join("Imagine"))
            .unwrap_or_else(|| PathBuf::from(".imagine-dev-data"));
        Self::open_at(&dir)
    }

    pub fn open_at(dir: &Path) -> StorageResult<Self> {
        fs::create_dir_all(dir)?;
        let conn = Connection::open(dir.join("history.sqlite3"))?;
        Self::init(conn, Some(dir.to_path_buf()))
    }

    pub fn open_in_memory() -> StorageResult<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(mut conn: Connection, dir: Option<PathBuf>) -> StorageResult<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -2000;
             PRAGMA temp_store = MEMORY; PRAGMA foreign_keys = ON;",
        )?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let migrate_searches: bool = tx.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'recent_searches')",
            [],
            |r| r.get(0),
        )?;
        tx.execute_batch(SCHEMA)?;
        migrate_bookmark_folders(&tx)?;
        if migrate_searches {
            seed_recent_searches(&tx)?;
        }
        tx.commit()?;
        let vault = vault::load_or_create_key(dir.as_deref())?;
        let storage = Self { conn, dir, vault };
        storage.purge_unrecordable_history()?;
        Ok(storage)
    }

    /// Supprime de l'historique les URLs non mémorisables (le trigger met l'index FTS à jour).
    pub fn purge_unrecordable_history(&self) -> StorageResult<usize> {
        let mut last_id = None;
        let mut invalid_ids = Vec::new();
        let mut removed = 0;
        loop {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            let mut end_id = None;
            {
                let mut stmt = tx.prepare_cached(if last_id.is_some() {
                    "SELECT id, url FROM history WHERE id > ?1 ORDER BY id ASC LIMIT 1000"
                } else {
                    "SELECT id, url FROM history WHERE id >= ?1 ORDER BY id ASC LIMIT 1000"
                })?;
                let mut rows = stmt.query([last_id.unwrap_or(i64::MIN)])?;
                while let Some(row) = rows.next()? {
                    let id = row.get(0)?;
                    let url: String = row.get(1)?;
                    if !is_recordable_url(&url) {
                        invalid_ids.push(id);
                    }
                    end_id = Some(id);
                }
            }
            if !invalid_ids.is_empty() {
                let mut delete = tx.prepare_cached("DELETE FROM history WHERE id = ?1")?;
                for id in invalid_ids.drain(..) {
                    removed += delete.execute([id])?;
                }
            }
            tx.commit()?;
            if end_id.is_none() {
                return Ok(removed);
            }
            last_id = end_id;
        }
    }

    /// Rejoue les pages disponibles du WAL sans attendre les lecteurs concurrents.
    pub fn checkpoint(&self) -> StorageResult<()> {
        Ok(self
            .conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(()))?)
    }

    fn checkpoint_after_write(&self) {
        if self.dir.is_some() {
            // Une écriture déjà validée reste dans le WAL si le checkpoint échoue.
            let _ = self.checkpoint();
        }
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    // ---------- Historique ----------

    pub fn record_visit(&self, url: &str, title: &str, now_ms: u64) -> StorageResult<()> {
        let url = url.trim();
        if url.is_empty() || !is_recordable_url(url) {
            return Ok(());
        }
        self.conn.execute(
            "INSERT INTO history(url, title, visit_count, last_visited_ms) VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(url) DO UPDATE SET
                visit_count = visit_count + 1,
                last_visited_ms = excluded.last_visited_ms,
                title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE title END",
            params![url, title.trim(), now_ms as i64],
        )?;
        Ok(())
    }

    pub fn search_history(&self, query: &str, limit: usize) -> StorageResult<Vec<HistoryEntry>> {
        let query = query.trim();
        if query.is_empty() {
            return self.recent_history(limit);
        }
        let tokens: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|t| !t.is_empty())
            .map(|t| format!("\"{t}\"*"))
            .collect();
        let only_plain = query
            .chars()
            .all(|c| c.is_alphanumeric() || c.is_whitespace());
        // FTS ignore la ponctuation : « c++ » y devient « c* » et ramènerait tous les « .com ».
        let exact = punctuated_terms(query);
        let sql_limit = if exact.is_empty() { limit as i64 } else { -1 };
        let mut out = Vec::new();
        if !tokens.is_empty() {
            let sql = format!(
                "SELECT {COLS} FROM history_fts f JOIN history h ON h.id = f.rowid
                 WHERE history_fts MATCH ?1
                 ORDER BY bm25(history_fts), h.visit_count DESC, h.last_visited_ms DESC LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![tokens.join(" "), sql_limit], row_to_entry)?;
            for r in rows {
                if out.len() >= limit {
                    break;
                }
                let e = r?;
                if !exact.is_empty() {
                    let (url, title) = (e.url.to_lowercase(), e.title.to_lowercase());
                    if !exact.iter().all(|t| url.contains(t) || title.contains(t)) {
                        continue;
                    }
                }
                out.push(e);
            }
        }
        if out.is_empty() || !only_plain {
            // Repli : préfixe LIKE sur l'URL ou le titre (caractères spéciaux, schémas…).
            let escaped = query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let sql = format!(
                "SELECT {COLS} FROM history h
                 WHERE h.url LIKE ?1 ESCAPE '\\' OR h.url LIKE ?2 ESCAPE '\\' OR h.title LIKE ?1 ESCAPE '\\'
                 ORDER BY h.visit_count DESC, h.last_visited_ms DESC LIMIT ?3"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(
                params![
                    format!("{escaped}%"),
                    format!("%://{escaped}%"),
                    limit as i64
                ],
                row_to_entry,
            )?;
            for r in rows {
                let e = r?;
                if !out.iter().any(|o| o.id == e.id) {
                    out.push(e);
                }
            }
            out.truncate(limit);
        }
        out.retain(|e| is_recordable_url(&e.url));
        Ok(out)
    }

    pub fn recent_history(&self, limit: usize) -> StorageResult<Vec<HistoryEntry>> {
        let sql = format!(
            "SELECT {COLS} FROM history h ORDER BY h.last_visited_ms DESC, h.id DESC LIMIT ?1"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit as i64], row_to_entry)?;
        let mut out = rows.collect::<Result<Vec<_>, _>>()?;
        out.retain(|e| is_recordable_url(&e.url));
        Ok(out)
    }

    pub fn clear_history(&self) -> StorageResult<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM history", [])?;
        tx.execute("DELETE FROM recent_searches", [])?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_search_query(&self, query: &str, now_ms: u64) -> StorageResult<()> {
        let query = query.trim();
        if !is_search_query(query) {
            return Ok(());
        }
        let norm = normalize_search_query(query);
        if norm.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO recent_searches(query, query_norm, last_used_ms) VALUES (?1, ?2, ?3)
             ON CONFLICT(query_norm) DO UPDATE SET
                query = excluded.query,
                search_count = MIN(search_count + 1, 4294967295),
                last_used_ms = excluded.last_used_ms",
            params![query, norm, now_ms.min(i64::MAX as u64) as i64],
        )?;
        tx.execute(
            "DELETE FROM recent_searches WHERE id IN (
                SELECT id FROM recent_searches ORDER BY last_used_ms DESC, id DESC LIMIT -1 OFFSET ?1
            )",
            [MAX_RECENT_SEARCHES],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn search_recent_queries(
        &self,
        prefix: &str,
        limit: usize,
    ) -> StorageResult<Vec<RecentSearch>> {
        let norm = normalize_search_query(prefix);
        let limit = limit.min(MAX_RECENT_SEARCHES as usize) as i64;
        let order = if norm.is_empty() {
            "ORDER BY"
        } else {
            // Classe de correspondance, puis bonus de récence (30 jours) et de fréquence.
            "WHERE instr(query_norm, ?1) > 0
             ORDER BY CASE
                WHEN instr(query_norm, ?1) = 1 THEN 3
                WHEN instr(query_norm, ' ' || ?1) > 0 THEN 2
                ELSE 1
             END DESC,
             12.0 / (1.0 + ((SELECT MAX(last_used_ms) FROM recent_searches) - last_used_ms) / 2592000000.0)
                 + MIN(search_count, 20) DESC,"
        };
        let sql = format!(
            "SELECT query, search_count, last_used_ms FROM recent_searches {order}
             last_used_ms DESC, id DESC LIMIT ?2"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![norm, limit], |r| {
            Ok(RecentSearch {
                query: r.get(0)?,
                search_count: r.get(1)?,
                last_used_ms: r.get::<_, i64>(2)?.max(0) as u64,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn delete_history_entry(&self, id: i64) -> StorageResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM history WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    // ---------- Favoris ----------

    pub fn list_bookmark_folders(&self) -> StorageResult<Vec<BookmarkFolder>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, parent_id, name, created_at_ms FROM bookmark_folders ORDER BY id",
        )?;
        let rows = stmt.query_map([], row_to_bookmark_folder)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn create_bookmark_folder(
        &self,
        name: &str,
        parent_id: i64,
        now_ms: u64,
    ) -> StorageResult<i64> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let id = get_or_create_bookmark_folder(&tx, name, parent_id, now_ms)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_bookmark_folder(&self, id: i64, name: &str) -> StorageResult<()> {
        ensure_editable_bookmark_folder(id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(StorageError::Invalid("Nom de dossier vide".into()));
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE bookmark_folders SET name = ?1 WHERE id = ?2",
            params![name, id],
        )?;
        if changed == 0 {
            return Err(StorageError::Invalid(
                "Dossier de favoris introuvable".into(),
            ));
        }
        tx.execute(
            "UPDATE bookmarks SET folder = ?1 WHERE folder_id = ?2",
            params![name, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn delete_bookmark_folder(&self, id: i64) -> StorageResult<()> {
        ensure_editable_bookmark_folder(id)?;
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        // La colonne ajoutée aux anciennes bases ne peut pas porter de clé étrangère avec ce défaut.
        tx.execute(
            "WITH RECURSIVE descendants(id) AS (
                 SELECT ?1 UNION ALL
                 SELECT f.id FROM bookmark_folders f JOIN descendants d ON f.parent_id = d.id
             )
             DELETE FROM bookmarks WHERE folder_id IN (SELECT id FROM descendants)",
            [id],
        )?;
        tx.execute("DELETE FROM bookmark_folders WHERE id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn add_bookmark(
        &self,
        url: &str,
        title: &str,
        folder: Option<&str>,
        now_ms: u64,
    ) -> StorageResult<Bookmark> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let folder_id = match folder.map(str::trim) {
            None | Some("" | BOOKMARKS_BAR_NAME) => BOOKMARKS_BAR_FOLDER_ID,
            Some(OTHER_BOOKMARKS_NAME) => OTHER_BOOKMARKS_FOLDER_ID,
            Some(name) => {
                get_or_create_bookmark_folder(&tx, name, BOOKMARKS_BAR_FOLDER_ID, now_ms)?
            }
        };
        let bookmark = upsert_bookmark(&tx, url, title, folder_id, now_ms)?;
        tx.commit()?;
        Ok(bookmark)
    }

    pub fn add_bookmark_in_folder(
        &self,
        url: &str,
        title: &str,
        folder_id: i64,
        now_ms: u64,
    ) -> StorageResult<i64> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let bookmark = upsert_bookmark(&tx, url, title, folder_id, now_ms)?;
        tx.commit()?;
        Ok(bookmark.id)
    }

    pub fn find_bookmark_by_url(&self, url: &str) -> StorageResult<Option<Bookmark>> {
        Ok(self
            .conn
            .query_row(
                &format!("{SELECT_BOOKMARKS} WHERE b.url = ?1"),
                [url.trim()],
                row_to_bookmark,
            )
            .optional()?)
    }

    pub fn update_bookmark(&self, id: i64, title: &str, folder_id: i64) -> StorageResult<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let folder = bookmark_folder_name(&tx, folder_id)?;
        let (old_folder_id, old_position) = bookmark_location(&tx, id)?
            .ok_or_else(|| StorageError::Invalid("Favori introuvable".into()))?;
        let position = if old_folder_id == folder_id {
            old_position
        } else {
            next_bookmark_position(&tx, folder_id)?
        };
        tx.execute(
            "UPDATE bookmarks SET title = COALESCE(NULLIF(?1, ''), url), folder = ?2,
                                  folder_id = ?3, position = ?4 WHERE id = ?5",
            params![title.trim(), folder, folder_id, position, id],
        )?;
        if old_folder_id != folder_id {
            compact_bookmark_positions(&tx, old_folder_id)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn move_bookmarks(&self, ids: &[i64], folder_id: i64) -> StorageResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let folder = bookmark_folder_name(&tx, folder_id)?;
        let mut next_position = next_bookmark_position(&tx, folder_id)?;
        let mut old_folders = BTreeSet::new();
        let mut moved = 0;
        {
            let mut stmt = tx.prepare(
                "UPDATE bookmarks SET folder = ?1, folder_id = ?2, position = ?3 WHERE id = ?4",
            )?;
            for &id in ids {
                if let Some((old_folder_id, _)) =
                    bookmark_location(&tx, id)?.filter(|&(old, _)| old != folder_id)
                {
                    moved += stmt.execute(params![folder, folder_id, next_position, id])?;
                    next_position += 1;
                    old_folders.insert(old_folder_id);
                }
            }
        }
        for old_folder_id in old_folders {
            compact_bookmark_positions(&tx, old_folder_id)?;
        }
        tx.commit()?;
        Ok(moved)
    }

    /// Déplace le favori à l'index indiqué dans l'ordre final du dossier cible, à partir de zéro.
    pub fn reorder_bookmark(
        &self,
        id: i64,
        target_folder_id: i64,
        target_index: usize,
    ) -> StorageResult<()> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let (old_folder_id, _) = bookmark_location(&tx, id)?
            .ok_or_else(|| StorageError::Invalid("Favori introuvable".into()))?;
        let folder = bookmark_folder_name(&tx, target_folder_id)?;
        {
            let mut select = tx.prepare(
                "SELECT id FROM bookmarks WHERE folder_id = ?1 AND id != ?2
                 ORDER BY position ASC, id ASC",
            )?;
            let mut ids = select
                .query_map(params![target_folder_id, id], |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?;
            ids.insert(target_index.min(ids.len()), id);
            tx.execute(
                "UPDATE bookmarks SET folder_id = ?1, folder = ?2 WHERE id = ?3",
                params![target_folder_id, folder, id],
            )?;
            let mut update =
                tx.prepare("UPDATE bookmarks SET position = ?1 WHERE id = ?2 AND position != ?1")?;
            for (position, id) in ids.into_iter().enumerate() {
                update.execute(params![position as i64, id])?;
            }
        }
        if old_folder_id != target_folder_id {
            compact_bookmark_positions(&tx, old_folder_id)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_bookmarks(&self, ids: &[i64]) -> StorageResult<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let mut folders = BTreeSet::new();
        let mut deleted = 0;
        {
            let mut stmt = tx.prepare("DELETE FROM bookmarks WHERE id = ?1 RETURNING folder_id")?;
            for &id in ids {
                if let Some(folder_id) = stmt.query_row([id], |r| r.get(0)).optional()? {
                    deleted += 1;
                    folders.insert(folder_id);
                }
            }
        }
        for folder_id in folders {
            compact_bookmark_positions(&tx, folder_id)?;
        }
        tx.commit()?;
        Ok(deleted)
    }

    pub fn remove_bookmark(&self, id: i64) -> StorageResult<bool> {
        Ok(self.delete_bookmarks(&[id])? > 0)
    }

    pub fn remove_bookmark_by_url(&self, url: &str) -> StorageResult<bool> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let folder_id = tx
            .query_row(
                "DELETE FROM bookmarks WHERE url = ?1 RETURNING folder_id",
                [url.trim()],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(folder_id) = folder_id {
            compact_bookmark_positions(&tx, folder_id)?;
        }
        tx.commit()?;
        Ok(folder_id.is_some())
    }

    pub fn is_bookmarked(&self, url: &str) -> bool {
        self.conn
            .query_row(
                "SELECT 1 FROM bookmarks WHERE url = ?1",
                params![url.trim()],
                |_| Ok(()),
            )
            .is_ok()
    }

    pub fn list_bookmarks(&self) -> StorageResult<Vec<Bookmark>> {
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT_BOOKMARKS} ORDER BY b.folder_id ASC, b.position ASC, b.id ASC"
        ))?;
        let rows = stmt.query_map([], row_to_bookmark)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn search_bookmarks(&self, query: &str, limit: usize) -> StorageResult<Vec<Bookmark>> {
        let q = query.trim();
        if q.is_empty() {
            let mut all = self.list_bookmarks()?;
            all.truncate(limit);
            return Ok(all);
        }
        let like = format!(
            "%{}%",
            q.replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let mut stmt = self.conn.prepare(&format!(
            "{SELECT_BOOKMARKS}
             WHERE b.url LIKE ?1 ESCAPE '\\' OR b.title LIKE ?1 ESCAPE '\\' OR f.name LIKE ?1 ESCAPE '\\'
             ORDER BY b.created_at_ms DESC, b.id DESC LIMIT ?2"
        ))?;
        let rows = stmt.query_map(params![like, limit as i64], row_to_bookmark)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    // ---------- Mots de passe (chiffrés) ----------

    pub fn save_password(
        &self,
        origin: &str,
        username: &str,
        password: &str,
        now_ms: u64,
    ) -> StorageResult<PasswordMeta> {
        let origin = normalize_origin(origin);
        if origin.is_empty() || username.is_empty() || password.is_empty() {
            return Err(StorageError::Invalid(
                "origine, identifiant et mot de passe requis".into(),
            ));
        }
        let (nonce, ct) = self.vault.encrypt(&origin, username, password)?;
        self.conn.execute(
            "INSERT INTO passwords(origin, username, nonce, ciphertext, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(origin, username) DO UPDATE SET
                nonce = excluded.nonce,
                ciphertext = excluded.ciphertext,
                updated_at_ms = excluded.updated_at_ms",
            params![origin, username, nonce, ct, now_ms as i64],
        )?;
        Ok(self.conn.query_row(
            "SELECT id, origin, username, updated_at_ms FROM passwords WHERE origin = ?1 AND username = ?2",
            params![origin, username],
            row_to_pwmeta,
        )?)
    }

    pub fn list_passwords(&self) -> StorageResult<Vec<PasswordMeta>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, origin, username, updated_at_ms FROM passwords
             ORDER BY updated_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map([], row_to_pwmeta)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn find_passwords_for_origin(
        &self,
        origin_or_url: &str,
    ) -> StorageResult<Vec<PasswordMeta>> {
        let site = PasswordSite::parse(origin_or_url);
        let origin = normalize_origin(origin_or_url);
        let mut stmt = self.conn.prepare(
            "SELECT id, origin, username, updated_at_ms FROM passwords
             ORDER BY (origin = ?1) DESC, updated_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![origin], row_to_pwmeta)?;
        let mut matches = Vec::new();
        for row in rows {
            let row = row?;
            if row.origin == origin
                || site.as_ref().is_some_and(|site| {
                    PasswordSite::parse(&row.origin).is_some_and(|saved| site.matches(&saved))
                })
            {
                matches.push(row);
            }
        }
        Ok(matches)
    }

    /// Déchiffre à la demande le mot de passe d'une entrée.
    pub fn reveal_password(&self, id: i64) -> StorageResult<Option<String>> {
        let row: Option<(String, String, Vec<u8>, Vec<u8>)> = match self.conn.query_row(
            "SELECT origin, username, nonce, ciphertext FROM passwords WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        ) {
            Ok(v) => Some(v),
            Err(rusqlite::Error::QueryReturnedNoRows) => None,
            Err(e) => return Err(e.into()),
        };
        row.map(|(o, u, n, c)| self.vault.decrypt(&o, &u, &n, &c))
            .transpose()
    }

    pub fn delete_password(&self, id: i64) -> StorageResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM passwords WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    // ---------- Cookies importés (chiffrés) ----------

    pub fn save_imported_cookie(&self, c: &ImportedCookie) -> StorageResult<()> {
        if c.domain.trim().is_empty() || c.name.is_empty() {
            return Err(StorageError::Invalid("cookie sans domaine ou nom".into()));
        }
        let (nonce, ct) = self.vault.encrypt(&c.domain, &c.name, &c.value)?;
        self.conn.execute(
            "INSERT INTO imported_cookies(domain, path, name, nonce, ciphertext, secure, expires_unix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(domain, path, name) DO UPDATE SET
                nonce = excluded.nonce,
                ciphertext = excluded.ciphertext,
                secure = excluded.secure,
                expires_unix = excluded.expires_unix",
            params![c.domain, c.path, c.name, nonce, ct, c.secure, c.expires_unix],
        )?;
        Ok(())
    }

    /// Cookies applicables à `host` : domaine exact, `.host` ou domaine parent (`.parent`).
    pub fn cookies_for_host(&self, host: &str) -> StorageResult<Vec<ImportedCookie>> {
        let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return Ok(Vec::new());
        }
        let mut candidates = Vec::new();
        let mut suffix = host.as_str();
        loop {
            candidates.push(suffix.to_string());
            candidates.push(format!(".{suffix}"));
            match suffix.split_once('.') {
                Some((_, rest)) if rest.contains('.') => suffix = rest,
                _ => break,
            }
        }
        let mut stmt = self.conn.prepare(
            "SELECT domain, path, name, nonce, ciphertext, secure, expires_unix
             FROM imported_cookies WHERE lower(domain) = ?1 ORDER BY id",
        )?;
        let mut out = Vec::new();
        for cand in &candidates {
            let rows = stmt.query_map(params![cand], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                    r.get::<_, bool>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?;
            for row in rows {
                let (domain, path, name, nonce, ct, secure, expires_unix) = row?;
                let value = self.vault.decrypt(&domain, &name, &nonce, &ct)?;
                out.push(ImportedCookie {
                    domain,
                    path,
                    name,
                    value,
                    secure,
                    expires_unix,
                });
            }
        }
        Ok(out)
    }

    pub fn count_imported_cookies(&self) -> usize {
        self.conn
            .query_row("SELECT COUNT(*) FROM imported_cookies", [], |r| {
                r.get::<_, i64>(0)
            })
            .map_or(0, |n| n.max(0) as usize)
    }

    /// Insère une entrée d'historique importée en conservant compteur et date d'origine.
    pub(crate) fn import_history_row(
        &self,
        url: &str,
        title: &str,
        visit_count: u32,
        last_visited_ms: u64,
    ) -> StorageResult<bool> {
        let url = url.trim();
        if !is_recordable_url(url) {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO history(url, title, visit_count, last_visited_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET
                visit_count = MAX(visit_count, excluded.visit_count),
                last_visited_ms = MAX(last_visited_ms, excluded.last_visited_ms),
                title = CASE WHEN excluded.title <> '' THEN excluded.title ELSE title END",
            params![
                url,
                title.trim(),
                visit_count.max(1) as i64,
                last_visited_ms as i64
            ],
        )?;
        Ok(true)
    }

    // ---------- Fichiers JSON ----------

    fn read_json<T: DeserializeOwned>(&self, name: &str) -> Option<T> {
        let bytes = fs::read(self.dir.as_ref()?.join(name)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_json<T: Serialize + ?Sized>(&self, name: &str, value: &T) -> StorageResult<()> {
        static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

        let Some(dir) = &self.dir else { return Ok(()) };
        let bytes = serde_json::to_vec_pretty(value)?;
        let process = std::process::id();
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{name}.{process}.{id}.tmp"));
        let result = fs::write(&tmp, bytes).and_then(|()| fs::rename(&tmp, dir.join(name)));
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        Ok(())
    }

    // ---------- Extensions déclaratives ----------

    /// Liste des extensions installées. Une absence de fichier donne une liste vide ;
    /// un stockage illisible ou invalide renvoie une erreur (l'appelant ne doit alors
    /// pas le réécrire au démarrage).
    pub fn load_extensions(&self) -> Result<Vec<InstalledExtension>, String> {
        let Some(path) = self.extensions_path() else {
            return Ok(Vec::new());
        };
        let bytes = match read_bounded(&path, MAX_EXTENSIONS_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(ReadError::Missing) => return Ok(Vec::new()),
            Err(ReadError::Other(e)) => {
                return Err(format!("stockage des extensions illisible : {e}"))
            }
        };
        let items: Vec<InstalledExtension> = serde_json::from_slice(&bytes)
            .map_err(|e| format!("stockage des extensions invalide : {e}"))?;
        validate_installation(&items)
            .map_err(|e| format!("stockage des extensions invalide : {e}"))?;
        Ok(items)
    }

    /// Enregistre la liste (validée) dans `extensions/installed.json`, hors des fichiers du
    /// profil, par écriture atomique. Un fichier existant illisible est d'abord sauvegardé
    /// en `installed.json.illisible`.
    pub fn save_extensions(&self, items: &[InstalledExtension]) -> Result<(), String> {
        validate_installation(items)?;
        let Some(path) = self.extensions_path() else {
            return Ok(());
        };
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return Err("chemin de stockage des extensions invalide".to_string());
        };
        let bytes = serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?;
        fs::create_dir_all(dir).map_err(|e| format!("création du dossier des extensions : {e}"))?;
        if path.exists() && self.load_extensions().is_err() {
            let backup = dir.join(format!("{name}.illisible"));
            if !backup.exists() {
                fs::copy(&path, &backup)
                    .map_err(|e| format!("sauvegarde du stockage illisible : {e}"))?;
            }
        }
        write_atomic(dir, name, &bytes).map_err(|e| format!("écriture des extensions : {e}"))
    }

    fn extensions_path(&self) -> Option<PathBuf> {
        self.dir
            .as_ref()
            .map(|dir| dir.join(EXTENSIONS_DIR).join(EXTENSIONS_FILE))
    }

    pub fn load_settings(&self) -> AppSettings {
        let mut settings: AppSettings = self.read_json("settings.json").unwrap_or_default();
        migrate_legacy_memory_delays(&mut settings);
        settings
    }

    pub fn has_saved_settings(&self) -> bool {
        self.dir
            .as_ref()
            .is_some_and(|dir| dir.join("settings.json").is_file())
    }

    pub fn save_settings(&self, settings: &AppSettings) -> StorageResult<()> {
        self.write_json("settings.json", settings)
    }

    pub fn import_browser_profile(&self, browser: &DetectedBrowser) -> StorageResult<ImportReport> {
        self.import_browser_profile_with_selection(browser, ImportSelection::default())
    }

    pub fn import_browser_profile_with_selection(
        &self,
        browser: &DetectedBrowser,
        selection: ImportSelection,
    ) -> StorageResult<ImportReport> {
        let report = import::import_profile(self, browser, selection, import::now_ms());
        self.checkpoint_after_write();
        Ok(report)
    }

    pub fn import_bookmarks_html(&self, html: &str) -> StorageResult<ImportReport> {
        let report = import::import_bookmarks_html(self, html);
        self.checkpoint_after_write();
        report
    }

    pub fn load_shortcuts(&self) -> Vec<Shortcut> {
        self.read_json("shortcuts.json")
            .unwrap_or_else(default_shortcuts)
    }

    pub fn save_shortcuts(&self, shortcuts: &[Shortcut]) -> StorageResult<()> {
        self.write_json("shortcuts.json", shortcuts)
    }

    pub fn load_session(&self) -> Option<SavedSession> {
        self.read_json("session.json")
    }

    pub fn save_session(&self, session: &SavedSession) -> StorageResult<()> {
        self.write_json("session.json", session)
    }

    pub fn save_windows_session(&self, session: &SavedWindows) -> StorageResult<()> {
        self.write_json("sessions.json", session)
    }

    pub fn load_windows_session(&self) -> Option<SavedWindows> {
        self.read_json::<SavedWindows>("sessions.json")
            .filter(|session| !session.windows.is_empty())
            .or_else(|| {
                self.load_session().map(|session| SavedWindows {
                    version: 1,
                    windows: vec![session],
                    focused: 0,
                })
            })
    }
}

/// Importe le profil détecté et consolide les écritures disponibles du journal WAL.
pub fn import_browser_profile(
    storage: &Storage,
    browser: &DetectedBrowser,
    now_ms: u64,
) -> ImportReport {
    let report = import::import_browser_profile(storage, browser, now_ms);
    storage.checkpoint_after_write();
    report
}

pub fn import_passwords_csv(storage: &Storage, content: &str, now_ms: u64) -> StorageResult<usize> {
    let result = import::import_passwords_csv(storage, content, now_ms);
    storage.checkpoint_after_write();
    result
}

pub fn import_cookies_content(storage: &Storage, content: &str) -> StorageResult<usize> {
    let result = import::import_cookies_content(storage, content);
    storage.checkpoint_after_write();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("imagine-storage-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn recordable_url_rules() {
        for u in [
            "about:blank",
            "https://youtube.com/embed/?enablejsapi=1",
            "https://ep2.adtrafficquality.google/sodar/sodar2.html",
            "https://google.com/goto?url=foo",
            "https://accounts.google.com/RotateCookies",
            "https://ogs.google.com/widget",
            "https://www.gstatic.com/x.js",
            "https://play.google.com/log?format=json",
            "data:text/html,hi",
            "file:///tmp/a",
            "imagine://newtab",
            "https://",
            "",
        ] {
            assert!(!is_recordable_url(u), "{u}");
        }
        for u in [
            "https://www.youtube.com/watch?v=123",
            "https://www.youtube.com/",
            "https://www.google.com/search?q=rust",
            "https://x.com/home",
            "https://threejs.org/examples/",
            "https://github.com/a/b",
            "https://mail.google.com/mail/u/0/",
            "https://fr.wikipedia.org/wiki/Rust",
            "https://blindly.imnglab.dev",
        ] {
            assert!(is_recordable_url(u), "{u}");
        }
    }

    #[test]
    fn purge_removes_polluted_rows() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://github.com", "GitHub", 1).unwrap();
        for (i, u) in [
            "about:blank",
            "https://youtube.com/embed/?x=1",
            "https://ep2.adtrafficquality.google/sodar/s.html",
        ]
        .iter()
        .enumerate()
        {
            s.conn
                .execute(
                    "INSERT INTO history(url, title, visit_count, last_visited_ms) VALUES (?1, 'YouTube', 1, ?2)",
                    params![u, i as i64],
                )
                .unwrap();
        }
        assert_eq!(s.purge_unrecordable_history().unwrap(), 3);
        let r = s.recent_history(10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].url, "https://github.com");
        assert!(s.search_history("youtube", 10).unwrap().is_empty());
        s.record_visit("about:blank", "x", 5).unwrap();
        assert_eq!(s.recent_history(10).unwrap().len(), 1);
    }

    #[test]
    fn purge_removes_invalid_history_across_batches() {
        let storage = Storage::open_in_memory().unwrap();
        let tx = storage.conn.unchecked_transaction().unwrap();
        let mut valid = Vec::new();
        let mut invalid_count = 0;
        {
            let mut insert = tx
                .prepare(
                    "INSERT INTO history(id, url, title, visit_count, last_visited_ms)
                 VALUES (?1, ?2, ?3, 1, 0)",
                )
                .unwrap();
            for id in std::iter::once(i64::MIN).chain(1..=2105).chain([i64::MAX]) {
                let keep = id % 2 == 0 && id != i64::MIN;
                let (url, title) = if keep {
                    valid.push(id);
                    (format!("https://example.org/{id}"), "Conserver")
                } else {
                    invalid_count += 1;
                    (format!("about:blank#{id}"), "Pollution")
                };
                insert.execute(params![id, url, title]).unwrap();
            }
        }
        tx.commit().unwrap();

        assert_eq!(storage.purge_unrecordable_history().unwrap(), invalid_count);
        assert_eq!(storage.purge_unrecordable_history().unwrap(), 0);
        let mut remaining: Vec<_> = storage
            .recent_history(2200)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        remaining.sort_unstable();
        assert_eq!(remaining, valid);
        assert!(storage.search_history("Pollution", 10).unwrap().is_empty());
        assert_eq!(storage.search_history("Conserver", 1).unwrap().len(), 1);
        storage.checkpoint().unwrap();
    }

    #[test]
    fn upsert_and_ignore_internal() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("imagine://newtab", "Nouvel onglet", 1)
            .unwrap();
        s.record_visit("https://doc.rust-lang.org/book/", "The Book", 10)
            .unwrap();
        s.record_visit("https://doc.rust-lang.org/book/", "", 20)
            .unwrap();
        let r = s.recent_history(10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].visit_count, 2);
        assert_eq!(r[0].title, "The Book");
        assert_eq!(r[0].last_visited_ms, 20);
    }

    #[test]
    fn fts_search_and_ranking() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://github.com", "GitHub", 1).unwrap();
        s.record_visit("https://doc.rust-lang.org/book/", "The Rust Book", 2)
            .unwrap();
        s.record_visit("https://crates.io", "Rust packages", 3)
            .unwrap();
        s.record_visit("https://crates.io", "Rust packages", 4)
            .unwrap();
        let r = s.search_history("rus", 10).unwrap();
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|e| e.title.contains("Rust")));
        let r = s.search_history("git", 10).unwrap();
        assert_eq!(r[0].url, "https://github.com");
        // Le titre mis à jour est bien réindexé.
        s.record_visit("https://github.com", "Forge logicielle", 5)
            .unwrap();
        assert!(s.search_history("forge", 10).unwrap().len() == 1);
        assert!(s.search_history("zzzz", 10).unwrap().is_empty());
    }

    #[test]
    fn special_chars_fallback() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://a.com/x?q=1", "A", 1).unwrap();
        assert_eq!(s.search_history("https://a.com/x?", 5).unwrap().len(), 1);
        assert_eq!(s.search_history("\"(*", 5).unwrap().len(), 0);
        assert_eq!(s.search_history("a.com", 5).unwrap().len(), 1);
    }

    #[test]
    fn punctuated_search_ignores_unrelated_prefixes() {
        let s = Storage::open_in_memory().unwrap();
        for i in 0..20 {
            s.record_visit(&format!("https://meteo{i}.example.com/"), "Météo", 10 + i)
                .unwrap();
        }
        s.record_visit("https://isocpp.org/", "Apprendre le C++ moderne", 1)
            .unwrap();
        s.record_visit("https://amazon.com/", "Amazon", 2).unwrap();
        s.record_visit("https://a.com/", "A", 3).unwrap();
        s.record_visit("https://exemple.fr/", "C’est l’été à la plage", 4)
            .unwrap();
        let urls = |query: &str| -> Vec<String> {
            let found = s.search_history(query, 5).unwrap();
            found.into_iter().map(|e| e.url).collect()
        };
        assert_eq!(urls("c++"), ["https://isocpp.org/"]);
        assert_eq!(urls("c++ apprendre"), ["https://isocpp.org/"]);
        assert_eq!(urls("a.com"), ["https://a.com/"]);
        assert_eq!(urls("http://a.com"), ["https://a.com/"]);
        // Mots non contigus, accents et apostrophe droite : la ponctuation d'un mot ne filtre pas.
        assert_eq!(urls("plage ete"), ["https://exemple.fr/"]);
        assert_eq!(urls("l'été"), ["https://exemple.fr/"]);
        assert_eq!(urls("\"plage\" ?"), ["https://exemple.fr/"]);
        assert!(urls("c#").is_empty());
        assert_eq!(urls("example.com").len(), 5);
    }

    #[test]
    fn clear_history_empties_fts() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://github.com", "GitHub", 1).unwrap();
        s.record_search_query("rust lang", 1).unwrap();
        s.clear_history().unwrap();
        assert!(s.recent_history(5).unwrap().is_empty());
        assert!(s.search_history("github", 5).unwrap().is_empty());
        assert!(s.search_recent_queries("", 5).unwrap().is_empty());
    }

    #[test]
    fn recent_searches_normalize_and_keep_the_latest_form() {
        let s = Storage::open_in_memory().unwrap();
        for (i, query) in [
            "meteo  PARIS",
            " Météo Paris ",
            "méte\u{301}o\tParis",
            "météo paris",
        ]
        .into_iter()
        .enumerate()
        {
            s.record_search_query(query, i as u64 + 1).unwrap();
        }
        for query in [
            "",
            " ",
            "https://example.com",
            "http://example.fr",
            "example.fr",
            "IMAGINE://settings",
            &"é".repeat(201),
        ] {
            s.record_search_query(query, 100).unwrap();
        }
        assert_eq!(
            normalize_search_query(" Œuf À CÔTÉ\tdu jardin "),
            "oeuf a cote du jardin"
        );
        assert_eq!(s.search_recent_queries("", 10).unwrap().len(), 1);
        assert_eq!(
            s.search_recent_queries("meteo", 6).unwrap(),
            [RecentSearch {
                query: "météo paris".into(),
                search_count: 4,
                last_used_ms: 4,
            }]
        );
        assert!(s.search_recent_queries("meteo%", 6).unwrap().is_empty());
    }

    #[test]
    fn recent_searches_rank_by_match_then_frecency() {
        let s = Storage::open_in_memory().unwrap();
        let latest = 2592000000 * 20;
        for (query, count, time) in [
            ("météo fréquente", 6, latest - 1),
            ("météo récente", 1, latest),
            ("météo ancienne", 10, 1),
            ("la météo", 25, latest),
            ("thermométéo", 30, latest),
        ] {
            for _ in 0..count {
                s.record_search_query(query, time).unwrap();
            }
        }
        let queries = |prefix| {
            s.search_recent_queries(prefix, 6)
                .unwrap()
                .into_iter()
                .map(|entry| entry.query)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            queries("meteo"),
            [
                "météo fréquente",
                "météo récente",
                "météo ancienne",
                "la météo",
                "thermométéo",
            ]
        );
        assert_eq!(queries("  ")[0], "thermométéo");
    }

    #[test]
    fn recent_searches_keep_only_the_latest_500() {
        let s = Storage::open_in_memory().unwrap();
        for i in 0..501 {
            s.record_search_query(&format!("requête {i}"), i).unwrap();
        }
        let recent = s.search_recent_queries("", 1_000).unwrap();
        assert_eq!(recent.len(), 500);
        assert_eq!(recent[0].query, "requête 500");
        assert_eq!(recent[499].query, "requête 1");
    }

    #[test]
    fn extracts_queries_from_supported_search_engines_only() {
        for engine in imagine_core::SearchEngineId::ALL {
            let query = "météo + soleil & ciel";
            assert_eq!(
                extract_search_query_from_url(&engine.search_url(query)).as_deref(),
                Some(query)
            );
        }
        assert_eq!(
            extract_search_query_from_url(
                "https://www.google.co.uk/search?hl=fr&q=rust+wgpu#extra"
            )
            .as_deref(),
            Some("rust wgpu")
        );
        for url in [
            "https://google.com.evil.example/search?q=wrong",
            "https://google.com@evil.example/search?q=wrong",
            "https://www.google.com/maps?q=wrong",
            "https://www.google.com/search?q=%xz",
            "https://bing.com/search?q=++",
            "https://duckduckgo.com/#?q=fragment",
        ] {
            assert_eq!(extract_search_query_from_url(url), None, "{url}");
        }
    }

    #[test]
    fn migrates_existing_searches_once() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE history(id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
                visit_count INTEGER NOT NULL, last_visited_ms INTEGER NOT NULL);
             INSERT INTO history(url, title, visit_count, last_visited_ms) VALUES
                ('https://www.google.fr/search?q=M%C3%A9t%C3%A9o', '', 3, 10),
                ('https://www.bing.com/search?q=meteo', '', 1, 5),
                ('https://example.com/?q=météo', '', 2, 20);",
        ).unwrap();
        let storage = Storage::init(conn, None).unwrap();
        let expected = [RecentSearch {
            query: "Météo".into(),
            search_count: 4,
            last_used_ms: 10,
        }];
        assert_eq!(storage.search_recent_queries("", 6).unwrap(), expected);
        let storage = Storage::init(storage.conn, None).unwrap();
        assert_eq!(storage.search_recent_queries("", 6).unwrap(), expected);
    }

    #[test]
    fn files_roundtrip_and_defaults() {
        let d = tmpdir("files");
        let s = Storage::open_at(&d).unwrap();
        assert_eq!(s.data_dir(), Some(d.as_path()));
        assert_eq!(s.load_settings(), AppSettings::default());
        assert_eq!(s.load_shortcuts(), default_shortcuts());
        assert!(s.load_session().is_none());

        let st = AppSettings {
            layout: imagine_core::LayoutMode::Compact,
            compact_tabs_pinned: true,
            compact_hint_dismissed: true,
            adblock_enabled: !AppSettings::default().adblock_enabled,
            ..Default::default()
        };
        s.save_settings(&st).unwrap();
        let saved: serde_json::Value = s.read_json("settings.json").unwrap();
        assert_eq!(saved["layout"], "Compact");
        let sc = vec![Shortcut {
            id: "x".into(),
            title: "X".into(),
            url: "https://x.com".into(),
            monogram: "X".into(),
        }];
        s.save_shortcuts(&sc).unwrap();
        let sess = SavedSession {
            tabs: vec![SavedTab {
                url: "https://a.com".into(),
                title: "A".into(),
                engine: EngineKind::WebView,
                pinned: true,
                scroll_y: 12.5,
            }],
            active_index: 0,
            split_groups: Vec::new(),
        };
        s.save_session(&sess).unwrap();
        s.record_visit("https://a.com", "A", 1).unwrap();
        drop(s);

        let s = Storage::open_at(&d).unwrap();
        assert_eq!(s.load_settings(), st);
        assert_eq!(s.load_shortcuts(), sc);
        assert_eq!(s.load_session(), Some(sess));
        assert_eq!(s.recent_history(5).unwrap().len(), 1);
        assert!(fs::read_dir(&d)
            .unwrap()
            .all(|entry| entry.unwrap().path().extension() != Some("tmp".as_ref())));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn legacy_settings_and_bookmark_json_use_new_defaults() {
        let settings: AppSettings = serde_json::from_str(
            r#"{
                "layout": "Vertical",
                "theme": "Dark",
                "google_suggestions_enabled": false,
                "adblock_enabled": false,
                "show_bookmarks_bar": false,
                "search_engine_name": "Google"
            }"#,
        )
        .unwrap();
        assert!(settings.onboarding_completed);
        assert!(!settings.launch_at_login);
        assert!(AppSettings::default().onboarding_completed);
        assert!(!AppSettings::default().launch_at_login);
        assert_eq!(
            settings,
            AppSettings {
                layout: imagine_core::LayoutMode::Vertical,
                theme: imagine_core::ThemeMode::Dark,
                google_suggestions_enabled: false,
                adblock_enabled: false,
                show_bookmarks_bar: false,
                ..AppSettings::default()
            }
        );

        let bookmark: Bookmark = serde_json::from_str(
            r#"{"id":1,"url":"https://a.com","title":"A","folder":"Barre de favoris","created_at_ms":7}"#,
        )
        .unwrap();
        assert_eq!(bookmark.folder_id, BOOKMARKS_BAR_FOLDER_ID);
        assert_eq!(bookmark.position, 0);
    }

    #[test]
    fn saved_settings_with_legacy_missing_or_unknown_layout_keep_other_preferences() {
        use imagine_core::{AccentColor, LayoutMode, ThemeMode};

        let dir = tmpdir("saved-settings-layout");
        let storage = Storage::open_at(&dir).unwrap();
        for (layout, expected_layout) in [
            (None, LayoutMode::Compact),
            (Some("Horizontal"), LayoutMode::Horizontal),
            (Some("FutureMode"), LayoutMode::Compact),
        ] {
            let mut json = serde_json::json!({
                "theme": "Dark",
                "accent": "Purple",
                "google_suggestions_enabled": false,
                "adblock_enabled": false,
                "search_engine_name": "Google"
            });
            if let Some(layout) = layout {
                json["layout"] = serde_json::json!(layout);
            }
            fs::write(
                dir.join("settings.json"),
                serde_json::to_vec(&json).unwrap(),
            )
            .unwrap();
            assert_eq!(
                storage.load_settings(),
                AppSettings {
                    layout: expected_layout,
                    compact_tabs_pinned: false,
                    compact_hint_dismissed: false,
                    theme: ThemeMode::Dark,
                    accent: AccentColor::Purple,
                    google_suggestions_enabled: false,
                    adblock_enabled: false,
                    ..AppSettings::default()
                },
                "{layout:?}",
            );
        }
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn saved_settings_require_a_file_in_the_profile() {
        let memory = Storage::open_in_memory().unwrap();
        memory.save_settings(&AppSettings::default()).unwrap();
        assert!(!memory.has_saved_settings());

        let dir = tmpdir("saved-settings");
        let storage = Storage::open_at(&dir).unwrap();
        assert!(!storage.has_saved_settings());
        storage.save_settings(&AppSettings::default()).unwrap();
        assert!(storage.has_saved_settings());
        fs::write(dir.join("settings.json"), "invalid json").unwrap();
        assert!(storage.has_saved_settings());
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn appearance_settings_roundtrip_and_clamp_chrome_opacity() {
        let settings = AppSettings {
            bookmarks_bar_mode: imagine_core::BookmarksBarMode::Always,
            chrome_translucent: false,
            chrome_opacity: 75,
            ..AppSettings::default()
        };
        let mut json = serde_json::to_value(&settings).unwrap();
        assert_eq!(
            serde_json::from_value::<AppSettings>(json.clone()).unwrap(),
            settings
        );
        for (input, expected) in [
            (0, 20),
            (19, 20),
            (20, 20),
            (68, 68),
            (100, 100),
            (255, 100),
            (-10, 20),
        ] {
            json["chrome_opacity"] = serde_json::json!(input);
            let loaded: AppSettings = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(loaded.chrome_opacity, expected);
        }
    }

    fn write_memory_policy_profile(
        dir: &std::path::Path,
        edit: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) {
        let mut value = serde_json::to_value(AppSettings::default()).unwrap();
        edit(value["memory_policy"].as_object_mut().unwrap());
        fs::write(dir.join("settings.json"), value.to_string()).unwrap();
    }

    #[test]
    fn legacy_standard_memory_delays_are_migrated_on_load() {
        let dir = tmpdir("memory-legacy-standard");
        let storage = Storage::open_at(&dir).unwrap();
        write_memory_policy_profile(&dir, |policy| {
            policy.insert("min_protect_after_active_ms".into(), 10_000.into());
            policy.insert("hibernate_after_ms".into(), 120_000.into());
            policy.insert("max_live_webviews".into(), 3.into());
            policy.insert("hibernate_on_os_pressure".into(), false.into());
        });
        let policy = storage.load_settings().memory_policy;
        let current = imagine_core::MemoryPolicy::default();
        assert_eq!(policy.min_protect_after_active_ms, 60_000);
        assert_eq!(policy.hibernate_after_ms, 300_000);
        assert_eq!(policy.max_live_webviews, 3);
        assert!(!policy.hibernate_on_os_pressure);
        assert_eq!(policy.throttle_after_ms, current.throttle_after_ms);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn non_legacy_memory_delays_are_preserved_on_load() {
        let cases: [(u64, u64, usize); 5] = [
            (5_000, 60_000, 1),   // Éco
            (10_000, 300_000, 2), // seul le délai de veille diffère de l'ancien standard
            (30_000, 120_000, 2), // seule la protection diffère de l'ancien standard
            (15_000, 90_000, 2),  // personnalisé
            (60_000, 300_000, 2), // déjà aux défauts actuels
        ];
        for (index, (protect, hibernate, live)) in cases.into_iter().enumerate() {
            let dir = tmpdir(&format!("memory-preserved-{index}"));
            let storage = Storage::open_at(&dir).unwrap();
            write_memory_policy_profile(&dir, |policy| {
                policy.insert("min_protect_after_active_ms".into(), protect.into());
                policy.insert("hibernate_after_ms".into(), hibernate.into());
                policy.insert("max_live_webviews".into(), live.into());
            });
            let policy = storage.load_settings().memory_policy;
            assert_eq!(
                (
                    policy.min_protect_after_active_ms,
                    policy.hibernate_after_ms
                ),
                (protect, hibernate),
                "cas {index}"
            );
            assert_eq!(policy.max_live_webviews, live, "cas {index}");
            drop(storage);
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn classic_tabs_autohide_persists_and_defaults_on_for_legacy_profiles() {
        let dir = tmpdir("classic-autohide");
        let storage = Storage::open_at(&dir).unwrap();
        let disabled = AppSettings {
            layout: imagine_core::LayoutMode::Horizontal,
            classic_tabs_autohide: false,
            ..AppSettings::default()
        };
        storage.save_settings(&disabled).unwrap();
        assert!(!storage.load_settings().classic_tabs_autohide);
        assert_eq!(storage.load_settings(), disabled);

        // Profil antérieur à l'option : la clé est absente, le masquage est activé.
        let mut legacy = serde_json::to_value(&disabled).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("classic_tabs_autohide");
        fs::write(dir.join("settings.json"), legacy.to_string()).unwrap();
        let loaded = storage.load_settings();
        assert!(loaded.classic_tabs_autohide);
        assert_eq!(loaded.layout, imagine_core::LayoutMode::Horizontal);
        drop(storage);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn windows_session_roundtrip_takes_priority_over_legacy_session() {
        let dir = tmpdir("windows-session");
        let storage = Storage::open_at(&dir).unwrap();
        let page = SavedTab {
            url: "https://example.com".into(),
            title: "Example".into(),
            engine: EngineKind::WebView,
            pinned: true,
            scroll_y: 12.5,
        };
        let first = SavedSession {
            tabs: (0..5)
                .map(|i| SavedTab {
                    url: format!("https://example.com/{i}"),
                    ..page.clone()
                })
                .collect(),
            active_index: 3,
            split_groups: vec![
                SavedSplitGroup {
                    layout: SplitLayout::TwoRows,
                    pane_indices: vec![0, 1],
                    primary_ratio: 0.62,
                    secondary_ratio: 0.5,
                    active_pane: 1,
                },
                SavedSplitGroup {
                    layout: SplitLayout::OnePlusTwo,
                    pane_indices: vec![2, 3, 4],
                    primary_ratio: 0.35,
                    secondary_ratio: 0.47,
                    active_pane: 1,
                },
            ],
        };
        let mut second = first.clone();
        second.tabs[0].url = "https://doc.rust-lang.org".into();
        second.split_groups.clear();
        let session = SavedWindows {
            version: 1,
            windows: vec![first.clone(), second],
            focused: 1,
        };
        storage.save_session(&first).unwrap();
        storage.save_windows_session(&session).unwrap();
        drop(storage);

        let storage = Storage::open_at(&dir).unwrap();
        assert_eq!(storage.load_windows_session().as_ref(), Some(&session));
        assert_eq!(storage.load_session(), Some(first));
        let bytes = fs::read(dir.join("sessions.json")).unwrap();
        assert_eq!(
            serde_json::from_slice::<SavedWindows>(&bytes).unwrap(),
            session
        );
        drop(storage);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_session_falls_back_to_single_window() {
        let dir = tmpdir("legacy-session");
        let storage = Storage::open_at(&dir).unwrap();
        let legacy = SavedSession {
            tabs: vec![SavedTab {
                url: "https://example.com".into(),
                title: "Example".into(),
                engine: EngineKind::WebView,
                pinned: false,
                scroll_y: 120.0,
            }],
            active_index: 0,
            split_groups: Vec::new(),
        };
        assert_eq!(storage.load_windows_session(), None);
        let mut legacy_json = serde_json::to_value(&legacy).unwrap();
        legacy_json.as_object_mut().unwrap().remove("split_groups");
        fs::write(dir.join("session.json"), legacy_json.to_string()).unwrap();
        assert_eq!(storage.load_session(), Some(legacy.clone()));
        let expected = SavedWindows {
            version: 1,
            windows: vec![legacy],
            focused: 0,
        };
        assert_eq!(storage.load_windows_session().as_ref(), Some(&expected));
        for contents in ["", "{oops", r#"{"version":1,"windows":[],"focused":0}"#] {
            fs::write(dir.join("sessions.json"), contents).unwrap();
            assert_eq!(storage.load_windows_session().as_ref(), Some(&expected));
        }
        let legacy_windows = serde_json::json!({
            "version": 1,
            "windows": [legacy_json.clone(), legacy_json],
            "focused": 1,
        });
        fs::write(dir.join("sessions.json"), legacy_windows.to_string()).unwrap();
        let restored = storage.load_windows_session().unwrap();
        assert_eq!(restored.focused, 1);
        assert_eq!(
            restored.windows,
            [expected.windows[0].clone(), expected.windows[0].clone()]
        );

        let memory = Storage::open_in_memory().unwrap();
        memory.save_windows_session(&expected).unwrap();
        assert_eq!(memory.load_windows_session(), None);
        drop(storage);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_falls_back() {
        let d = tmpdir("corrupt");
        let s = Storage::open_at(&d).unwrap();
        fs::write(d.join("session.json"), "{oops").unwrap();
        assert!(s.load_session().is_none());
        let _ = fs::remove_dir_all(&d);
    }

    fn ext_item(id: &str, keyword: Option<&str>, enabled: bool) -> InstalledExtension {
        use imagine_core::extensions::{HideRule, SearchShortcut};
        InstalledExtension {
            manifest: ExtensionManifest {
                id: id.into(),
                name: format!("Extension {id}"),
                version: "1.0.0".into(),
                description: String::new(),
                theme: None,
                accent: None,
                search: keyword.map(|k| SearchShortcut {
                    keyword: k.into(),
                    url: "https://www.youtube.com/results?search_query=%s".into(),
                }),
                hide: vec![HideRule {
                    origin: "https://www.youtube.com".into(),
                    selectors: vec!["#related".into()],
                }],
            },
            enabled,
            catalog_sha256: None,
        }
    }

    const MINIMAL_EXT: &str = r##"{"id":"youtube-zen","name":"YouTube Zen","version":"1.0.0","hide":[{"origin":"https://www.youtube.com","selectors":["#related"]}]}"##;

    #[test]
    fn read_extension_manifest_accepts_minimal_json() {
        let d = tmpdir("ext-read");
        fs::create_dir_all(&d).unwrap();
        let f = d.join("zen.imagine-ext");
        fs::write(&f, MINIMAL_EXT).unwrap();
        let m = read_extension_manifest(&f).unwrap();
        assert_eq!(m.id, "youtube-zen");
        assert_eq!(m.hide[0].selectors, vec!["#related".to_string()]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn read_extension_manifest_rejects_bad_files() {
        let d = tmpdir("ext-bad");
        fs::create_dir_all(&d).unwrap();
        let write = |name: &str, content: &[u8]| {
            let f = d.join(name);
            fs::write(&f, content).unwrap();
            f
        };
        assert!(read_extension_manifest(&d.join("absent.imagine-ext"))
            .unwrap_err()
            .contains("introuvable"));
        assert!(
            read_extension_manifest(&d).is_err(),
            "un dossier n'est pas un manifeste"
        );
        for (name, content) in [
            ("empty", &b""[..]),
            ("garbage", b"{oops"),
            ("binary", &[0xff, 0xfe, 0x00, 0x01]),
            ("bom", b"\xef\xbb\xbf{}"),
            ("array", b"[]"),
            ("unknown", br#"{"id":"ab","name":"X","version":"1.0.0","theme":"Dark","js":"x"}"#),
            ("nothing", br#"{"id":"ab","name":"X","version":"1.0.0"}"#),
            ("version", br#"{"id":"ab","name":"X","version":"1.0","theme":"Dark"}"#),
            (
                "evil-url",
                br#"{"id":"ab","name":"X","version":"1.0.0","search":{"keyword":"yt","url":"https://www.youtube.com@evil.com/?q=%s"}}"#,
            ),
            (
                "evil-origin",
                br##"{"id":"ab","name":"X","version":"1.0.0","hide":[{"origin":"https://*.youtube.com","selectors":["#a"]}]}"##,
            ),
            (
                "css",
                br##"{"id":"ab","name":"X","version":"1.0.0","hide":[{"origin":"https://a.fr","selectors":["#a{display:none}"]}]}"##,
            ),
            ("color", br##"{"id":"ab","name":"X","version":"1.0.0","accent":"#ff0000"}"##),
            ("control-name", b"{\"id\":\"ab\",\"name\":\"X\\u0007\",\"version\":\"1.0.0\",\"theme\":\"Dark\"}"),
        ] {
            let f = write(name, content);
            assert!(read_extension_manifest(&f).is_err(), "{name}");
        }
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn read_extension_manifest_is_bounded_to_64_kib() {
        let d = tmpdir("ext-size");
        fs::create_dir_all(&d).unwrap();
        let f = d.join("big.imagine-ext");
        let pad = |len: usize| {
            let head = r#"{"id":"ab","name":"X","version":"1.0.0","theme":"Dark","description":""#;
            let tail = r#""}"#;
            format!("{head}{}{tail}", " ".repeat(len - head.len() - tail.len()))
        };
        // Juste à la limite : lu puis refusé pour une autre raison (description trop longue),
        // jamais pour la taille.
        fs::write(&f, pad(MAX_MANIFEST_BYTES as usize)).unwrap();
        let e = read_extension_manifest(&f).unwrap_err();
        assert!(!e.contains("volumineux"), "{e}");
        fs::write(&f, pad(MAX_MANIFEST_BYTES as usize + 1)).unwrap();
        let e = read_extension_manifest(&f).unwrap_err();
        assert!(e.contains("volumineux"), "{e}");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn extensions_missing_file_gives_empty_list() {
        let d = tmpdir("ext-missing");
        let s = Storage::open_at(&d).unwrap();
        assert_eq!(s.load_extensions().unwrap(), vec![]);
        let mem = Storage::open_in_memory().unwrap();
        assert_eq!(mem.load_extensions().unwrap(), vec![]);
        mem.save_extensions(&[ext_item("ext-a", None, true)])
            .unwrap();
        assert_eq!(
            mem.load_extensions().unwrap(),
            vec![],
            "pas de dossier : rien de persisté"
        );
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn extensions_roundtrip_in_separate_storage() {
        let d = tmpdir("ext-roundtrip");
        let s = Storage::open_at(&d).unwrap();
        let items = vec![
            ext_item("ext-a", Some("yt"), true),
            ext_item("ext-b", Some("yt"), false),
        ];
        s.save_extensions(&items).unwrap();
        assert!(d.join("extensions").join("installed.json").is_file());
        assert!(
            !d.join("settings.json").exists(),
            "le profil n'est pas touché"
        );
        assert!(!d.join("session.json").exists());
        let names: Vec<_> = fs::read_dir(d.join("extensions"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["installed.json".to_string()],
            "aucun temporaire laissé"
        );
        drop(s);
        let s = Storage::open_at(&d).unwrap();
        assert_eq!(s.load_extensions().unwrap(), items);
        s.save_extensions(&[]).unwrap();
        assert_eq!(s.load_extensions().unwrap(), vec![]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn save_extensions_rejects_invalid_lists_without_writing() {
        let d = tmpdir("ext-invalid-save");
        let s = Storage::open_at(&d).unwrap();
        let good = vec![ext_item("ext-a", Some("yt"), true)];
        s.save_extensions(&good).unwrap();
        let dup_id = vec![
            ext_item("ext-a", None, true),
            ext_item("ext-a", None, false),
        ];
        assert!(s.save_extensions(&dup_id).is_err());
        let dup_kw = vec![
            ext_item("ext-a", Some("yt"), true),
            ext_item("ext-b", Some("yt"), true),
        ];
        assert!(s.save_extensions(&dup_kw).is_err());
        let many: Vec<_> = (0..21)
            .map(|i| ext_item(&format!("ext-{i}"), None, true))
            .collect();
        assert!(s.save_extensions(&many).is_err());
        assert_eq!(s.load_extensions().unwrap(), good);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn unreadable_extensions_storage_is_reported_and_preserved() {
        let d = tmpdir("ext-unreadable");
        let s = Storage::open_at(&d).unwrap();
        let dir = d.join("extensions");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("installed.json");
        for content in [
            "{oops".to_string(),
            "{}".to_string(),
            r#"[{"manifest":{"id":"ab","name":"X","version":"1.0.0","theme":"Dark"},"enabled":true,"x":1}]"#.to_string(),
            r#"[{"manifest":{"id":"ab","name":"X","version":"nope","theme":"Dark"},"enabled":true}]"#.to_string(),
            " ".repeat(2 * 1024 * 1024 + 1),
        ] {
            fs::write(&file, &content).unwrap();
            assert!(s.load_extensions().is_err(), "{}", &content[..content.len().min(40)]);
            assert_eq!(fs::read_to_string(&file).unwrap(), content, "la lecture ne modifie rien");
        }
        // Une écriture explicite sauvegarde d'abord le contenu illisible.
        fs::write(&file, "{oops").unwrap();
        s.save_extensions(&[ext_item("ext-a", None, true)]).unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("installed.json.illisible")).unwrap(),
            "{oops"
        );
        assert_eq!(s.load_extensions().unwrap().len(), 1);
        // Un dossier à la place du fichier est une erreur, jamais une liste vide.
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(s.load_extensions().is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn delete_history_entry_updates_fts() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://github.com", "GitHub", 1).unwrap();
        let id = s.recent_history(1).unwrap()[0].id;
        assert!(s.delete_history_entry(id).unwrap());
        assert!(!s.delete_history_entry(id).unwrap());
        assert!(s.search_history("github", 5).unwrap().is_empty());
        assert!(s.recent_history(5).unwrap().is_empty());
    }

    #[test]
    fn bookmarks_lifecycle() {
        let s = Storage::open_in_memory().unwrap();
        let a = s.add_bookmark("https://a.com", "", None, 1).unwrap();
        assert_eq!(a.title, "https://a.com");
        assert_eq!(a.folder, "Barre de favoris");
        let b = s
            .add_bookmark("https://rust-lang.org", "Rust", Some("Dev"), 2)
            .unwrap();
        let a2 = s.add_bookmark("https://a.com", "Site A", None, 3).unwrap();
        assert_eq!(a2.id, a.id);
        assert_eq!(a2.title, "Site A");
        assert_eq!(s.list_bookmarks().unwrap().len(), 2);
        assert_eq!(s.list_bookmarks().unwrap()[0].id, a.id);
        assert!(s.is_bookmarked("https://a.com"));
        assert!(!s.is_bookmarked("https://zzz.com"));
        assert_eq!(s.search_bookmarks("rust", 10).unwrap().len(), 1);
        assert_eq!(s.search_bookmarks("100%", 10).unwrap().len(), 0);
        assert_eq!(s.search_bookmarks("", 10).unwrap().len(), 2);
        assert!(s.remove_bookmark_by_url("https://a.com").unwrap());
        assert!(!s.is_bookmarked("https://a.com"));
        assert!(s.remove_bookmark(b.id).unwrap());
        assert!(!s.remove_bookmark(b.id).unwrap());
        assert!(s.list_bookmarks().unwrap().is_empty());
        assert!(s.add_bookmark("  ", "x", None, 1).is_err());
    }

    #[test]
    fn bookmark_folders_are_nested_and_roots_are_protected() {
        let s = Storage::open_in_memory().unwrap();
        let roots = s.list_bookmark_folders().unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(
            (roots[0].id, roots[0].name.as_str()),
            (BOOKMARKS_BAR_FOLDER_ID, BOOKMARKS_BAR_NAME)
        );
        assert_eq!(
            (roots[1].id, roots[1].name.as_str()),
            (OTHER_BOOKMARKS_FOLDER_ID, OTHER_BOOKMARKS_NAME)
        );
        for root in &roots {
            assert_eq!(root.parent_id, None);
            assert_eq!(root.created_at_ms, 0);
            assert!(s.rename_bookmark_folder(root.id, "Nouveau nom").is_err());
            assert!(s.delete_bookmark_folder(root.id).is_err());
        }

        let rust = s
            .create_bookmark_folder("Rust", BOOKMARKS_BAR_FOLDER_ID, 10)
            .unwrap();
        let nested = s.create_bookmark_folder("Async", rust, 11).unwrap();
        assert_eq!(s.create_bookmark_folder("Async", rust, 12).unwrap(), nested);
        assert!(s.create_bookmark_folder("  ", rust, 13).is_err());
        assert!(s.create_bookmark_folder("Sans parent", -1, 13).is_err());
        let folders = s.list_bookmark_folders().unwrap();
        assert_eq!(folders[0..2], roots);
        assert_eq!(folders[2].parent_id, Some(BOOKMARKS_BAR_FOLDER_ID));
        assert_eq!(
            folders[3],
            BookmarkFolder {
                id: nested,
                parent_id: Some(rust),
                name: "Async".into(),
                created_at_ms: 11,
            }
        );

        let imported = s
            .add_bookmark("https://rust-lang.org", "Rust", Some("Rust"), 14)
            .unwrap();
        assert_eq!(imported.folder_id, rust);
        let nested_bookmark = s
            .add_bookmark_in_folder("https://async.rs", "Async Rust", nested, 15)
            .unwrap();
        let outside = s
            .add_bookmark("https://a.com", "A", Some(OTHER_BOOKMARKS_NAME), 16)
            .unwrap();
        s.rename_bookmark_folder(nested, "Asynchrone").unwrap();
        assert_eq!(
            s.search_bookmarks("Asynchrone", 10).unwrap()[0].id,
            nested_bookmark
        );
        assert_eq!(
            s.find_bookmark_by_url("https://async.rs")
                .unwrap()
                .unwrap()
                .folder,
            "Asynchrone"
        );

        s.delete_bookmark_folder(rust).unwrap();
        assert_eq!(s.list_bookmark_folders().unwrap(), roots);
        assert_eq!(s.list_bookmarks().unwrap(), vec![outside]);
        assert!(!s.is_bookmarked("https://rust-lang.org"));
        assert!(!s.is_bookmarked("https://async.rs"));
    }

    #[test]
    fn bookmarks_can_be_updated_moved_and_deleted_in_groups() {
        let s = Storage::open_in_memory().unwrap();
        let bar = BOOKMARKS_BAR_FOLDER_ID;
        let other = OTHER_BOOKMARKS_FOLDER_ID;
        let folder = s.create_bookmark_folder("Rust", bar, 1).unwrap();
        let a = s
            .add_bookmark_in_folder("https://a.com", "A", folder, 2)
            .unwrap();
        let b = s
            .add_bookmark_in_folder("https://b.com", "B", folder, 3)
            .unwrap();
        let c = s
            .add_bookmark_in_folder("https://c.com", "C", folder, 4)
            .unwrap();
        let d = s.add_bookmark("https://d.com", "D", None, 5).unwrap().id;
        assert_eq!(
            s.add_bookmark_in_folder("https://a.com", "Nouveau titre", folder, 6)
                .unwrap(),
            a
        );
        s.update_bookmark(b, "Titre modifié", folder).unwrap();
        assert_bookmark_order(&s, folder, &[a, b, c]);

        s.update_bookmark(b, "Titre modifié", bar).unwrap();
        let updated = s.find_bookmark_by_url(" https://b.com ").unwrap().unwrap();
        assert_eq!(updated.title, "Titre modifié");
        assert_eq!(updated.folder_id, bar);
        assert_eq!(updated.created_at_ms, 3);
        assert_bookmark_order(&s, bar, &[d, b]);
        assert_bookmark_order(&s, folder, &[a, c]);

        let moved = s
            .add_bookmark("https://a.com", "Nouveau titre", None, 7)
            .unwrap();
        assert_eq!((moved.id, moved.position, moved.created_at_ms), (a, 2, 2));
        assert_bookmark_order(&s, bar, &[d, b, a]);
        assert_bookmark_order(&s, folder, &[c]);

        let e = s
            .add_bookmark_in_folder("https://e.com", "E", other, 8)
            .unwrap();

        assert!(s.move_bookmarks(&[a, b], -1).is_err());
        assert!(s.update_bookmark(a, "Autre titre", -1).is_err());
        assert_eq!(s.move_bookmarks(&[a, b, b, -1, e], other).unwrap(), 2);
        assert_eq!(s.move_bookmarks(&[a, b], other).unwrap(), 0);
        assert_bookmark_order(&s, other, &[e, a, b]);
        assert_bookmark_order(&s, bar, &[d]);

        assert_eq!(s.delete_bookmarks(&[e, e, c, -1]).unwrap(), 2);
        assert_eq!(s.delete_bookmarks(&[]).unwrap(), 0);
        assert_bookmark_order(&s, other, &[a, b]);
        assert!(s.remove_bookmark(a).unwrap());
        assert_bookmark_order(&s, other, &[b]);
        s.move_bookmarks(&[d], other).unwrap();
        assert!(s.remove_bookmark_by_url(" https://b.com ").unwrap());
        assert_bookmark_order(&s, other, &[d]);
        assert!(s.remove_bookmark(d).unwrap());
        assert!(s.list_bookmarks().unwrap().is_empty());
    }

    fn assert_bookmark_order(s: &Storage, folder_id: i64, ids: &[i64]) {
        let actual: Vec<_> = s
            .list_bookmarks()
            .unwrap()
            .into_iter()
            .filter(|b| b.folder_id == folder_id)
            .map(|b| (b.id, b.position))
            .collect();
        let expected: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(position, &id)| (id, position as i64))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn reorder_bookmark_moves_in_both_directions_within_a_folder() {
        let bar = BOOKMARKS_BAR_FOLDER_ID;
        for (from, to, expected) in [
            (0, 2, [1, 2, 0]),
            (2, 0, [2, 0, 1]),
            (0, usize::MAX, [1, 2, 0]),
        ] {
            let s = Storage::open_in_memory().unwrap();
            let ids = ["https://a.com", "https://b.com", "https://c.com"]
                .map(|url| s.add_bookmark_in_folder(url, "", bar, 1).unwrap());
            s.reorder_bookmark(ids[from], bar, to).unwrap();
            assert_bookmark_order(&s, bar, &expected.map(|i| ids[i]));
        }
    }

    #[test]
    fn reorder_bookmark_inserts_into_another_folder_atomically() {
        let s = Storage::open_in_memory().unwrap();
        let bar = BOOKMARKS_BAR_FOLDER_ID;
        let other = OTHER_BOOKMARKS_FOLDER_ID;
        let [a, b, c] = ["https://a.com", "https://b.com", "https://c.com"]
            .map(|url| s.add_bookmark_in_folder(url, "", bar, 1).unwrap());
        let [d, e] = ["https://d.com", "https://e.com"]
            .map(|url| s.add_bookmark_in_folder(url, "", other, 1).unwrap());
        let initial = s.list_bookmarks().unwrap();
        assert!(matches!(
            s.reorder_bookmark(-1, other, 1),
            Err(StorageError::Invalid(_))
        ));
        assert!(matches!(
            s.reorder_bookmark(b, -1, 1),
            Err(StorageError::Invalid(_))
        ));
        s.conn
            .execute_batch(
                "CREATE TEMP TRIGGER fail_source_compaction BEFORE UPDATE OF position ON bookmarks
             WHEN OLD.folder_id = 1 BEGIN SELECT RAISE(ABORT, 'test'); END;",
            )
            .unwrap();
        assert!(matches!(
            s.reorder_bookmark(b, other, 1),
            Err(StorageError::Sqlite(_))
        ));
        assert_eq!(s.list_bookmarks().unwrap(), initial);
        s.conn
            .execute_batch("DROP TRIGGER fail_source_compaction")
            .unwrap();

        s.reorder_bookmark(b, other, 1).unwrap();
        assert_bookmark_order(&s, bar, &[a, c]);
        assert_bookmark_order(&s, other, &[d, b, e]);
        let moved = s.find_bookmark_by_url("https://b.com").unwrap().unwrap();
        assert_eq!(
            (moved.folder_id, moved.folder.as_str()),
            (other, OTHER_BOOKMARKS_NAME)
        );
        let stored_folder: String = s
            .conn
            .query_row("SELECT folder FROM bookmarks WHERE id = ?1", [b], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stored_folder, OTHER_BOOKMARKS_NAME);
    }

    #[test]
    fn migrates_old_bookmarks_and_can_reopen_the_database() {
        let dir = tmpdir("bookmark-migration");
        fs::create_dir_all(&dir).unwrap();
        let conn = Connection::open(dir.join("history.sqlite3")).unwrap();
        conn.execute_batch(
            "CREATE TABLE bookmarks (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                url TEXT NOT NULL UNIQUE,
                title TEXT NOT NULL,
                folder TEXT NOT NULL DEFAULT 'Barre de favoris',
                created_at_ms INTEGER NOT NULL
             );
             INSERT INTO bookmarks(id, url, title, folder, created_at_ms) VALUES
                (4, 'https://a.com', 'A', 'Barre de favoris', 10),
                (5, 'https://b.com', 'B', 'Autres favoris', 20),
                (6, 'https://c.com', 'C', 'Dev', 30),
                (7, 'https://d.com', 'D', 'Barre de favoris', 5),
                (8, 'https://e.com', 'E', 'Barre de favoris', 5);",
        )
        .unwrap();
        drop(conn);

        let s = Storage::open_at(&dir).unwrap();
        let bookmarks = s.list_bookmarks().unwrap();
        let folders = s.list_bookmark_folders().unwrap();
        assert_eq!(folders.len(), 3);
        let dev = &folders[2];
        assert_eq!(dev.name, "Dev");
        assert_eq!(dev.parent_id, Some(BOOKMARKS_BAR_FOLDER_ID));
        let migrated: Vec<_> = bookmarks
            .iter()
            .map(|b| (b.id, b.folder_id, b.created_at_ms, b.position))
            .collect();
        assert_eq!(
            migrated,
            [
                (7, BOOKMARKS_BAR_FOLDER_ID, 5, 0),
                (8, BOOKMARKS_BAR_FOLDER_ID, 5, 1),
                (4, BOOKMARKS_BAR_FOLDER_ID, 10, 2),
                (5, OTHER_BOOKMARKS_FOLDER_ID, 20, 0),
                (6, dev.id, 30, 0),
            ]
        );
        s.reorder_bookmark(5, dev.id, 1).unwrap();
        assert_bookmark_order(&s, dev.id, &[6, 5]);
        let bookmarks = s.list_bookmarks().unwrap();
        drop(s);

        let s = Storage::open_at(&dir).unwrap();
        assert_eq!(s.list_bookmark_folders().unwrap(), folders);
        assert_eq!(s.list_bookmarks().unwrap(), bookmarks);
        drop(s);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn passwords_roundtrip() {
        let s = Storage::open_in_memory().unwrap();
        let m = s
            .save_password("https://Example.com/login?x=1", "alice", "s3cret-pw", 10)
            .unwrap();
        assert_eq!(m.origin, "https://example.com");
        assert_eq!(s.list_passwords().unwrap(), vec![m.clone()]);
        assert_eq!(
            s.find_passwords_for_origin("https://example.com/other")
                .unwrap(),
            vec![m.clone()]
        );
        assert!(s
            .find_passwords_for_origin("https://other.com")
            .unwrap()
            .is_empty());
        assert_eq!(
            s.reveal_password(m.id).unwrap().as_deref(),
            Some("s3cret-pw")
        );
        assert_eq!(s.reveal_password(9999).unwrap(), None);
        assert!(s.save_password("", "a", "b", 1).is_err());
        assert!(s.save_password("https://a.com", "", "b", 1).is_err());
        assert!(s.save_password("https://a.com", "a", "", 1).is_err());
        assert!(s.delete_password(m.id).unwrap());
        assert!(!s.delete_password(m.id).unwrap());
        assert!(s.list_passwords().unwrap().is_empty());
    }

    #[test]
    fn related_password_hosts_normalize_and_group_provider_domains() {
        assert_eq!(
            related_password_hosts("HTTPS://MAIL.Google.COM.:8443/inbox"),
            ["mail.google.com", "google.com", "gmail.com"]
        );
        assert_eq!(
            related_password_hosts("https://login.microsoftonline.com/"),
            [
                "login.microsoftonline.com",
                "microsoftonline.com",
                "live.com",
                "outlook.com"
            ]
        );
        assert_eq!(
            related_password_hosts("id.apple.com"),
            ["id.apple.com", "apple.com", "icloud.com"]
        );
        assert_eq!(
            related_password_hosts("evil-google.com"),
            ["evil-google.com"]
        );
        assert_eq!(related_password_hosts("http://[::1]:8000"), ["::1"]);
        assert_eq!(
            related_password_hosts("http://localhost:8000"),
            ["localhost"]
        );
        assert!(related_password_hosts("https://*.google.com").is_empty());
    }

    #[test]
    fn passwords_match_google_aliases_with_exact_origin_first() {
        let storage = Storage::open_in_memory().unwrap();
        let accounts = storage
            .save_password("https://accounts.google.com", "a", "pw", 20)
            .unwrap();
        let gmail = storage
            .save_password("https://gmail.com", "g", "pw", 30)
            .unwrap();
        let mail = storage
            .save_password("https://mail.google.com", "m", "pw", 10)
            .unwrap();
        storage
            .save_password(
                "https://accounts.google.com\\@evil-google.com",
                "a",
                "pw",
                40,
            )
            .unwrap();
        assert_eq!(
            storage
                .find_passwords_for_origin("https://mail.google.com/inbox")
                .unwrap(),
            [mail, gmail, accounts]
        );
        for unrelated in [
            "https://evil-google.com",
            "https://google.com.evil-google.com",
            "https://accounts.google.com@evil-google.com",
            "https://evil-google.com\\@accounts.google.com",
        ] {
            assert!(storage
                .find_passwords_for_origin(unrelated)
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn passwords_match_siblings_within_the_same_registrable_domain() {
        let storage = Storage::open_in_memory().unwrap();
        for domain in ["example.co.uk", "example.github.io"] {
            let stored = storage
                .save_password(&format!("https://accounts.{domain}"), "a", "pw", 20)
                .unwrap();
            let suffix = domain.split_once('.').unwrap().1;
            assert_eq!(
                storage
                    .find_passwords_for_origin(&format!("https://mail.{domain}:8443"))
                    .unwrap(),
                [stored]
            );
            assert!(storage
                .find_passwords_for_origin(&format!("https://other.{suffix}"))
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn passwords_are_encrypted_and_authenticated() {
        let s = Storage::open_in_memory().unwrap();
        let pw = "tres-secret-123";
        let m = s.save_password("https://a.com", "bob", pw, 1).unwrap();
        let read = |s: &Storage| -> (Vec<u8>, Vec<u8>) {
            s.conn
                .query_row("SELECT nonce, ciphertext FROM passwords", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap()
        };
        let (n1, c1) = read(&s);
        assert_eq!(n1.len(), 12);
        assert!(!c1.windows(pw.len()).any(|w| w == pw.as_bytes()));
        s.save_password("https://a.com", "bob", pw, 2).unwrap();
        let (n2, c2) = read(&s);
        assert_ne!(n1, n2);
        assert_ne!(c1, c2);
        // AAD altérée / ciphertext altéré / nonce invalide.
        assert!(s
            .vault
            .decrypt("https://a.com", "mallory", &n2, &c2)
            .is_err());
        assert!(s.vault.decrypt("https://b.com", "bob", &n2, &c2).is_err());
        let mut bad = c2.clone();
        bad[0] ^= 1;
        assert!(s.vault.decrypt("https://a.com", "bob", &n2, &bad).is_err());
        assert!(s
            .vault
            .decrypt("https://a.com", "bob", &n2[..5], &c2)
            .is_err());
        assert_eq!(
            s.vault.decrypt("https://a.com", "bob", &n2, &c2).unwrap(),
            pw
        );
        assert_eq!(format!("{:?}", s.vault), "VaultKey(***)");
        // Ligne altérée en base → erreur au reveal.
        s.conn
            .execute(
                "UPDATE passwords SET username = 'eve' WHERE id = ?1",
                params![m.id],
            )
            .unwrap();
        assert!(s.reveal_password(m.id).is_err());
    }

    #[test]
    fn vault_key_persists_with_private_permissions() {
        let d = tmpdir("vault");
        let s = Storage::open_at(&d).unwrap();
        let m = s.save_password("https://a.com", "u", "pw", 1).unwrap();
        let key = fs::read(d.join("vault.key")).unwrap();
        assert_eq!(key.len(), 32);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(d.join("vault.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(s);
        let s = Storage::open_at(&d).unwrap();
        assert_eq!(fs::read(d.join("vault.key")).unwrap(), key);
        assert_eq!(s.reveal_password(m.id).unwrap().as_deref(), Some("pw"));
        assert!(!d.join("vault.key.tmp").exists());
        let _ = fs::remove_dir_all(&d);
    }
}
