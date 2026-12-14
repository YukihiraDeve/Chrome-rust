//! Importation depuis d'autres navigateurs : historique, favoris, mots de passe (CSV), cookies.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub use imagine_core::BrowserSource;
use imagine_core::{
    DetectedBrowser, ImportReport, ImportedCookie, BOOKMARKS_BAR_FOLDER_ID,
    OTHER_BOOKMARKS_FOLDER_ID,
};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{params, Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior};
use serde_json::Value;

use crate::{
    bookmark_folder_name, get_or_create_bookmark_folder, Storage, StorageError, StorageResult,
};

mod bookmarks_html;
pub(crate) use bookmarks_html::import_bookmarks_html;

const SAFARI_PERMISSION_NOTE: &str =
    "Accès complet au disque requis dans Réglages Système → Confidentialité";
const FIREFOX_ACCESS_NOTE: &str =
    "Impossible de lire Firefox tant qu’il est ouvert. Fermez Firefox puis réessayez.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportSelection {
    pub bookmarks: bool,
    pub history: bool,
}

impl Default for ImportSelection {
    fn default() -> Self {
        Self {
            bookmarks: true,
            history: true,
        }
    }
}

// ---------- Détection ----------

fn chromium_candidate(
    source: BrowserSource,
    rel_mac: &str,
    rel_win: &str,
    base: &Path,
) -> Option<DetectedBrowser> {
    let rel = if cfg!(target_os = "windows") {
        rel_win
    } else {
        rel_mac
    };
    let profile = base.join(rel);
    if !profile.is_dir() {
        return None;
    }
    let history = profile.join("History");
    let bookmarks = profile.join("Bookmarks");
    Some(DetectedBrowser {
        source,
        profile_name: "Default".into(),
        has_history: history.is_file(),
        has_bookmarks: bookmarks.is_file(),
        history_path: history
            .is_file()
            .then(|| history.to_string_lossy().into_owned()),
        bookmarks_path: bookmarks
            .is_file()
            .then(|| bookmarks.to_string_lossy().into_owned()),
        note: None,
    })
}

fn firefox_candidate(profiles: &Path) -> Option<DetectedBrowser> {
    let (_, _, profile_name, path) = fs::read_dir(profiles)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let profile_name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path().join("places.sqlite");
            let metadata = path.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let priority = match profile_name.split_once('.') {
                Some((_, suffix)) if suffix.starts_with("default-release") => 2,
                Some((_, suffix)) if suffix.starts_with("default") => 1,
                _ => 0,
            };
            Some((priority, metadata.modified().ok(), profile_name, path))
        })
        .max()?;
    let path = path.to_string_lossy().into_owned();
    Some(DetectedBrowser {
        source: BrowserSource::Firefox,
        profile_name,
        has_history: true,
        has_bookmarks: true,
        history_path: Some(path.clone()),
        bookmarks_path: Some(path),
        note: None,
    })
}

/// Détecte les profils Chrome, Arc, Edge, Safari et Firefox présents sur la machine.
pub fn detect_installed_browsers() -> Vec<DetectedBrowser> {
    let mut out = Vec::new();
    if let Some(base) = dirs::data_local_dir() {
        out.extend(chromium_candidate(
            BrowserSource::Chrome,
            "Google/Chrome/Default",
            "Google/Chrome/User Data/Default",
            &base,
        ));
        let arc = chromium_candidate(
            BrowserSource::Arc,
            "Arc/User Data/Default",
            "Arc/User Data/Default",
            &base,
        );
        let arc = arc.or_else(|| {
            // Arc (Windows) installé via le Store : %LOCALAPPDATA%\Packages\TheBrowserCompany.Arc_*
            if !cfg!(target_os = "windows") {
                return None;
            }
            let pkgs = fs::read_dir(base.join("Packages")).ok()?;
            pkgs.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .starts_with("TheBrowserCompany.Arc_")
                })
                .find_map(|e| {
                    chromium_candidate(
                        BrowserSource::Arc,
                        "LocalCache/Local/Arc/User Data/Default",
                        "LocalCache/Local/Arc/User Data/Default",
                        &e.path(),
                    )
                })
        });
        out.extend(arc);
        out.extend(chromium_candidate(
            BrowserSource::Edge,
            "Microsoft Edge/Default",
            "Microsoft/Edge/User Data/Default",
            &base,
        ));
    }
    if cfg!(target_os = "macos") {
        if let Some(home) = dirs::home_dir() {
            let history = home.join("Library/Safari/History.db");
            let mut b = DetectedBrowser {
                source: BrowserSource::Safari,
                profile_name: "Default".into(),
                has_history: false,
                has_bookmarks: false,
                history_path: None,
                bookmarks_path: None,
                note: None,
            };
            match fs::File::open(&history) {
                Ok(_) => {
                    b.has_history = true;
                    b.history_path = Some(history.to_string_lossy().into_owned());
                    out.push(b);
                }
                Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                    b.history_path = Some(history.to_string_lossy().into_owned());
                    b.note = Some(SAFARI_PERMISSION_NOTE.into());
                    out.push(b);
                }
                Err(_) => {}
            }
        }
    }
    let firefox_profiles = if cfg!(target_os = "macos") {
        dirs::home_dir().map(|home| home.join("Library/Application Support/Firefox/Profiles"))
    } else if cfg!(target_os = "windows") {
        dirs::config_dir().map(|config| config.join("Mozilla/Firefox/Profiles"))
    } else {
        None
    };
    out.extend(firefox_profiles.as_deref().and_then(firefox_candidate));
    out
}

