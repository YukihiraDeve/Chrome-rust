//! Persistance d'Imagine : historique SQLite (FTS5), réglages, raccourcis et session.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use imagine_core::{
    default_shortcuts, extract_origin, AppSettings, Bookmark, EngineKind, ImportedCookie,
    PasswordMeta, Shortcut,
};
use rusqlite::{params, Connection};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub mod import;
pub mod vault;
pub use import::{
    detect_installed_browsers, import_browser_profile, import_chromium_bookmarks,
    import_chromium_history, import_cookies_content, import_passwords_csv, import_safari_history,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub tabs: Vec<SavedTab>,
    pub active_index: usize,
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
CREATE TABLE IF NOT EXISTS bookmarks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    folder TEXT NOT NULL DEFAULT 'Barre de favoris',
    created_at_ms INTEGER NOT NULL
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

fn row_to_entry(r: &rusqlite::Row<'_>) -> rusqlite::Result<HistoryEntry> {
    Ok(HistoryEntry {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        visit_count: r.get::<_, i64>(3)?.max(0) as u32,
        last_visited_ms: r.get::<_, i64>(4)?.max(0) as u64,
    })
}

const DEFAULT_FOLDER: &str = "Barre de favoris";
const BM_COLS: &str = "id, url, title, folder, created_at_ms";

fn row_to_bookmark(r: &rusqlite::Row<'_>) -> rusqlite::Result<Bookmark> {
    Ok(Bookmark {
        id: r.get(0)?,
        url: r.get(1)?,
        title: r.get(2)?,
        folder: r.get(3)?,
        created_at_ms: r.get::<_, i64>(4)?.max(0) as u64,
    })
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
    extract_origin(s).unwrap_or_else(|| s.trim().to_lowercase())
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

    fn init(conn: Connection, dir: Option<PathBuf>) -> StorageResult<Self> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA cache_size = -2000; PRAGMA temp_store = MEMORY;",
        )?;
        conn.execute_batch(SCHEMA)?;
        let vault = vault::load_or_create_key(dir.as_deref())?;
        let storage = Self { conn, dir, vault };
        storage.purge_unrecordable_history()?;
        Ok(storage)
    }

    /// Supprime de l'historique les URLs non mémorisables (le trigger met l'index FTS à jour).
    pub fn purge_unrecordable_history(&self) -> StorageResult<usize> {
        let mut stmt = self.conn.prepare("SELECT id, url FROM history")?;
        let bad: Vec<i64> = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|(_, u)| !is_recordable_url(u))
            .map(|(id, _)| id)
            .collect();
        drop(stmt);
        for id in &bad {
            self.conn
                .execute("DELETE FROM history WHERE id = ?1", params![id])?;
        }
        Ok(bad.len())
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
        let mut out = Vec::new();
        if !tokens.is_empty() {
            let sql = format!(
                "SELECT {COLS} FROM history_fts f JOIN history h ON h.id = f.rowid
                 WHERE history_fts MATCH ?1
                 ORDER BY bm25(history_fts), h.visit_count DESC, h.last_visited_ms DESC LIMIT ?2"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![tokens.join(" "), limit as i64], row_to_entry)?;
            for r in rows {
                out.push(r?);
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
        self.conn.execute("DELETE FROM history", [])?;
        Ok(())
    }

    pub fn delete_history_entry(&self, id: i64) -> StorageResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM history WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    // ---------- Favoris ----------

    pub fn add_bookmark(
        &self,
        url: &str,
        title: &str,
        folder: Option<&str>,
        now_ms: u64,
    ) -> StorageResult<Bookmark> {
        let url = url.trim();
        if url.is_empty() {
            return Err(StorageError::Invalid("URL vide".into()));
        }
        let title = match title.trim() {
            "" => url,
            t => t,
        };
        let folder = match folder.map(str::trim) {
            Some(f) if !f.is_empty() => f,
            _ => DEFAULT_FOLDER,
        };
        self.conn.execute(
            "INSERT INTO bookmarks(url, title, folder, created_at_ms) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET title = excluded.title, folder = excluded.folder",
            params![url, title, folder, now_ms as i64],
        )?;
        Ok(self.conn.query_row(
            &format!("SELECT {BM_COLS} FROM bookmarks WHERE url = ?1"),
            params![url],
            row_to_bookmark,
        )?)
    }

    pub fn remove_bookmark(&self, id: i64) -> StorageResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM bookmarks WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    pub fn remove_bookmark_by_url(&self, url: &str) -> StorageResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM bookmarks WHERE url = ?1", params![url.trim()])?;
        Ok(n > 0)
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
            "SELECT {BM_COLS} FROM bookmarks ORDER BY created_at_ms DESC, id DESC"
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
            "SELECT {BM_COLS} FROM bookmarks
             WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\' OR folder LIKE ?1 ESCAPE '\\'
             ORDER BY created_at_ms DESC, id DESC LIMIT ?2"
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
        let origin = normalize_origin(origin_or_url);
        let mut stmt = self.conn.prepare(
            "SELECT id, origin, username, updated_at_ms FROM passwords
             WHERE origin = ?1 ORDER BY updated_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![origin], row_to_pwmeta)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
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

    pub fn load_settings(&self) -> AppSettings {
        self.read_json("settings.json").unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &AppSettings) -> StorageResult<()> {
        self.write_json("settings.json", settings)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(name: &str) -> PathBuf {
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
    fn clear_history_empties_fts() {
        let s = Storage::open_in_memory().unwrap();
        s.record_visit("https://github.com", "GitHub", 1).unwrap();
        s.clear_history().unwrap();
        assert!(s.recent_history(5).unwrap().is_empty());
        assert!(s.search_history("github", 5).unwrap().is_empty());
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
            adblock_enabled: !AppSettings::default().adblock_enabled,
            ..Default::default()
        };
        s.save_settings(&st).unwrap();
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
    fn windows_session_roundtrip_takes_priority_over_legacy_session() {
        let dir = tmpdir("windows-session");
        let storage = Storage::open_at(&dir).unwrap();
        let first = SavedSession {
            tabs: vec![SavedTab {
                url: "https://example.com".into(),
                title: "Example".into(),
                engine: EngineKind::WebView,
                pinned: true,
                scroll_y: 12.5,
            }],
            active_index: 0,
        };
        let mut second = first.clone();
        second.tabs[0].url = "https://doc.rust-lang.org".into();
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
        };
        assert_eq!(storage.load_windows_session(), None);
        storage.save_session(&legacy).unwrap();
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
        assert_eq!(s.list_bookmarks().unwrap()[0].id, b.id);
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