// ---------- Copie temporaire ----------

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Copie temporaire supprimée à la destruction.
struct TempCopy {
    dir: PathBuf,
    path: PathBuf,
}

impl TempCopy {
    fn staging(file_name: &str) -> StorageResult<Self> {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("imagine-import-{}-{nanos}-{n}", std::process::id()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&dir)?;
        Ok(Self {
            path: dir.join(file_name),
            dir,
        })
    }

    fn new(src: &Path) -> StorageResult<Self> {
        let tmp = Self::staging("database.sqlite3")?;
        fs::copy(src, &tmp.path).map_err(|e| {
            if e.kind() == ErrorKind::PermissionDenied {
                StorageError::Io(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    format!(
                        "accès refusé à {} ({SAFARI_PERMISSION_NOTE})",
                        src.display()
                    ),
                ))
            } else {
                StorageError::Io(e)
            }
        })?;
        Ok(tmp)
    }

    fn sqlite_snapshot(src: &Path) -> StorageResult<Self> {
        let source = open_ro(src)?;
        source.busy_timeout(std::time::Duration::ZERO)?;
        let tmp = Self::staging("places.sqlite")?;
        let mut destination = Connection::open(&tmp.path)?;
        // Le snapshot inclut les écritures validées encore dans le WAL de Firefox.
        if Backup::new(&source, &mut destination)?.step(-1)? != StepResult::Done {
            return Err(StorageError::Invalid("La base Firefox est occupée.".into()));
        }
        Ok(tmp)
    }

    fn firefox_files(src: &Path) -> StorageResult<Self> {
        let tmp = Self::staging("places.sqlite")?;
        fs::copy(src, &tmp.path)?;
        for suffix in ["-wal", "-shm"] {
            match fs::copy(
                sqlite_sidecar(src, suffix),
                sqlite_sidecar(&tmp.path, suffix),
            ) {
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(tmp)
    }

    fn firefox(src: &Path) -> StorageResult<Self> {
        Self::sqlite_snapshot(src).or_else(|_| Self::firefox_files(src))
    }
}

impl Drop for TempCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn sqlite_sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn open_ro(path: &Path) -> StorageResult<Connection> {
    Ok(Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?)
}

fn firefox_read_warning(error: StorageError) -> String {
    let access_error = match &error {
        StorageError::Io(e) => {
            matches!(e.kind(), ErrorKind::PermissionDenied | ErrorKind::WouldBlock)
                // ERROR_SHARING_VIOLATION et ERROR_LOCK_VIOLATION.
                || (cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)))
        }
        StorageError::Sqlite(e) => matches!(
            e.sqlite_error_code(),
            Some(
                ErrorCode::DatabaseBusy
                    | ErrorCode::DatabaseLocked
                    | ErrorCode::PermissionDenied
                    | ErrorCode::CannotOpen
                    | ErrorCode::ReadOnly
                    | ErrorCode::SystemIoFailure
                    | ErrorCode::FileLockingProtocolFailed
            )
        ),
        _ => false,
    };
    if access_error {
        FIREFOX_ACCESS_NOTE.into()
    } else {
        format!("Firefox : {error}")
    }
}

// ---------- Historique ----------

fn webkit_us_to_unix_ms(t: i64) -> u64 {
    ((t / 1000) - 11_644_473_600_000).max(0) as u64
}

fn core_data_s_to_unix_ms(t: f64) -> u64 {
    let ms = (t + 978_307_200.0) * 1000.0;
    if ms.is_finite() && ms > 0.0 {
        ms as u64
    } else {
        0
    }
}

/// Importe l'historique d'un fichier `History` Chrome/Arc/Edge (copié, jamais verrouillé).
pub fn import_chromium_history(
    storage: &Storage,
    path: &Path,
    limit: usize,
) -> StorageResult<usize> {
    let tmp = TempCopy::new(path)?;
    let conn = open_ro(&tmp.path)?;
    let mut stmt = conn.prepare(
        "SELECT url, title, visit_count, last_visit_time FROM urls ORDER BY last_visit_time DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    let mut n = 0;
    for row in rows {
        let (url, title, count, t) = row?;
        if storage.import_history_row(
            &url,
            &title,
            count.clamp(1, i64::from(u32::MAX)) as u32,
            webkit_us_to_unix_ms(t),
        )? {
            n += 1;
        }
    }
    Ok(n)
}

/// Importe `~/Library/Safari/History.db`.
pub fn import_safari_history(storage: &Storage, path: &Path, limit: usize) -> StorageResult<usize> {
    let tmp = TempCopy::new(path)?;
    let conn = open_ro(&tmp.path)?;
    let mut stmt = conn.prepare(
        "SELECT hi.url, COALESCE(hv.title, ''), hi.visit_count, hv.visit_time \
         FROM history_items hi LEFT JOIN history_visits hv ON hv.history_item = hi.id \
         ORDER BY hv.visit_time DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit as i64], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<i64>>(2)?.unwrap_or(1),
            r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
        ))
    })?;
    let mut n = 0;
    for row in rows {
        let (url, title, count, t) = row?;
        if storage.import_history_row(
            &url,
            &title,
            count.clamp(1, i64::from(u32::MAX)) as u32,
            core_data_s_to_unix_ms(t),
        )? {
            n += 1;
        }
    }
    Ok(n)
}

// ---------- Favoris ----------

fn walk_bookmarks(
    storage: &Storage,
    node: &Value,
    folder: &str,
    now_ms: u64,
    n: &mut usize,
) -> StorageResult<()> {
    match node.get("type").and_then(Value::as_str) {
        Some("url") => {
            let url = node.get("url").and_then(Value::as_str).unwrap_or("");
            if url.starts_with("http://") || url.starts_with("https://") {
                let name = node.get("name").and_then(Value::as_str).unwrap_or("");
                storage.add_bookmark(url, name, Some(folder), now_ms)?;
                *n += 1;
            }
        }
        Some("folder") => {
            let name = node.get("name").and_then(Value::as_str).unwrap_or(folder);
            if let Some(children) = node.get("children").and_then(Value::as_array) {
                for c in children {
                    walk_bookmarks(storage, c, name, now_ms, n)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Importe le fichier JSON `Bookmarks` de Chrome/Arc/Edge.
pub fn import_chromium_bookmarks(
    storage: &Storage,
    path: &Path,
    now_ms: u64,
) -> StorageResult<usize> {
    let json: Value = serde_json::from_slice(&fs::read(path)?)?;
    let mut n = 0;
    for (key, label) in [
        ("bookmark_bar", "Barre de favoris"),
        ("other", "Autres favoris"),
        ("synced", "Favoris mobiles"),
    ] {
        if let Some(root) = json.pointer(&format!("/roots/{key}")) {
            let top = root.get("children").and_then(Value::as_array);
            for c in top.into_iter().flatten() {
                walk_bookmarks(storage, c, label, now_ms, &mut n)?;
            }
        }
    }
    Ok(n)
}

fn insert_imported_bookmark(
    conn: &Connection,
    url: &str,
    title: &str,
    folder_id: i64,
    now_ms: u64,
) -> StorageResult<usize> {
    let folder = bookmark_folder_name(conn, folder_id)?;
    Ok(conn
        .prepare_cached(
            "INSERT INTO bookmarks(url, title, folder, created_at_ms, folder_id, position)
             VALUES (?1, COALESCE(NULLIF(?2, ''), ?1), ?3, ?4, ?5,
                     (SELECT COALESCE(MAX(position), -1) + 1 FROM bookmarks WHERE folder_id = ?5))
             ON CONFLICT(url) DO NOTHING",
        )?
        .execute(params![url, title.trim(), folder, now_ms as i64, folder_id])?)
}

fn is_web_bookmark(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, rest)| {
        !rest.is_empty()
            && (scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http"))
    })
}

fn import_firefox_history(storage: &Storage, conn: &Connection) -> StorageResult<usize> {
    let mut stmt = conn.prepare(
        "SELECT url, title, visit_count, last_visit_date FROM moz_places
         WHERE hidden = 0 AND url LIKE 'http%' ORDER BY last_visit_date DESC LIMIT 50000",
    )?;
    let tx = Transaction::new_unchecked(&storage.conn, TransactionBehavior::Immediate)?;
    let mut rows = stmt.query([])?;
    let mut imported = 0;
    while let Some(row) = rows.next()? {
        let url: String = row.get(0)?;
        let title: Option<String> = row.get(1)?;
        let count: i64 = row.get::<_, Option<i64>>(2)?.unwrap_or(0);
        let time: i64 = row.get::<_, Option<i64>>(3)?.unwrap_or(0);
        // Firefox ajoute aussi des pages visitées zéro fois (par ex. un favori créé manuellement).
        if count > 0
            && storage.import_history_row(
                &url,
                title.as_deref().unwrap_or_default(),
                count.min(i64::from(u32::MAX)) as u32,
                (time / 1000).max(0) as u64,
            )?
        {
            imported += 1;
        }
    }
    tx.commit()?;
    Ok(imported)
}

fn import_firefox_bookmarks(
    storage: &Storage,
    conn: &Connection,
    now_ms: u64,
) -> StorageResult<usize> {
    let mut stmt = conn.prepare(
        "SELECT b.title, p.url, parent.title FROM moz_bookmarks b
         JOIN moz_places p ON b.fk = p.id LEFT JOIN moz_bookmarks parent ON b.parent = parent.id
         WHERE b.type = 1 AND p.url LIKE 'http%'",
    )?;
    let tx = Transaction::new_unchecked(&storage.conn, TransactionBehavior::Immediate)?;
    let mut rows = stmt.query([])?;
    let mut imported = 0;
    while let Some(row) = rows.next()? {
        let title: Option<String> = row.get(0)?;
        let url: String = row.get(1)?;
        let url = url.trim();
        if !is_web_bookmark(url) {
            continue;
        }
        let parent: Option<String> = row.get(2)?;
        let parent = parent.as_deref().unwrap_or_default().trim();
        let folder_id = match parent.to_ascii_lowercase().as_str() {
            "toolbar" => BOOKMARKS_BAR_FOLDER_ID,
            "" | "root" | "menu" | "unfiled" | "mobile" | "tags" => OTHER_BOOKMARKS_FOLDER_ID,
            _ => get_or_create_bookmark_folder(&tx, parent, BOOKMARKS_BAR_FOLDER_ID, now_ms)?,
        };
        imported += insert_imported_bookmark(
            &tx,
            url,
            title.as_deref().unwrap_or_default(),
            folder_id,
            now_ms,
        )?;
    }
    tx.commit()?;
    Ok(imported)
}

fn import_firefox_database(
    storage: &Storage,
    path: &str,
    selection: ImportSelection,
    now_ms: u64,
    report: &mut ImportReport,
) {
    let copy = match TempCopy::firefox(Path::new(path)) {
        Ok(copy) => copy,
        Err(e) => {
            report.warnings.push(firefox_read_warning(e));
            return;
        }
    };
    let conn = match open_ro(&copy.path).and_then(|conn| {
        // SQLite peut différer la lecture du WAL jusqu'à la première requête.
        conn.pragma_query_value(None, "schema_version", |row| row.get::<_, i64>(0))?;
        Ok(conn)
    }) {
        Ok(conn) => conn,
        Err(e) => {
            report.warnings.push(firefox_read_warning(e));
            return;
        }
    };
    if selection.history {
        match import_firefox_history(storage, &conn) {
            Ok(n) => report.history_imported = n,
            Err(e) => report.warnings.push(format!("Historique : {e}")),
        }
    }
    if selection.bookmarks {
        match import_firefox_bookmarks(storage, &conn, now_ms) {
            Ok(n) => report.bookmarks_imported = n,
            Err(e) => report.warnings.push(format!("Favoris : {e}")),
        }
    }
}

fn empty_report(source_label: &str) -> ImportReport {
    ImportReport {
        source_label: source_label.into(),
        history_imported: 0,
        bookmarks_imported: 0,
        passwords_imported: 0,
        cookies_imported: 0,
        warnings: Vec::new(),
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Importe le profil détecté ; ne panique jamais, les échecs deviennent des avertissements.
pub fn import_browser_profile(
    storage: &Storage,
    browser: &DetectedBrowser,
    now_ms: u64,
) -> ImportReport {
    import_profile(storage, browser, ImportSelection::default(), now_ms)
}

pub(crate) fn import_profile(
    storage: &Storage,
    browser: &DetectedBrowser,
    selection: ImportSelection,
    now_ms: u64,
) -> ImportReport {
    let mut report = empty_report(browser.source.label());
    if let Some(note) = browser
        .note
        .as_ref()
        .filter(|_| selection.history || selection.bookmarks)
    {
        report.warnings.push(note.clone());
    }
    let history = browser
        .history_path
        .as_deref()
        .filter(|_| selection.history);
    let bookmarks = browser
        .bookmarks_path
        .as_deref()
        .filter(|_| selection.bookmarks);
    if browser.source == BrowserSource::Firefox {
        if let Some(path) = history.filter(|_| history == bookmarks) {
            import_firefox_database(storage, path, selection, now_ms, &mut report);
        } else {
            for (path, selection) in [
                (
                    history,
                    ImportSelection {
                        history: true,
                        bookmarks: false,
                    },
                ),
                (
                    bookmarks,
                    ImportSelection {
                        history: false,
                        bookmarks: true,
                    },
                ),
            ] {
                if let Some(path) = path {
                    import_firefox_database(storage, path, selection, now_ms, &mut report);
                }
            }
        }
        return report;
    }
    if let Some(p) = history {
        let res = match browser.source {
            BrowserSource::Safari => import_safari_history(storage, Path::new(p), 50_000),
            _ => import_chromium_history(storage, Path::new(p), 50_000),
        };
        match res {
            Ok(n) => report.history_imported = n,
            Err(StorageError::Io(e)) if e.kind() == ErrorKind::PermissionDenied => {
                report.warnings.push(format!(
                    "Historique illisible (permission refusée) : {SAFARI_PERMISSION_NOTE}"
                ));
            }
            Err(e) => report.warnings.push(format!("Historique : {e}")),
        }
    }
    if let Some(p) = bookmarks {
        match import_chromium_bookmarks(storage, Path::new(p), now_ms) {
            Ok(n) => report.bookmarks_imported = n,
            Err(e) => report.warnings.push(format!("Favoris : {e}")),
        }
    }
    report
}

// ---------- Mots de passe CSV ----------

/// Parseur CSV RFC 4180 (guillemets, `""`, CRLF, virgules et sauts de ligne dans les champs).
fn parse_csv(input: &str) -> Vec<Vec<String>> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows = Vec::new();
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => in_quotes = false,
                _ => field.push(c),
            }
        } else {
            match c {
                '"' if field.is_empty() => in_quotes = true,
                ',' => row.push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows.retain(|r| !(r.len() == 1 && r[0].trim().is_empty()));
    rows
}

fn find_col(header: &[String], aliases: &[&str]) -> Option<usize> {
    aliases
        .iter()
        .find_map(|a| header.iter().position(|h| h == a))
}

/// Importe un export CSV de mots de passe (Chrome, Safari, Arc, Edge, 1Password, Bitwarden…).
pub fn import_passwords_csv(
    storage: &Storage,
    csv_content: &str,
    now_ms: u64,
) -> StorageResult<usize> {
    let rows = parse_csv(csv_content);
    let mut it = rows.into_iter();
    let header: Vec<String> = it
        .next()
        .ok_or_else(|| StorageError::Invalid("CSV vide".into()))?
        .iter()
        .map(|h| h.trim().to_lowercase())
        .collect();
    let url_i = find_col(&header, &["url", "login_uri", "website", "origin", "site"]);
    let user_i = find_col(
        &header,
        &["username", "login_username", "user", "email", "login"],
    );
    let pass_i = find_col(&header, &["password", "login_password", "pass"]);
    let (Some(url_i), Some(user_i), Some(pass_i)) = (url_i, user_i, pass_i) else {
        return Err(StorageError::Invalid(
            "colonnes URL / identifiant / mot de passe introuvables dans l'en-tête CSV".into(),
        ));
    };
    let mut n = 0;
    for r in it {
        let get = |i: usize| r.get(i).map_or("", String::as_str);
        let url = get(url_i).lines().next().unwrap_or("").trim();
        let (user, pass) = (get(user_i).trim(), get(pass_i));
        if url.is_empty() || user.is_empty() || pass.is_empty() {
            continue;
        }
        if storage.save_password(url, user, pass, now_ms).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

// ---------- Cookies ----------

fn json_cookie(v: &Value) -> Option<ImportedCookie> {
    let s = |k: &str| v.get(k).and_then(Value::as_str);
    let expires = ["expirationDate", "expires", "expiry"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_f64))
        .unwrap_or(0.0);
    Some(ImportedCookie {
        domain: s("domain")?.to_string(),
        path: s("path").unwrap_or("/").to_string(),
        name: s("name")?.to_string(),
        value: s("value").unwrap_or("").to_string(),
        secure: v.get("secure").and_then(Value::as_bool).unwrap_or(false),
        expires_unix: expires as i64,
    })
}

fn netscape_cookie(line: &str) -> Option<ImportedCookie> {
    let line = line.trim_end_matches(['\r', '\n']);
    let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
    if line.trim().is_empty() || line.starts_with('#') {
        return None;
    }
    let f: Vec<&str> = line.splitn(7, '\t').collect();
    if f.len() < 7 {
        return None;
    }
    Some(ImportedCookie {
        domain: f[0].to_string(),
        path: f[2].to_string(),
        name: f[5].to_string(),
        value: f[6].to_string(),
        secure: f[3].eq_ignore_ascii_case("TRUE"),
        expires_unix: f[4].trim().parse().unwrap_or(0),
    })
}

/// Importe des cookies depuis un JSON (tableau) ou un `cookies.txt` Netscape.
pub fn import_cookies_content(storage: &Storage, content: &str) -> StorageResult<usize> {
    let content = content.trim_start_matches('\u{feff}');
    let cookies: Vec<ImportedCookie> = if content.trim_start().starts_with('[') {
        let arr: Vec<Value> = serde_json::from_str(content.trim())?;
        arr.iter().filter_map(json_cookie).collect()
    } else {
        content.lines().filter_map(netscape_cookie).collect()
    };
    let mut n = 0;
    for c in &cookies {
        if storage.save_imported_cookie(c).is_ok() {
            n += 1;
        }
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("imagine-imptest-{}-{name}", std::process::id()))
    }

    #[test]
    fn firefox_detection_prefers_release_then_default_then_recency() {
        let profiles = crate::tests::tmpdir("firefox-profiles");
        fs::create_dir(&profiles).unwrap();
        let add_profile = |name: &str, seconds| {
            let profile = profiles.join(name);
            fs::create_dir(&profile).unwrap();
            if let Some(seconds) = seconds {
                fs::File::create(profile.join("places.sqlite"))
                    .unwrap()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
                    .unwrap();
            }
        };
        let selected = || firefox_candidate(&profiles).unwrap().profile_name;
        add_profile("a.default-release", None);
        add_profile("b.work", Some(200));
        add_profile("c.personal", Some(300));
        assert_eq!(selected(), "c.personal");
        add_profile("d.default", Some(150));
        assert_eq!(selected(), "d.default");
        add_profile("e.default-release-1", Some(100));
        add_profile("f.default-release", Some(110));
        assert_eq!(selected(), "f.default-release");
        fs::remove_dir_all(profiles).unwrap();
    }

    #[test]
    fn firefox_imports_live_places_and_respects_selection() {
        let dir = crate::tests::tmpdir("firefox-places");
        let profile = dir.join("a.default-release");
        fs::create_dir_all(&profile).unwrap();
        let conn = Connection::open(profile.join("places.sqlite")).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE moz_places (id INTEGER PRIMARY KEY, url TEXT, title TEXT,
                 visit_count INTEGER, last_visit_date INTEGER, hidden INTEGER);
             CREATE TABLE moz_bookmarks (id INTEGER PRIMARY KEY, type INTEGER,
                 fk INTEGER, parent INTEGER, title TEXT);
             INSERT INTO moz_places VALUES
               (1, 'https://rust-lang.org/', 'Rust', 3, 1700000000123456, 0),
               (2, 'https://hidden.example/', NULL, 2, 1700000000123400, 1),
               (3, 'about:config', 'Firefox', 4, 1700000000123300, 0),
               (4, 'https://bookmarked.example/', NULL, 0, NULL, 0),
               (5, 'https://toolbar.example/', NULL, 0, NULL, 0),
               (6, 'https://menu.example/', NULL, 0, NULL, 0);
             INSERT INTO moz_bookmarks VALUES
               (1, 2, NULL, 0, 'Dev'),
               (2, 2, NULL, 0, 'toolbar'),
               (3, 2, NULL, 0, 'menu'),
               (4, 1, 4, 1, 'Favori'),
               (5, 1, 5, 2, 'Barre'),
               (6, 1, 6, 3, NULL),
               (7, 1, 3, 1, 'Interne');",
        )
        .unwrap();
        let browser = firefox_candidate(&dir).unwrap();
        assert_eq!(browser.source, BrowserSource::Firefox);
        assert_eq!(browser.source.monogram(), "F");
        assert_eq!(browser.history_path, browser.bookmarks_path);

        let storage = Storage::open_in_memory().unwrap();
        let report = storage
            .import_browser_profile_with_selection(
                &browser,
                ImportSelection {
                    history: false,
                    bookmarks: false,
                },
            )
            .unwrap();
        assert_eq!(report, empty_report("Firefox"));
        let report = storage
            .import_browser_profile_with_selection(
                &browser,
                ImportSelection {
                    history: false,
                    bookmarks: true,
                },
            )
            .unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!(report.bookmarks_imported, 3);
        assert_eq!(report.history_imported, 0);
        assert!(storage.recent_history(10).unwrap().is_empty());
        let bookmarks = storage.list_bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 3);
        let dev = bookmarks.iter().find(|b| b.title == "Favori").unwrap();
        assert_eq!(dev.folder, "Dev");
        let bar = bookmarks.iter().find(|b| b.title == "Barre").unwrap();
        assert_eq!(bar.folder_id, BOOKMARKS_BAR_FOLDER_ID);
        let menu = bookmarks
            .iter()
            .find(|b| b.url == "https://menu.example/")
            .unwrap();
        assert_eq!(menu.folder_id, OTHER_BOOKMARKS_FOLDER_ID);

        let history_only = Storage::open_in_memory().unwrap();
        let report = history_only
            .import_browser_profile_with_selection(
                &browser,
                ImportSelection {
                    history: true,
                    bookmarks: false,
                },
            )
            .unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!(report.history_imported, 1);
        assert_eq!(report.bookmarks_imported, 0);
        assert!(history_only.list_bookmarks().unwrap().is_empty());
        let history = history_only.recent_history(10).unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].title, "Rust");
        assert_eq!(history[0].visit_count, 3);
        assert_eq!(history[0].last_visited_ms, 1_700_000_000_123);

        let both = Storage::open_in_memory().unwrap();
        let report = both.import_browser_profile(&browser).unwrap();
        assert!(report.warnings.is_empty(), "{report:?}");
        assert_eq!((report.history_imported, report.bookmarks_imported), (1, 3));
        drop(conn);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn firefox_falls_back_to_copying_a_locked_database_and_its_wal() {
        let profile = crate::tests::tmpdir("firefox-exclusive");
        fs::create_dir(&profile).unwrap();
        let path = profile.join("places.sqlite");
        let source = Connection::open(&path).unwrap();
        source
            .execute_batch(
                "PRAGMA locking_mode = EXCLUSIVE;
             PRAGMA journal_mode = WAL;
             PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE moz_places (url TEXT);
             INSERT INTO moz_places VALUES ('https://example.org/');",
            )
            .unwrap();
        assert!(TempCopy::sqlite_snapshot(&path).is_err());

        let copy = TempCopy::firefox(&path).unwrap();
        assert_eq!(copy.path.file_name(), path.file_name());
        assert!(sqlite_sidecar(&copy.path, "-wal").is_file());
        let reader = open_ro(&copy.path).unwrap();
        let url: String = reader
            .query_row("SELECT url FROM moz_places", [], |row| row.get(0))
            .unwrap();
        assert_eq!(url, "https://example.org/");
        assert!(sqlite_sidecar(&copy.path, "-shm").is_file());
        let staging = copy.dir.clone();
        drop(reader);
        drop(copy);
        assert!(!staging.exists());
        drop(source);
        fs::remove_dir_all(profile).unwrap();
    }

    #[test]
    fn firefox_reports_lock_and_access_errors_in_french() {
        for code in [rusqlite::ffi::SQLITE_BUSY, rusqlite::ffi::SQLITE_LOCKED] {
            let error = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None);
            assert_eq!(firefox_read_warning(error.into()), FIREFOX_ACCESS_NOTE);
        }
        let denied = std::io::Error::from(ErrorKind::PermissionDenied);
        assert_eq!(firefox_read_warning(denied.into()), FIREFOX_ACCESS_NOTE);
    }

    #[test]
    fn chromium_history_converts_and_filters() {
        let p = tmp("chrome-history");
        let _ = fs::remove_file(&p);
        let c = Connection::open(&p).unwrap();
        c.execute_batch(
            "CREATE TABLE urls(id INTEGER PRIMARY KEY AUTOINCREMENT, url LONGVARCHAR, title LONGVARCHAR,
               visit_count INTEGER DEFAULT 0 NOT NULL, typed_count INTEGER DEFAULT 0 NOT NULL,
               last_visit_time INTEGER NOT NULL, hidden INTEGER DEFAULT 0 NOT NULL);
             INSERT INTO urls(url,title,visit_count,last_visit_time) VALUES
               ('https://example.com/a','Ex',3,13300000000000000),
               ('https://ep2.adtrafficquality.google/sodar/x.html','ad',1,13300000000000001),
               ('chrome://settings','s',1,13300000000000002);",
        )
        .unwrap();
        drop(c);
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(import_chromium_history(&s, &p, 100).unwrap(), 1);
        let h = s.recent_history(10).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].visit_count, 3);
        assert_eq!(
            h[0].last_visited_ms,
            13_300_000_000_000 - 11_644_473_600_000
        );
        let tc = TempCopy::new(&p).unwrap();
        let tmp_path = tc.path.clone();
        assert!(tmp_path.exists());
        drop(tc);
        assert!(!tmp_path.exists(), "temporaire non supprimé");
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn safari_history_converts() {
        let p = tmp("safari-history");
        let _ = fs::remove_file(&p);
        let c = Connection::open(&p).unwrap();
        c.execute_batch(
            "CREATE TABLE history_items(id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT NOT NULL UNIQUE,
               domain_expansion TEXT, visit_count INTEGER NOT NULL, daily_visit_counts BLOB,
               weekly_visit_counts BLOB, autocomplete_triggers BLOB, should_recompute_derived_visit_counts INTEGER NOT NULL,
               visit_count_score INTEGER NOT NULL);
             CREATE TABLE history_visits(id INTEGER PRIMARY KEY AUTOINCREMENT, history_item INTEGER NOT NULL,
               visit_time REAL NOT NULL, title TEXT, load_successful BOOLEAN NOT NULL DEFAULT 1);
             INSERT INTO history_items(url,visit_count,should_recompute_derived_visit_counts,visit_count_score)
               VALUES ('https://apple.com/',5,0,0),('about:blank',1,0,0);
             INSERT INTO history_visits(history_item,visit_time,title) VALUES (1,700000000.0,'Apple'),(2,700000001.0,'');",
        )
        .unwrap();
        drop(c);
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(import_safari_history(&s, &p, 100).unwrap(), 1);
        let h = s.recent_history(10).unwrap();
        assert_eq!(h[0].title, "Apple");
        assert_eq!(h[0].visit_count, 5);
        assert_eq!(h[0].last_visited_ms, 1_678_307_200_000);
        fs::remove_file(&p).unwrap();
    }

    #[test]
    fn safari_permission_denied_is_warning() {
        let s = Storage::open_in_memory().unwrap();
        let b = DetectedBrowser {
            source: BrowserSource::Safari,
            profile_name: "Default".into(),
            has_history: true,
            has_bookmarks: false,
            history_path: Some(tmp("absent-history").to_string_lossy().into_owned()),
            bookmarks_path: None,
            note: None,
        };
        let r = import_browser_profile(&s, &b, 1);
        assert_eq!(r.history_imported, 0);
        assert_eq!(r.warnings.len(), 1);
    }

    #[test]
    fn chromium_bookmarks_nested() {
        let p = tmp("bookmarks.json");
        fs::write(
            &p,
            r#"{"roots":{
              "bookmark_bar":{"type":"folder","name":"Bar","children":[
                {"type":"url","name":"Rust","url":"https://rust-lang.org/"},
                {"type":"folder","name":"Dev","children":[
                  {"type":"url","name":"GH","url":"https://github.com/"},
                  {"type":"folder","name":"Deep","children":[{"type":"url","name":"Docs","url":"https://docs.rs/"}]}]}]},
              "other":{"type":"folder","name":"Other","children":[
                {"type":"url","name":"JS","url":"javascript:void(0)"},
                {"type":"url","name":"HN","url":"https://news.ycombinator.com/"}]},
              "synced":{"type":"folder","name":"Mobile","children":[]}}}"#,
        )
        .unwrap();
        let s = Storage::open_in_memory().unwrap();
        assert_eq!(import_chromium_bookmarks(&s, &p, 42).unwrap(), 4);
        let all = s.list_bookmarks().unwrap();
        let folder = |u: &str| all.iter().find(|b| b.url == u).unwrap().folder.clone();
        assert_eq!(folder("https://rust-lang.org/"), "Barre de favoris");
        assert_eq!(folder("https://github.com/"), "Dev");
        assert_eq!(folder("https://docs.rs/"), "Deep");
        assert_eq!(folder("https://news.ycombinator.com/"), "Autres favoris");
        fs::remove_file(&p).unwrap();
    }

    fn reveal(s: &Storage, origin: &str) -> Vec<(String, String)> {
        s.find_passwords_for_origin(origin)
            .unwrap()
            .into_iter()
            .map(|m| (m.username, s.reveal_password(m.id).unwrap().unwrap()))
            .collect()
    }

    #[test]
    fn passwords_csv_formats() {
        let s = Storage::open_in_memory().unwrap();
        let chrome =
            "name,url,username,password,note\r\nGH,https://github.com/login,bob,hunter2,\r\n";
        assert_eq!(import_passwords_csv(&s, chrome, 1).unwrap(), 1);
        assert_eq!(
            reveal(&s, "https://github.com"),
            vec![("bob".into(), "hunter2".into())]
        );

        let safari = "\u{feff}Title,URL,Username,Password,Notes,OTPAuth\n\"Apple\",https://apple.com,al,pw1,,\n";
        assert_eq!(import_passwords_csv(&s, safari, 1).unwrap(), 1);
        assert_eq!(reveal(&s, "https://apple.com")[0].1, "pw1");

        let bw = "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n,,login,X,,,0,https://x.com/,eve,s3cret,\n";
        assert_eq!(import_passwords_csv(&s, bw, 1).unwrap(), 1);
        assert_eq!(
            reveal(&s, "https://x.com")[0],
            ("eve".into(), "s3cret".into())
        );

        let tricky = "url,username,password\nhttps://t.com,me,\"a,b\"\"c\"\"d\"\n";
        assert_eq!(import_passwords_csv(&s, tricky, 1).unwrap(), 1);
        assert_eq!(reveal(&s, "https://t.com")[0].1, "a,b\"c\"d");

        assert!(import_passwords_csv(&s, "foo,bar\n1,2\n", 1).is_err());
    }

    #[test]
    fn cookies_netscape_and_json() {
        let s = Storage::open_in_memory().unwrap();
        let txt = "# Netscape HTTP Cookie File\n\n\
            .example.com\tTRUE\t/\tTRUE\t1900000000\tsid\tSECRETVALUE\n\
            #HttpOnly_.example.com\tTRUE\t/\tFALSE\t0\tauth\tTOKEN123\n\
            other.org\tFALSE\t/x\tFALSE\t5\tn\tv\n";
        assert_eq!(import_cookies_content(&s, txt).unwrap(), 3);
        let json = r#"[{"domain":".json.io","path":"/","name":"j","value":"JV","secure":true,"expirationDate":1800000000.5}]"#;
        assert_eq!(import_cookies_content(&s, json).unwrap(), 1);
        assert_eq!(s.count_imported_cookies(), 4);

        let c = s.cookies_for_host("www.example.com").unwrap();
        assert_eq!(c.len(), 2);
        assert!(c
            .iter()
            .any(|c| c.name == "sid" && c.value == "SECRETVALUE" && c.secure));
        assert!(c.iter().any(|c| c.name == "auth" && c.value == "TOKEN123"));
        assert_eq!(s.cookies_for_host("example.com").unwrap().len(), 2);
        assert_eq!(s.cookies_for_host("notexample.com").unwrap().len(), 0);
        let j = s.cookies_for_host("json.io").unwrap();
        assert_eq!(
            (j[0].value.as_str(), j[0].expires_unix),
            ("JV", 1_800_000_000)
        );

        let blobs: Vec<Vec<u8>> = s
            .conn
            .prepare("SELECT ciphertext FROM imported_cookies")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for b in blobs {
            assert!(!String::from_utf8_lossy(&b).contains("SECRETVALUE"));
            assert!(!b.windows(5).any(|w| w == b"TOKEN"));
        }
    }
}
