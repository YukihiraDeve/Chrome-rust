//! WebExtensions MV3 locales (contrat N2 v0.5.1) : analyse d'un dossier décompressé,
//! installation en dossier immuable du profil et contrôle d'intégrité avant usage.
//!
//! Principes :
//! - le dossier choisi n'est lu qu'une fois, par `inspect_webextension` ; les octets
//!   vérifiés sont capturés en mémoire et c'est uniquement cette capture qui est écrite
//!   après consentement (`stage_webextension`) ;
//! - le manifeste installé est une forme canonique reconstruite à partir du sous-ensemble
//!   validé (aucune clé non vérifiée n'est embarquée) ;
//! - l'identifiant est le SHA-256 du paquet canonique : toute altération est détectée par
//!   `verified_webextension_path` ;
//! - le registre ne contient aucun chemin : le dossier se déduit de l'identifiant.
//!
//! Imagine n'analyse pas la sûreté du code JS/CSS fourni par l'extension.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use imagine_core::webextensions::{
    is_valid_webextension_id, parse_match_pattern, validate_webextension_description,
    validate_webextension_name, validate_webextension_version, validate_webextensions,
    WebExtension, MAX_WEBEXTENSIONS, MAX_WEBEXT_MANIFEST_BYTES, MAX_WEBEXT_ORIGINS,
    MAX_WEBEXT_RESOURCES, MAX_WEBEXT_RESOURCE_BYTES, MAX_WEBEXT_TOTAL_BYTES,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{read_bounded, write_atomic, ReadError, Storage};

const WEBEXT_DIR: &str = "webextensions";
const WEBEXT_STATE_FILE: &str = "installed.json";
const PACKAGES_DIR: &str = "packages";
const MANIFEST_NAME: &str = "manifest.json";
/// Borne du registre (10 extensions, quelques Kio chacune).
const MAX_STATE_FILE_BYTES: u64 = 512 * 1024;
const MAX_CONTENT_SCRIPTS: usize = 8;
const MAX_PATTERNS_PER_SCRIPT: usize = 16;
const MAX_FILES_PER_KIND: usize = 16;
const MAX_PATH_LEN: usize = 128;
const MAX_COMPONENT_LEN: usize = 64;
const MAX_DEPTH: usize = 6;
const MAX_TREE_ENTRIES: usize = 128;

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

/// Clés de premier niveau reconnues mais non prises en charge, avec la raison affichée.
const UNSUPPORTED_KEYS: &[(&str, &str)] = &[
    (
        "background",
        "script de fond ou service worker (background)",
    ),
    ("action", "action de barre d'outils ou popup (action)"),
    (
        "browser_action",
        "action de barre d'outils ou popup (browser_action)",
    ),
    ("page_action", "action de page ou popup (page_action)"),
    ("options_page", "page d'options"),
    ("options_ui", "page d'options"),
    ("side_panel", "panneau latéral"),
    ("devtools_page", "outils de développement"),
    (
        "chrome_url_overrides",
        "remplacement de pages du navigateur",
    ),
    ("commands", "raccourcis clavier"),
    ("omnibox", "mot-clé de la barre d'adresse"),
    ("declarative_net_request", "règles réseau"),
    (
        "web_accessible_resources",
        "ressources accessibles aux pages",
    ),
    (
        "externally_connectable",
        "connexion depuis des sites externes",
    ),
    ("sandbox", "pages en bac à sable"),
    (
        "content_security_policy",
        "politique de sécurité personnalisée",
    ),
    ("update_url", "mise à jour distante"),
    ("key", "clé d'identité de paquet"),
    ("default_locale", "localisation (_locales)"),
    ("incognito", "mode de navigation privée"),
    ("oauth2", "authentification OAuth"),
    ("storage", "stockage géré"),
    (
        "chrome_settings_overrides",
        "remplacement de réglages du navigateur",
    ),
    ("user_scripts", "scripts utilisateur"),
];

/// Clés de permissions : doivent être absentes ou vides.
const PERMISSION_KEYS: &[&str] = &[
    "permissions",
    "host_permissions",
    "optional_permissions",
    "optional_host_permissions",
];

// ---------- Modèle analysé ----------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Script {
    matches: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    exclude_matches: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    js: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    css: Vec<String>,
    run_at: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    name: String,
    version: String,
    description: String,
    scripts: Vec<Script>,
}

#[derive(Serialize)]
struct Canonical<'a> {
    manifest_version: u8,
    name: &'a str,
    version: &'a str,
    #[serde(skip_serializing_if = "is_blank")]
    description: &'a str,
    content_scripts: &'a [Script],
}

fn is_blank(s: &&str) -> bool {
    s.is_empty()
}

impl Parsed {
    fn origins(&self) -> Vec<String> {
        let set: BTreeSet<String> = self
            .scripts
            .iter()
            .flat_map(|s| s.matches.iter())
            .filter_map(|m| parse_match_pattern(m).ok())
            .collect();
        set.into_iter().collect()
    }

    fn resources(&self) -> BTreeSet<String> {
        self.scripts
            .iter()
            .flat_map(|s| s.js.iter().chain(s.css.iter()))
            .cloned()
            .collect()
    }

    fn canonical(&self) -> Result<Vec<u8>, String> {
        serde_json::to_vec(&Canonical {
            manifest_version: 3,
            name: &self.name,
            version: &self.version,
            description: &self.description,
            content_scripts: &self.scripts,
        })
        .map_err(|e| e.to_string())
    }

    fn info(&self, id: String) -> WebExtension {
        WebExtension {
            id,
            name: self.name.clone(),
            version: self.version.clone(),
            description: self.description.clone(),
            origins: self.origins(),
            enabled: false,
        }
    }
}

// ---------- Analyse du manifeste ----------

fn short(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect()
}

fn text_field<'a>(value: &'a Value, what: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("« {what} » doit être une chaîne de caractères"))
}

fn plain_text(value: &Value, what: &str, max: usize) -> Result<(), String> {
    let s = text_field(value, what)?;
    if s.chars().count() > max || s.chars().any(char::is_control) {
        return Err(format!(
            "« {what} » invalide (texte simple de {max} caractères au plus)"
        ));
    }
    Ok(())
}

fn string_list<'a>(value: &'a Value, what: &str, max: usize) -> Result<Vec<&'a str>, String> {
    let arr = value
        .as_array()
        .ok_or_else(|| format!("« {what} » doit être une liste de chaînes"))?;
    if arr.len() > max {
        return Err(format!(
            "« {what} » contient trop d'éléments (maximum {max})"
        ));
    }
    arr.iter().map(|v| text_field(v, what)).collect()
}

fn check_permission_list(key: &str, value: &Value) -> Result<(), String> {
    let arr = value
        .as_array()
        .ok_or_else(|| format!("« {key} » doit être une liste"))?;
    if arr.is_empty() {
        return Ok(());
    }
    let items: Vec<String> = arr
        .iter()
        .take(5)
        .map(|v| format!("« {} »", short(v.as_str().unwrap_or("?"))))
        .collect();
    let all: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
    let why = if all.contains(&"nativeMessaging") {
        "la messagerie native (nativeMessaging) n'est pas prise en charge"
    } else if all
        .iter()
        .any(|p| matches!(*p, "<all_urls>" | "*://*/*" | "http://*/*" | "https://*/*"))
    {
        "l'accès global à tous les sites n'est pas pris en charge"
    } else {
        "les permissions et API du navigateur ne sont pas prises en charge ; seule la liste \
         « matches » des content_scripts définit les sites ciblés"
    };
    Err(format!("« {key} » refusé ({}) : {why}", items.join(", ")))
}

/// Valide un chemin de ressource relatif au dossier de l'extension.
fn validate_resource_path(path: &str, ext: Option<&str>) -> Result<(), String> {
    let bad = |why: &str| format!("ressource « {} » refusée : {why}", short(path));
    let lower = path.to_ascii_lowercase();
    if path.contains("://")
        || path.starts_with("//")
        || ["data:", "javascript:", "blob:", "file:", "about:"]
            .iter()
            .any(|p| lower.starts_with(p))
    {
        return Err(bad("code distant ou en ligne non pris en charge, seules des ressources locales du dossier sont acceptées"));
    }
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        return Err(bad(&format!(
            "chemin vide ou de plus de {MAX_PATH_LEN} caractères"
        )));
    }
    if path.starts_with('/') {
        return Err(bad("chemin absolu"));
    }
    if path.contains('\\') || path.contains(':') {
        return Err(bad(
            "« \\ » et « : » sont interdits, utilisez des chemins relatifs avec « / »",
        ));
    }
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/'))
    {
        return Err(bad(
            "seuls les caractères a-z, A-Z, 0-9, « . », « _ », « - » et « / » sont acceptés",
        ));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() > MAX_DEPTH {
        return Err(bad("arborescence trop profonde"));
    }
    for part in &parts {
        if part.is_empty() || *part == "." || *part == ".." {
            return Err(bad(
                "« . », « .. » et composants vides sont interdits (pas de traversée)",
            ));
        }
        if part.starts_with('.') || part.ends_with('.') || part.len() > MAX_COMPONENT_LEN {
            return Err(bad(
                "nom de fichier masqué, finissant par un point ou trop long",
            ));
        }
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Err(bad("nom réservé par Windows"));
        }
    }
    if parts[0].eq_ignore_ascii_case(MANIFEST_NAME) {
        return Err(bad("nom réservé au manifeste"));
    }
    if let Some(ext) = ext {
        if !path.ends_with(ext) || path.len() == ext.len() {
            return Err(bad(&format!("l'extension « {ext} » est attendue")));
        }
    }
    Ok(())
}

fn parse_patterns(value: &Value, what: &str) -> Result<Vec<String>, String> {
    let list = string_list(value, what, MAX_PATTERNS_PER_SCRIPT)?;
    list.into_iter()
        .map(|p| parse_match_pattern(p).map(|_| p.to_string()))
        .collect()
}

fn parse_files(value: &Value, what: &str, ext: &str) -> Result<Vec<String>, String> {
    let list = string_list(value, what, MAX_FILES_PER_KIND)?;
    for path in &list {
        validate_resource_path(path, Some(ext))?;
    }
    Ok(list.into_iter().map(str::to_string).collect())
}

fn parse_script(value: &Value, index: usize) -> Result<Script, String> {
    let n = index + 1;
    let obj = value
        .as_object()
        .ok_or_else(|| format!("content_scripts[{n}] doit être un objet"))?;
    let (mut matches, mut exclude, mut js, mut css) = (None, Vec::new(), Vec::new(), Vec::new());
    let mut run_at = "document_idle";
    for (key, v) in obj {
        match key.as_str() {
            "matches" => matches = Some(parse_patterns(v, "matches")?),
            "exclude_matches" => exclude = parse_patterns(v, "exclude_matches")?,
            "js" => js = parse_files(v, "js", ".js")?,
            "css" => css = parse_files(v, "css", ".css")?,
            "run_at" => {
                run_at = match v.as_str() {
                    Some("document_start") => "document_start",
                    Some("document_end") => "document_end",
                    Some("document_idle") => "document_idle",
                    _ => {
                        return Err(format!(
                            "content_scripts[{n}] : run_at doit valoir document_start, \
                             document_end ou document_idle"
                        ))
                    }
                }
            }
            "world" => match v.as_str() {
                Some("ISOLATED") => {}
                Some("MAIN") => {
                    return Err(format!(
                        "content_scripts[{n}] : le monde MAIN n'est pas pris en charge, seul \
                         le monde isolé (ISOLATED) l'est"
                    ))
                }
                _ => return Err(format!("content_scripts[{n}] : « world » invalide")),
            },
            "all_frames" | "match_about_blank" | "match_origin_as_fallback" => match v.as_bool() {
                Some(false) => {}
                Some(true) => {
                    return Err(format!(
                        "content_scripts[{n}] : « {key} » à true (frames multiples ou \
                         about:blank) n'est pas pris en charge ; seul le cadre principal est ciblé"
                    ))
                }
                None => {
                    return Err(format!(
                        "content_scripts[{n}] : « {key} » doit être un booléen"
                    ))
                }
            },
            other => {
                return Err(format!(
                    "content_scripts[{n}] : clé « {} » non prise en charge",
                    short(other)
                ))
            }
        }
    }
    let matches = matches
        .filter(|m| !m.is_empty())
        .ok_or_else(|| format!("content_scripts[{n}] : « matches » est requis et non vide"))?;
    if js.is_empty() && css.is_empty() {
        return Err(format!(
            "content_scripts[{n}] : au moins un fichier « js » ou « css » est requis"
        ));
    }
    Ok(Script {
        matches,
        exclude_matches: exclude,
        js,
        css,
        run_at,
    })
}

fn parse_manifest(value: &Value) -> Result<Parsed, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "le manifeste doit être un objet JSON".to_string())?;
    let (mut name, mut version, mut description, mut scripts) = (None, None, String::new(), None);
    let mut mv = false;
    for (key, v) in obj {
        match key.as_str() {
            "manifest_version" => {
                if v.as_u64() != Some(3) {
                    return Err(
                        "seul Manifest V3 est pris en charge (manifest_version doit valoir 3)"
                            .to_string(),
                    );
                }
                mv = true;
            }
            "name" => name = Some(text_field(v, "name")?.to_string()),
            "version" => version = Some(text_field(v, "version")?.to_string()),
            "description" => description = text_field(v, "description")?.to_string(),
            "content_scripts" => {
                let arr = v
                    .as_array()
                    .ok_or_else(|| "« content_scripts » doit être une liste".to_string())?;
                if arr.is_empty() || arr.len() > MAX_CONTENT_SCRIPTS {
                    return Err(format!(
                        "« content_scripts » doit contenir de 1 à {MAX_CONTENT_SCRIPTS} entrées"
                    ));
                }
                scripts = Some(
                    arr.iter()
                        .enumerate()
                        .map(|(i, s)| parse_script(s, i))
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            // Métadonnées usuelles sans effet : validées, jamais embarquées.
            "author" => plain_text(v, "author", 100)?,
            "short_name" => plain_text(v, "short_name", 45)?,
            "version_name" => plain_text(v, "version_name", 50)?,
            "minimum_chrome_version" => plain_text(v, "minimum_chrome_version", 20)?,
            "homepage_url" => {
                plain_text(v, "homepage_url", 512)?;
                if !v.as_str().unwrap_or("").starts_with("https://") {
                    return Err("« homepage_url » doit commencer par https://".to_string());
                }
            }
            "icons" => {
                let icons = v.as_object().filter(|o| o.len() <= 8).ok_or_else(|| {
                    "« icons » doit être un objet de 8 icônes au plus".to_string()
                })?;
                for path in icons.values() {
                    validate_resource_path(text_field(path, "icons")?, None)?;
                }
            }
            "browser_specific_settings" | "applications" => {
                let ok = v.as_object().is_some_and(|o| {
                    o.len() <= 3
                        && o.iter().all(|(k, s)| {
                            matches!(k.as_str(), "gecko" | "gecko_android" | "safari")
                                && s.is_object()
                        })
                });
                if !ok {
                    return Err(format!(
                        "« {key} » : seules les sections gecko/safari sont tolérées"
                    ));
                }
            }
            k if PERMISSION_KEYS.contains(&k) => check_permission_list(k, v)?,
            k => {
                return Err(match UNSUPPORTED_KEYS.iter().find(|(name, _)| *name == k) {
                    Some((_, why)) => format!("« {k} » refusé : {why} n'est pas pris en charge"),
                    None => format!(
                        "clé « {} » inconnue ou non prise en charge (Imagine n'accepte que les \
                         content_scripts isolés)",
                        short(k)
                    ),
                })
            }
        }
    }
    if !mv {
        return Err("« manifest_version » est requis (Manifest V3 uniquement)".to_string());
    }
    let name = name.ok_or("« name » est requis")?;
    let version = version.ok_or("« version » est requis")?;
    validate_webextension_name(&name)?;
    validate_webextension_version(&version)?;
    validate_webextension_description(&description)?;
    let scripts = scripts.ok_or("« content_scripts » est requis")?;
    let parsed = Parsed {
        name,
        version,
        description,
        scripts,
    };
    check_resources(&parsed)?;
    if parsed.origins().len() > MAX_WEBEXT_ORIGINS {
        return Err(format!(
            "trop d'origines ciblées (maximum {MAX_WEBEXT_ORIGINS})"
        ));
    }
    Ok(parsed)
}

/// Bornes et collisions de noms (casse insensible, fichier/dossier).
fn check_resources(parsed: &Parsed) -> Result<(), String> {
    let resources = parsed.resources();
    if resources.len() > MAX_WEBEXT_RESOURCES {
        return Err(format!(
            "trop de ressources (maximum {MAX_WEBEXT_RESOURCES})"
        ));
    }
    let mut lowered = HashSet::new();
    for path in &resources {
        if !lowered.insert(path.to_ascii_lowercase()) {
            return Err(format!(
                "collision de noms : « {} » n'est distinct d'un autre fichier que par la casse",
                short(path)
            ));
        }
    }
    for path in &resources {
        let prefix = format!("{}/", path.to_ascii_lowercase());
        if lowered.iter().any(|other| other.starts_with(&prefix)) {
            return Err(format!(
                "collision de noms : « {} » est à la fois un fichier et un dossier",
                short(path)
            ));
        }
    }
    Ok(())
}

/// Relit un manifeste canonique : il doit être valide et identique octet pour octet à sa
/// reconstruction (aucune clé supplémentaire, aucun ordre différent).
fn parse_canonical(bytes: &[u8]) -> Result<Parsed, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|e| format!("manifeste installé invalide : {e}"))?;
    let parsed = parse_manifest(&value)?;
    if parsed.canonical()? != bytes {
        return Err("manifeste installé non canonique".to_string());
    }
    Ok(parsed)
}

// ---------- Empreinte ----------

fn package_id(manifest: &[u8], resources: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"imagine-webextension-v1\0");
    hasher.update((manifest.len() as u64).to_le_bytes());
    hasher.update(manifest);
    for (path, bytes) in resources {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// ---------- Lecture sûre ----------

fn is_link_like(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(not(unix))]
    {
        a.len() == b.len()
    }
}

/// Lit un fichier ordinaire (ni lien, ni fichier spécial), taille vérifiée avant lecture.
fn read_regular(path: &Path, max: u64, label: &str) -> Result<Vec<u8>, String> {
    let err = |why: &str| format!("« {label} » : {why}");
    let before = fs::symlink_metadata(path).map_err(|_| err("introuvable ou illisible"))?;
    if is_link_like(&before) {
        return Err(err("les liens symboliques ne sont pas acceptés"));
    }
    if !before.is_file() {
        return Err(err("ce n'est pas un fichier ordinaire"));
    }
    if before.len() > max {
        return Err(err(&format!(
            "fichier trop volumineux (plus de {} Kio)",
            max / 1024
        )));
    }
    let file = fs::File::open(path).map_err(|_| err("illisible"))?;
    let after = file.metadata().map_err(|_| err("illisible"))?;
    if !after.is_file() || !same_file(&before, &after) {
        return Err(err("le fichier a changé pendant la lecture"));
    }
    let mut bytes = Vec::with_capacity(after.len().min(max) as usize);
    file.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| err("illisible"))?;
    if bytes.len() as u64 > max {
        return Err(err(&format!(
            "fichier trop volumineux (plus de {} Kio)",
            max / 1024
        )));
    }
    Ok(bytes)
}

/// Lit `rel` sous `root` en vérifiant chaque composant (pas de lien ni de fichier spécial).
fn read_in_package(root: &Path, rel: &str, max: u64) -> Result<Vec<u8>, String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut cur = root.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        cur.push(part);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|_| format!("« {} » : dossier introuvable", short(rel)))?;
        if is_link_like(&meta) || !meta.is_dir() {
            return Err(format!(
                "« {} » : dossier invalide ou lien symbolique",
                short(rel)
            ));
        }
    }
    cur.push(parts[parts.len() - 1]);
    read_regular(&cur, max, rel)
}

fn io_err(what: &str, e: std::io::Error) -> String {
    format!("{what} : {e}")
}

// ---------- Analyse d'un dossier ----------

/// Extension analysée, en attente de consentement. Mémoire seulement : les fichiers
/// capturés restent privés et sont la seule source écrite par `stage_webextension`.
#[derive(Clone)]
pub struct PendingWebExtension {
    pub info: WebExtension,
    manifest: Vec<u8>,
    resources: BTreeMap<String, Vec<u8>>,
}

impl std::fmt::Debug for PendingWebExtension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingWebExtension")
            .field("info", &self.info)
            .field("resources", &self.resources.len())
            .finish_non_exhaustive()
    }
}

impl PendingWebExtension {
    /// Revérifie la cohérence de la capture avec `info` (qui est modifiable par l'appelant).
    fn check(&self) -> Result<Parsed, String> {
        if self.manifest.len() as u64 > MAX_WEBEXT_MANIFEST_BYTES {
            return Err("manifeste trop volumineux".to_string());
        }
        let parsed = parse_canonical(&self.manifest)?;
        let expected = parsed.resources();
        let captured: BTreeSet<String> = self.resources.keys().cloned().collect();
        if expected != captured {
            return Err("les ressources capturées ne correspondent pas au manifeste".to_string());
        }
        let mut total = 0u64;
        for bytes in self.resources.values() {
            if bytes.len() as u64 > MAX_WEBEXT_RESOURCE_BYTES {
                return Err("ressource trop volumineuse".to_string());
            }
            total += bytes.len() as u64;
        }
        if total > MAX_WEBEXT_TOTAL_BYTES {
            return Err("ressources trop volumineuses au total".to_string());
        }
        let id = package_id(&self.manifest, &self.resources);
        let mut expected_info = parsed.info(id);
        expected_info.enabled = self.info.enabled;
        if self.info != expected_info {
            return Err(
                "les informations présentées ne correspondent pas aux fichiers analysés"
                    .to_string(),
            );
        }
        Ok(parsed)
    }
}

/// Analyse `manifest.json` d'un dossier décompressé et capture les fichiers vérifiés.
/// Ne modifie rien sur le disque ; les refus sont expliqués en français.
pub fn inspect_webextension(manifest_path: &Path) -> Result<PendingWebExtension, String> {
    if manifest_path.file_name().and_then(|n| n.to_str()) != Some(MANIFEST_NAME) {
        return Err(
            "choisissez le fichier manifest.json du dossier décompressé de l'extension".to_string(),
        );
    }
    let root = match manifest_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let raw = read_regular(manifest_path, MAX_WEBEXT_MANIFEST_BYTES, MANIFEST_NAME)?;
    let text = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
    let value: Value = serde_json::from_slice(text)
        .map_err(|e| format!("manifest.json n'est pas un JSON valide : {e}"))?;
    let parsed = parse_manifest(&value)?;
    let mut resources = BTreeMap::new();
    let mut total = 0u64;
    for path in parsed.resources() {
        let bytes = read_in_package(root, &path, MAX_WEBEXT_RESOURCE_BYTES)?;
        total += bytes.len() as u64;
        if total > MAX_WEBEXT_TOTAL_BYTES {
            return Err(format!(
                "ressources trop volumineuses (plus de {} Mio au total)",
                MAX_WEBEXT_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        resources.insert(path, bytes);
    }
    let manifest = parsed.canonical()?;
    let info = parsed.info(package_id(&manifest, &resources));
    info.validate()?;
    Ok(PendingWebExtension {
        info,
        manifest,
        resources,
    })
}

// ---------- Paquets installés ----------

/// Liste des fichiers ordinaires d'un dossier de paquet (chemins relatifs avec « / »).
fn list_package_files(dir: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    let mut stack = vec![(dir.to_path_buf(), String::new(), 0usize)];
    let mut seen = 0usize;
    while let Some((path, prefix, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err("arborescence du paquet trop profonde".to_string());
        }
        for entry in fs::read_dir(&path).map_err(|e| io_err("lecture du paquet", e))? {
            let entry = entry.map_err(|e| io_err("lecture du paquet", e))?;
            seen += 1;
            if seen > MAX_TREE_ENTRIES {
                return Err("trop de fichiers dans le paquet".to_string());
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "nom de fichier invalide dans le paquet".to_string())?;
            let meta =
                fs::symlink_metadata(entry.path()).map_err(|e| io_err("lecture du paquet", e))?;
            if is_link_like(&meta) {
                return Err("lien symbolique dans le paquet".to_string());
            }
            let rel = format!("{prefix}{name}");
            if meta.is_dir() {
                stack.push((entry.path(), format!("{rel}/"), depth + 1));
            } else if meta.is_file() {
                files.insert(rel);
            } else {
                return Err("fichier spécial dans le paquet".to_string());
            }
        }
    }
    Ok(files)
}

/// Contrôle complet d'un dossier de paquet : fichiers exacts, empreinte et métadonnées.
pub fn verify_package_dir(dir: &Path, item: &WebExtension) -> Result<(), String> {
    item.validate()?;
    let meta =
        fs::symlink_metadata(dir).map_err(|_| "dossier de l'extension introuvable".to_string())?;
    if is_link_like(&meta) || !meta.is_dir() {
        return Err("dossier de l'extension invalide".to_string());
    }
    let manifest = read_regular(
        &dir.join(MANIFEST_NAME),
        MAX_WEBEXT_MANIFEST_BYTES,
        MANIFEST_NAME,
    )?;
    let parsed = parse_canonical(&manifest)?;
    let mut expected: BTreeSet<String> = parsed.resources();
    expected.insert(MANIFEST_NAME.to_string());
    if list_package_files(dir)? != expected {
        return Err("le contenu du dossier de l'extension a été modifié".to_string());
    }
    let mut resources = BTreeMap::new();
    let mut total = 0u64;
    for path in parsed.resources() {
        let bytes = read_in_package(dir, &path, MAX_WEBEXT_RESOURCE_BYTES)?;
        total += bytes.len() as u64;
        if total > MAX_WEBEXT_TOTAL_BYTES {
            return Err("ressources trop volumineuses au total".to_string());
        }
        resources.insert(path, bytes);
    }
    if package_id(&manifest, &resources) != item.id {
        return Err("l'empreinte de l'extension ne correspond plus (fichiers altérés)".to_string());
    }
    let mut expected_info = parsed.info(item.id.clone());
    expected_info.enabled = item.enabled;
    if *item != expected_info {
        return Err("les métadonnées enregistrées ne correspondent pas au paquet".to_string());
    }
    Ok(())
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| io_err("création d'un fichier de l'extension", e))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|e| io_err("écriture d'un fichier de l'extension", e))?;
    drop(file);
    let mut perms = fs::metadata(path)
        .map_err(|e| io_err("lecture des droits", e))?
        .permissions();
    perms.set_readonly(true);
    // Protection légère contre les modifications accidentelles ; l'intégrité reste vérifiée.
    let _ = fs::set_permissions(path, perms);
    Ok(())
}

impl Storage {
    fn webext_root(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(WEBEXT_DIR))
    }

    fn webext_state_path(&self) -> Option<PathBuf> {
        self.webext_root().map(|root| root.join(WEBEXT_STATE_FILE))
    }

    /// Dossier d'un paquet : déduit de l'identifiant seul, jamais d'un chemin enregistré.
    fn webext_package_dir(&self, id: &str) -> Result<PathBuf, String> {
        if !is_valid_webextension_id(id) {
            return Err("identifiant d'extension invalide".to_string());
        }
        let root = self
            .webext_root()
            .ok_or_else(|| "profil non persistant : WebExtensions indisponibles".to_string())?;
        Ok(root.join(PACKAGES_DIR).join(id))
    }

    /// Liste des WebExtensions installées. Absence de fichier : liste vide ; stockage
    /// illisible ou invalide : erreur (l'appelant ne doit pas le réécrire au démarrage).
    pub fn load_webextensions(&self) -> Result<Vec<WebExtension>, String> {
        let Some(path) = self.webext_state_path() else {
            return Ok(Vec::new());
        };
        let bytes = match read_bounded(&path, MAX_STATE_FILE_BYTES) {
            Ok(bytes) => bytes,
            Err(ReadError::Missing) => return Ok(Vec::new()),
            Err(ReadError::Other(e)) => {
                return Err(format!("stockage des WebExtensions illisible : {e}"))
            }
        };
        let items: Vec<WebExtension> = serde_json::from_slice(&bytes)
            .map_err(|e| format!("stockage des WebExtensions invalide : {e}"))?;
        validate_webextensions(&items)
            .map_err(|e| format!("stockage des WebExtensions invalide : {e}"))?;
        Ok(items)
    }

    /// Enregistre la liste (validée) dans `webextensions/installed.json` par écriture
    /// atomique. Un fichier existant illisible est d'abord sauvegardé en `.illisible`.
    pub fn save_webextensions(&self, items: &[WebExtension]) -> Result<(), String> {
        validate_webextensions(items)?;
        let Some(path) = self.webext_state_path() else {
            return Ok(());
        };
        let (Some(dir), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
        else {
            return Err("chemin de stockage des WebExtensions invalide".to_string());
        };
        let bytes = serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_STATE_FILE_BYTES {
            return Err("stockage des WebExtensions trop volumineux".to_string());
        }
        fs::create_dir_all(dir).map_err(|e| io_err("création du dossier des WebExtensions", e))?;
        if path.exists() && self.load_webextensions().is_err() {
            let backup = dir.join(format!("{name}.illisible"));
            if !backup.exists() {
                fs::copy(&path, &backup)
                    .map_err(|e| io_err("sauvegarde du stockage illisible", e))?;
            }
        }
        write_atomic(dir, name, &bytes).map_err(|e| io_err("écriture des WebExtensions", e))
    }

    /// Écrit, après consentement, les seuls fichiers capturés dans un dossier immuable du
    /// profil (`webextensions/packages/<id>`). N'active rien, ne remplace jamais un dossier
    /// existant : s'il existe déjà, il est vérifié et réutilisé.
    pub fn stage_webextension(&self, pending: &PendingWebExtension) -> Result<PathBuf, String> {
        pending.check()?;
        let final_dir = self.webext_package_dir(&pending.info.id)?;
        if fs::symlink_metadata(&final_dir).is_ok() {
            verify_package_dir(&final_dir, &pending.info).map_err(|e| {
                format!("un dossier existe déjà pour cette extension mais est invalide : {e}")
            })?;
            return Ok(final_dir);
        }
        let packages = final_dir
            .parent()
            .ok_or_else(|| "chemin des paquets invalide".to_string())?;
        fs::create_dir_all(packages).map_err(|e| io_err("création du dossier des paquets", e))?;
        let tmp = packages.join(format!(
            ".{}.tmp-{}-{}",
            pending.info.id,
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&tmp).map_err(|e| io_err("création du dossier temporaire", e))?;
        let written = (|| {
            write_new_file(&tmp.join(MANIFEST_NAME), &pending.manifest)?;
            for (path, bytes) in &pending.resources {
                let target = tmp.join(path);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|e| io_err("création d'un sous-dossier", e))?;
                }
                write_new_file(&target, bytes)?;
            }
            verify_package_dir(&tmp, &pending.info)
        })();
        if let Err(e) = written {
            // Nettoyage du seul dossier temporaire créé ici.
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
        if let Err(e) = fs::rename(&tmp, &final_dir) {
            let _ = fs::remove_dir_all(&tmp);
            if fs::symlink_metadata(&final_dir).is_ok() {
                verify_package_dir(&final_dir, &pending.info)?;
                return Ok(final_dir);
            }
            return Err(io_err("installation du dossier de l'extension", e));
        }
        verify_package_dir(&final_dir, &pending.info)?;
        Ok(final_dir)
    }

    /// Revérifie l'intégrité (fichiers exacts, empreinte, métadonnées) puis renvoie le
    /// dossier à utiliser. À appeler avant tout chargement ou activation.
    pub fn verified_webextension_path(&self, item: &WebExtension) -> Result<PathBuf, String> {
        let dir = self.webext_package_dir(&item.id)?;
        verify_package_dir(&dir, item)?;
        Ok(dir)
    }

    /// Supprime la seule copie gérée (`webextensions/packages/<id>`) du paquet `item`, à
    /// appeler uniquement après un retrait confirmé et enregistré. Le dossier est déduit de
    /// l'identifiant ; le dossier importé par l'utilisateur n'est jamais touché.
    ///
    /// Renvoie `Ok(false)` si aucune copie n'existe. Refuse (sans rien supprimer) si un
    /// parent sous le profil ou le paquet est un lien, si l'identifiant est invalide, si un
    /// fichier est inattendu ou si le paquet a été altéré. Voir
    /// [`Storage::remove_webextension_package_reporting`] pour récupérer l'avertissement
    /// d'un effacement incomplet.
    pub fn remove_webextension_package(&self, item: &WebExtension) -> Result<bool, String> {
        self.remove_webextension_package_reporting(item)
            .map(|(removed, _)| removed)
    }

    /// Comme [`Storage::remove_webextension_package`], mais renvoie aussi l'avertissement
    /// éventuel. Le paquet validé est d'abord détaché atomiquement (renommage dans le même
    /// dossier vers `.<id>.removing-…`) : l'emplacement canonique est alors libre et le
    /// même paquet peut être réinstallé, même si l'effacement du dossier détaché échoue
    /// ensuite (`Ok((true, Some(avertissement)))`, le reliquat étant nommé).
    pub fn remove_webextension_package_reporting(
        &self,
        item: &WebExtension,
    ) -> Result<(bool, Option<String>), String> {
        self.remove_package_with(item, &purge_detached_package)
    }

    fn remove_package_with(
        &self,
        item: &WebExtension,
        purge: &dyn Fn(&Path) -> Result<(), String>,
    ) -> Result<(bool, Option<String>), String> {
        let dir = self.webext_package_dir(&item.id)?;
        let Some(root) = self.webext_root() else {
            return Ok((false, None));
        };
        let packages = root.join(PACKAGES_DIR);
        for (path, what) in [
            (&root, "le dossier des WebExtensions"),
            (&packages, "le dossier des paquets"),
            (&dir, "le dossier de l'extension"),
        ] {
            if !plain_dir(path, what)? {
                return Ok((false, None));
            }
        }
        verify_package_dir(&dir, item)?;
        checked_package_tree(&dir)?;
        let detached = detach_package_dir(&packages, &dir, &item.id)?;
        // Les protections sont rejouées sur le dossier détaché : il ne doit pas avoir été
        // remplacé ou altéré entre la validation et le renommage.
        let recheck = plain_dir(&packages, "le dossier des paquets")
            .and_then(|_| plain_dir(&detached, "le dossier détaché").map(|_| ()))
            .and_then(|_| verify_package_dir(&detached, item))
            .and_then(|_| checked_package_tree(&detached).map(|_| ()));
        if let Err(e) = recheck {
            return Err(restore_detached(&detached, &dir, e));
        }
        match purge(&detached) {
            Ok(()) => Ok((true, None)),
            Err(e) => Ok((
                true,
                Some(format!(
                    "l'extension est retirée mais son dossier détaché n'a pas pu être effacé \
                     entièrement ({e}) ; il peut être supprimé manuellement : {}",
                    detached.display()
                )),
            )),
        }
    }
}

/// Détache `dir` par renommage dans son dossier parent vers un nom temporaire unique et
/// inexistant. Si le renommage échoue, la copie reste intacte à son emplacement.
fn detach_package_dir(packages: &Path, dir: &Path, id: &str) -> Result<PathBuf, String> {
    let mut last = None;
    for _ in 0..16 {
        let candidate = packages.join(format!(
            ".{id}.removing-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("préparation du retrait du paquet", e)),
        }
        match fs::rename(dir, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) => {
                last = Some(e);
                break;
            }
        }
    }
    Err(match last {
        Some(e) => io_err("détachement du paquet (copie conservée)", e),
        None => {
            "aucun nom temporaire disponible pour détacher le paquet (copie conservée)".to_string()
        }
    })
}

/// Après un contrôle négatif sur le dossier détaché : tente de le remettre en place (si
/// l'emplacement est libre) et renvoie le message d'erreur à présenter.
fn restore_detached(detached: &Path, dir: &Path, cause: String) -> String {
    let free =
        matches!(fs::symlink_metadata(dir), Err(e) if e.kind() == std::io::ErrorKind::NotFound);
    if free && fs::rename(detached, dir).is_ok() {
        format!("{cause} : rien n'est supprimé")
    } else {
        format!(
            "{cause} : rien n'est supprimé (dossier laissé à {})",
            detached.display()
        )
    }
}

/// Arborescence du paquet, en refusant tout lien et tout fichier qui n'est pas ordinaire.
fn checked_package_tree(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let (files, dirs) = package_tree(dir)?;
    for file in &files {
        let meta =
            fs::symlink_metadata(file).map_err(|e| io_err("lecture d'un fichier du paquet", e))?;
        if is_link_like(&meta) || !meta.is_file() {
            return Err("fichier inattendu dans le paquet : rien n'est supprimé".to_string());
        }
    }
    Ok((files, dirs))
}

/// Efface un dossier déjà détaché et revalidé (fichiers d'abord, puis dossiers enfants
/// avant parents ; `remove_dir` refuse tout dossier non vide ou remplacé).
fn purge_detached_package(detached: &Path) -> Result<(), String> {
    let (files, dirs) = checked_package_tree(detached)?;
    for file in &files {
        let meta =
            fs::symlink_metadata(file).map_err(|e| io_err("lecture d'un fichier du paquet", e))?;
        clear_readonly(file, &meta);
        fs::remove_file(file).map_err(|e| io_err("suppression d'un fichier du paquet", e))?;
    }
    for sub in dirs
        .iter()
        .rev()
        .chain(std::iter::once(&detached.to_path_buf()))
    {
        fs::remove_dir(sub).map_err(|e| io_err("suppression d'un dossier du paquet", e))?;
    }
    Ok(())
}

/// `Ok(true)` pour un dossier ordinaire, `Ok(false)` s'il n'existe pas, erreur pour un lien,
/// un fichier ou toute autre entrée inattendue.
fn plain_dir(path: &Path, what: &str) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if is_link_like(&meta) || !meta.is_dir() => Err(format!(
            "{what} n'est pas un dossier ordinaire (lien ou fichier inattendu) : rien n'est supprimé"
        )),
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err("lecture du profil", e)),
    }
}

/// Fichiers et dossiers (chemins complets, parents avant enfants) d'un paquet sans lien.
fn package_tree(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    while let Some((path, depth)) = stack.pop() {
        if depth > MAX_DEPTH {
            return Err("arborescence du paquet trop profonde".to_string());
        }
        for entry in fs::read_dir(&path).map_err(|e| io_err("lecture du paquet", e))? {
            let entry = entry.map_err(|e| io_err("lecture du paquet", e))?;
            seen += 1;
            if seen > MAX_TREE_ENTRIES {
                return Err("trop de fichiers dans le paquet".to_string());
            }
            let meta =
                fs::symlink_metadata(entry.path()).map_err(|e| io_err("lecture du paquet", e))?;
            if is_link_like(&meta) {
                return Err("lien symbolique dans le paquet".to_string());
            }
            if meta.is_dir() {
                dirs.push(entry.path());
                stack.push((entry.path(), depth + 1));
            } else if meta.is_file() {
                files.push(entry.path());
            } else {
                return Err("fichier spécial dans le paquet".to_string());
            }
        }
    }
    Ok((files, dirs))
}

/// Windows refuse de supprimer un fichier en lecture seule (posé par `write_new_file`) ;
/// ailleurs la suppression dépend du dossier parent et rien n'est modifié.
fn clear_readonly(path: &Path, meta: &fs::Metadata) {
    #[cfg(windows)]
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(not(windows))]
    let _ = (path, meta);
}

/// Nombre maximal d'extensions, rappelé pour l'appelant qui présente la liste.
pub const MAX_INSTALLED: usize = MAX_WEBEXTENSIONS;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::tmpdir;

    const EXAMPLE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/extensions/mv3/manifest.json"
    );

    const GOOD: &str = r#"{"manifest_version":3,"name":"T","version":"1.0.0",
        "content_scripts":[{"matches":["https://example.org/*"],"js":["a.js"]}]}"#;

    fn make(name: &str, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = tmpdir(&format!("webext-{name}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(MANIFEST_NAME), manifest).unwrap();
        for (path, content) in files {
            let p = dir.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, content).unwrap();
        }
        dir.join(MANIFEST_NAME)
    }

    fn refused(name: &str, manifest: &str) -> String {
        let path = make(name, manifest, &[("a.js", "1"), ("b.css", "x")]);
        inspect_webextension(&path).expect_err(name)
    }

    fn storage(name: &str) -> (Storage, PathBuf) {
        let dir = tmpdir(&format!("webext-profile-{name}"));
        fs::create_dir_all(&dir).unwrap();
        (Storage::open_at(&dir).unwrap(), dir)
    }

    #[test]
    fn example_is_accepted() {
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        assert_eq!(
            pending.info.origins,
            vec!["https://example.org".to_string()]
        );
        assert!(!pending.info.enabled);
        assert!(is_valid_webextension_id(&pending.info.id));
        let again = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        assert_eq!(pending.info, again.info, "id déterministe");
        assert!(format!("{pending:?}").contains("PendingWebExtension"));
    }

    #[test]
    fn supported_variants_are_accepted() {
        let m = r#"{"manifest_version":3,"name":"T","version":"1.2","author":"x",
            "homepage_url":"https://example.org","icons":{"16":"i/16.png"},
            "browser_specific_settings":{"gecko":{"id":"a@b"}},
            "permissions":[],"host_permissions":[],
            "content_scripts":[{"matches":["https://example.org/a/*","https://www.example.org/*"],
            "exclude_matches":["https://example.org/a/b"],"css":["b.css"],"js":["a.js"],
            "run_at":"document_start","all_frames":false,"world":"ISOLATED"}]}"#;
        let p =
            inspect_webextension(&make("variants", m, &[("a.js", "1"), ("b.css", "x")])).unwrap();
        assert_eq!(
            p.info.origins,
            ["https://example.org", "https://www.example.org"]
        );
    }

    #[test]
    fn refusals_are_explained() {
        let cs = r#""content_scripts":[{"matches":["https://example.org/*"],"js":["a.js"]}]"#;
        let base = |extra: &str| {
            format!(r#"{{"manifest_version":3,"name":"T","version":"1.0.0",{extra}{cs}}}"#)
        };
        let cases: Vec<(&str, String, &str)> = vec![
            ("mv2", GOOD.replace("3,", "2,"), "Manifest V3"),
            (
                "bg",
                base(r#""background":{"service_worker":"a.js"},"#),
                "background",
            ),
            (
                "action",
                base(r#""action":{"default_popup":"p.html"},"#),
                "popup",
            ),
            (
                "native",
                base(r#""permissions":["nativeMessaging"],"#),
                "nativeMessaging",
            ),
            ("perm", base(r#""permissions":["tabs"],"#), "permissions"),
            (
                "host",
                base(r#""host_permissions":["<all_urls>"],"#),
                "accès global",
            ),
            ("unknown", base(r#""foo":1,"#), "inconnue"),
            (
                "war",
                base(r#""web_accessible_resources":[],"#),
                "web_accessible",
            ),
            ("csp", base(r#""content_security_policy":{},"#), "politique"),
            (
                "allurls",
                GOOD.replace("https://example.org/*", "<all_urls>"),
                "tous les sites",
            ),
            (
                "wild",
                GOOD.replace("https://example.org/*", "https://*.example.org/*"),
                "jokers de domaine",
            ),
            (
                "http",
                GOOD.replace("https://example.org/*", "http://example.org/*"),
                "https://",
            ),
            (
                "main",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":["a.js"],"world":"MAIN""#),
                "MAIN",
            ),
            (
                "frames",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":["a.js"],"all_frames":true"#),
                "frames",
            ),
            (
                "runat",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":["a.js"],"run_at":"now""#),
                "run_at",
            ),
            (
                "globs",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":["a.js"],"include_globs":["*"]"#),
                "non prise en charge",
            ),
            (
                "remote",
                GOOD.replace("a.js", "https://cdn.example.org/a.js"),
                "distant",
            ),
            (
                "data",
                GOOD.replace("a.js", "data:text/javascript,1"),
                "distant",
            ),
            ("traversal", GOOD.replace("a.js", "../a.js"), "traversée"),
            ("abs", GOOD.replace("a.js", "/etc/a.js"), "absolu"),
            ("backslash", GOOD.replace("a.js", "x\\\\a.js"), "interdits"),
            ("hidden", GOOD.replace("a.js", ".a.js"), "masqué"),
            (
                "manifest",
                GOOD.replace("a.js", "manifest.json/a.js"),
                "manifeste",
            ),
            ("ext", GOOD.replace("a.js", "a.txt"), "attendue"),
            ("reserved", GOOD.replace("a.js", "nul.js"), "Windows"),
            (
                "empty",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":[]"#),
                "au moins",
            ),
            (
                "nomatch",
                GOOD.replace(r#""matches":["https://example.org/*"],"#, ""),
                "matches",
            ),
            (
                "noscripts",
                GOOD.replace(r#""content_scripts""#, r#""x""#),
                "inconnue",
            ),
            (
                "case",
                GOOD.replace(r#""js":["a.js"]"#, r#""js":["a.js","A.js"]"#),
                "casse",
            ),
            (
                "name",
                GOOD.replace(r#""T""#, r#""__MSG_n__""#),
                "localisés",
            ),
            ("version", GOOD.replace("1.0.0", "1.0.0.0.0"), "version"),
            ("json", "{".to_string(), "JSON"),
        ];
        for (name, manifest, expect) in cases {
            let err = refused(name, &manifest);
            assert!(err.contains(expect), "{name}: {err}");
        }
    }

    #[test]
    fn filesystem_refusals() {
        // Mauvais nom de fichier.
        let path = make("wrongname", GOOD, &[("a.js", "1")]);
        let other = path.with_file_name("other.json");
        fs::copy(&path, &other).unwrap();
        assert!(inspect_webextension(&other)
            .unwrap_err()
            .contains("manifest.json"));
        // Ressource absente, dossier à la place d'un fichier.
        let path = make("missing", GOOD, &[]);
        assert!(inspect_webextension(&path).is_err());
        fs::create_dir(path.with_file_name("a.js")).unwrap();
        assert!(inspect_webextension(&path)
            .unwrap_err()
            .contains("ordinaire"));
        // Ressource trop volumineuse.
        let big = "x".repeat(MAX_WEBEXT_RESOURCE_BYTES as usize + 1);
        let path = make("big", GOOD, &[("a.js", &big)]);
        assert!(inspect_webextension(&path)
            .unwrap_err()
            .contains("volumineux"));
        // Manifeste trop volumineux (refusé avant lecture).
        let huge = format!("{GOOD}{}", " ".repeat(MAX_WEBEXT_MANIFEST_BYTES as usize));
        let path = make("hugemanifest", &huge, &[("a.js", "1")]);
        assert!(inspect_webextension(&path)
            .unwrap_err()
            .contains("volumineux"));
        // Total trop volumineux.
        let chunk = "x".repeat(MAX_WEBEXT_RESOURCE_BYTES as usize);
        let m = r#"{"manifest_version":3,"name":"T","version":"1","content_scripts":[{"matches":["https://example.org/*"],"js":["a.js","b.js","c.js","d.js","e.js"]}]}"#;
        let path = make(
            "total",
            m,
            &[
                ("a.js", &chunk),
                ("b.js", &chunk),
                ("c.js", &chunk),
                ("d.js", &chunk),
                ("e.js", &chunk),
            ],
        );
        assert!(inspect_webextension(&path)
            .unwrap_err()
            .contains("au total"));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_refused() {
        let path = make("link", GOOD, &[]);
        let outside = path.with_file_name("outside.js");
        fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, path.with_file_name("a.js")).unwrap();
        assert!(inspect_webextension(&path).unwrap_err().contains("lien"));
        // Dossier lié.
        let path = make("linkdir", &GOOD.replace("a.js", "d/a.js"), &[]);
        let real = path.with_file_name("real");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("a.js"), "1").unwrap();
        std::os::unix::fs::symlink(&real, path.with_file_name("d")).unwrap();
        assert!(inspect_webextension(&path).unwrap_err().contains("lien"));
        // Manifeste lié.
        let path = make("linkmanifest", GOOD, &[("a.js", "1")]);
        let real = path.with_file_name("real.json");
        fs::rename(&path, &real).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert!(inspect_webextension(&path).unwrap_err().contains("lien"));
        // Fichier spécial (FIFO) : refusé sans blocage.
        let path = make("fifo", GOOD, &[]);
        assert!(std::process::Command::new("mkfifo")
            .arg(path.with_file_name("a.js"))
            .status()
            .unwrap()
            .success());
        assert!(inspect_webextension(&path)
            .unwrap_err()
            .contains("ordinaire"));
    }

    #[test]
    fn stage_persist_and_verify() {
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let (storage, profile) = storage("stage");
        let dir = storage.stage_webextension(&pending).unwrap();
        assert!(dir.starts_with(&profile));
        assert!(dir.ends_with(&pending.info.id));
        let mut files: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(files, ["content.css", "content.js", "manifest.json"]);
        // Idempotent, sans remplacement.
        assert_eq!(storage.stage_webextension(&pending).unwrap(), dir);

        // Persistance et réouverture, désactivation persistante.
        let mut item = pending.info.clone();
        item.enabled = true;
        storage.save_webextensions(&[item.clone()]).unwrap();
        assert_eq!(storage.verified_webextension_path(&item).unwrap(), dir);
        item.enabled = false;
        storage.save_webextensions(&[item.clone()]).unwrap();
        drop(storage);
        let reopened = Storage::open_at(&profile).unwrap();
        let loaded = reopened.load_webextensions().unwrap();
        assert_eq!(loaded, vec![item.clone()]);
        assert!(!loaded[0].enabled);
        assert_eq!(
            reopened.verified_webextension_path(&loaded[0]).unwrap(),
            dir
        );
        // État séparé du format N1.
        assert!(reopened.load_extensions().unwrap().is_empty());
        assert!(profile.join("webextensions/installed.json").exists());
    }

    #[test]
    fn file_changed_between_inspect_and_approval() {
        let path = make("race", GOOD, &[("a.js", "original()")]);
        let pending = inspect_webextension(&path).unwrap();
        fs::write(path.with_file_name("a.js"), "malicious()").unwrap();
        fs::write(&path, GOOD.replace("example.org", "evil.example")).unwrap();
        let (storage, _) = storage("race");
        let dir = storage.stage_webextension(&pending).unwrap();
        assert_eq!(fs::read_to_string(dir.join("a.js")).unwrap(), "original()");
        assert!(fs::read_to_string(dir.join("manifest.json"))
            .unwrap()
            .contains("https://example.org/*"));
        storage.verified_webextension_path(&pending.info).unwrap();
        // La réanalyse donne un autre identifiant.
        let after = inspect_webextension(&path).unwrap();
        assert_ne!(after.info.id, pending.info.id);
    }

    #[test]
    fn tampered_pending_is_refused() {
        let (storage, _) = storage("tamper-pending");
        let mut pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        pending.info.origins.push("https://zzz.example.org".into());
        assert!(storage.stage_webextension(&pending).is_err());
        let mut pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        pending.info.name = "Autre".into();
        assert!(storage.stage_webextension(&pending).is_err());
    }

    #[test]
    fn later_tampering_is_detected() {
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let (storage, _) = storage("tamper");
        let dir = storage.stage_webextension(&pending).unwrap();
        let item = pending.info.clone();
        storage.verified_webextension_path(&item).unwrap();

        // Contenu modifié.
        let js = dir.join("content.js");
        let mut perms = fs::metadata(&js).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&js, perms).unwrap();
        let original = fs::read(&js).unwrap();
        fs::write(&js, b"evil()").unwrap();
        assert!(storage
            .verified_webextension_path(&item)
            .unwrap_err()
            .contains("empreinte"));
        fs::write(&js, &original).unwrap();
        storage.verified_webextension_path(&item).unwrap();

        // Fichier ajouté.
        fs::write(dir.join("extra.js"), "x").unwrap();
        assert!(storage
            .verified_webextension_path(&item)
            .unwrap_err()
            .contains("modifié"));
        fs::remove_file(dir.join("extra.js")).unwrap();

        // Fichier supprimé.
        let css = dir.join("content.css");
        let saved = fs::read(&css).unwrap();
        let mut perms = fs::metadata(&css).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&css, perms).unwrap();
        fs::remove_file(&css).unwrap();
        assert!(storage.verified_webextension_path(&item).is_err());
        fs::write(&css, saved).unwrap();
        storage.verified_webextension_path(&item).unwrap();

        // Métadonnées enregistrées modifiées.
        let mut forged = item.clone();
        forged.name = "Autre".into();
        assert!(storage
            .verified_webextension_path(&forged)
            .unwrap_err()
            .contains("métadonnées"));
        let mut forged = item.clone();
        forged.origins = vec!["https://evil.example".into()];
        assert!(storage.verified_webextension_path(&forged).is_err());
        // Identifiant forgé : aucun chemin arbitraire.
        let mut forged = item.clone();
        forged.id = "../../etc".into();
        assert!(storage.verified_webextension_path(&forged).is_err());
        forged.id = "0".repeat(64);
        assert!(storage.verified_webextension_path(&forged).is_err());

        // Un dossier d'extension existant mais altéré n'est jamais écrasé.
        fs::write(&js, b"evil()").unwrap();
        assert!(storage.stage_webextension(&pending).is_err());
        assert_eq!(fs::read(&js).unwrap(), b"evil()");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_in_package_is_detected() {
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let (storage, profile) = storage("pkglink");
        let dir = storage.stage_webextension(&pending).unwrap();
        std::os::unix::fs::symlink(profile, dir.join("loop")).unwrap();
        assert!(storage.verified_webextension_path(&pending.info).is_err());
    }

    #[test]
    fn registry_validation_and_limits() {
        let (storage, profile) = storage("registry");
        assert!(storage.load_webextensions().unwrap().is_empty());
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let mut bad = pending.info.clone();
        bad.id = "x".into();
        assert!(storage.save_webextensions(&[bad]).is_err());
        let dup = pending.info.clone();
        assert!(storage.save_webextensions(&[dup.clone(), dup]).is_err());
        // Fichier d'état corrompu : erreur, sauvegarde `.illisible`, non écrasé silencieusement.
        let root = profile.join("webextensions");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("installed.json"), "{pas du json").unwrap();
        assert!(storage.load_webextensions().is_err());
        storage
            .save_webextensions(std::slice::from_ref(&pending.info))
            .unwrap();
        assert!(root.join("installed.json.illisible").exists());
        assert_eq!(storage.load_webextensions().unwrap().len(), 1);
        // Champ inconnu (chemin arbitraire) refusé.
        fs::write(
            root.join("installed.json"),
            serde_json::to_string(&serde_json::json!([{
                "id": "a".repeat(64), "name": "x", "version": "1", "description": "",
                "origins": ["https://example.org"], "enabled": true, "path": "/etc"
            }]))
            .unwrap(),
        )
        .unwrap();
        assert!(storage.load_webextensions().is_err());
        // Fichier trop volumineux.
        fs::write(
            root.join("installed.json"),
            vec![b' '; MAX_STATE_FILE_BYTES as usize + 1],
        )
        .unwrap();
        assert!(storage
            .load_webextensions()
            .unwrap_err()
            .contains("volumineux"));
    }

    fn staged(name: &str, storage: &Storage, manifest: &str) -> (WebExtension, PathBuf) {
        let path = make(name, manifest, &[("a.js", name)]);
        let pending = inspect_webextension(&path).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        (pending.info, dir)
    }

    #[test]
    fn remove_deletes_only_the_managed_copy_of_that_package() {
        let (storage, profile) = storage("remove");
        let source = make("remove-src", GOOD, &[("a.js", "1")]);
        let pending = inspect_webextension(&source).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        let (other, other_dir) = staged("remove-other", &storage, &GOOD.replace("\"T\"", "\"U\""));
        // Fichiers gérés en lecture seule, sous-dossier vide inclus.
        fs::create_dir(dir.join("vide")).unwrap();
        assert!(storage.remove_webextension_package(&pending.info).unwrap());
        assert!(!dir.exists());
        assert!(profile.join("webextensions/packages").is_dir());
        storage.verified_webextension_path(&other).unwrap();
        assert!(other_dir.join("a.js").is_file());
        // Dossier d'origine de l'utilisateur intact.
        assert!(source.is_file() && source.with_file_name("a.js").is_file());
        // Idempotent : plus de copie.
        assert!(!storage.remove_webextension_package(&pending.info).unwrap());
    }

    #[test]
    fn remove_refuses_altered_or_unexpected_content_and_invalid_ids() {
        let (storage, _) = storage("remove-refuse");
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        fs::write(dir.join("extra.js"), "x").unwrap();
        assert!(storage.remove_webextension_package(&pending.info).is_err());
        assert!(dir.join("content.js").is_file() && dir.join("extra.js").is_file());
        fs::remove_file(dir.join("extra.js")).unwrap();
        let js = dir.join("content.js");
        let mut perms = fs::metadata(&js).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&js, perms).unwrap();
        fs::write(&js, b"evil()").unwrap();
        assert!(storage
            .remove_webextension_package(&pending.info)
            .unwrap_err()
            .contains("empreinte"));
        assert!(dir.join("manifest.json").is_file());
        let mut forged = pending.info.clone();
        forged.id = "../../etc".into();
        assert!(storage.remove_webextension_package(&forged).is_err());
        let memory = Storage::open_in_memory().unwrap();
        assert!(memory.remove_webextension_package(&pending.info).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn remove_refuses_links_in_package_and_parents() {
        use std::os::unix::fs::symlink;
        // Lien dans le paquet.
        let (storage, profile) = storage("remove-link");
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        let outside = tmpdir("webext-remove-outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret"), "s").unwrap();
        symlink(&outside, dir.join("loop")).unwrap();
        assert!(storage.remove_webextension_package(&pending.info).is_err());
        assert!(dir.join("content.js").is_file() && outside.join("secret").is_file());
        fs::remove_file(dir.join("loop")).unwrap();
        // Dossier du paquet remplacé par un lien.
        let moved = profile.join("moved");
        fs::rename(&dir, &moved).unwrap();
        symlink(&moved, &dir).unwrap();
        assert!(storage.remove_webextension_package(&pending.info).is_err());
        assert!(moved.join("content.js").is_file());
        fs::remove_file(&dir).unwrap();
        // `packages` remplacé par un lien : rien n'est suivi ni supprimé.
        let packages = profile.join("webextensions/packages");
        fs::rename(&packages, moved.with_file_name("real-packages")).unwrap();
        symlink(moved.with_file_name("real-packages"), &packages).unwrap();
        fs::rename(
            &moved,
            moved.with_file_name("real-packages").join(&pending.info.id),
        )
        .unwrap();
        assert!(storage.remove_webextension_package(&pending.info).is_err());
        assert!(profile
            .join("real-packages")
            .join(&pending.info.id)
            .join("content.js")
            .is_file());
    }

    #[test]
    fn interrupted_removal_after_detach_leaves_package_reinstallable() {
        let (storage, profile) = storage("remove-interrupted");
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        let packages = profile.join("webextensions/packages");
        // Simule une coupure juste après le détachement : rien n'est effacé ensuite.
        let (removed, warning) = storage
            .remove_package_with(&pending.info, &|_| Err("interruption simulée".to_string()))
            .unwrap();
        assert!(removed);
        let warning = warning.expect("avertissement exploitable");
        assert!(warning.contains("interruption simulée") && warning.contains(".removing-"));
        // L'emplacement canonique est libre, le reliquat détaché est complet et nommé.
        assert!(fs::symlink_metadata(&dir).is_err());
        let leftovers: Vec<PathBuf> = fs::read_dir(&packages)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| {
                p.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".removing-")
            })
            .collect();
        assert_eq!(leftovers.len(), 1);
        assert!(warning.contains(&leftovers[0].display().to_string()));
        assert!(leftovers[0].join("content.js").is_file());
        // Réinstallation du même paquet et contrôle d'intégrité.
        let again = storage.stage_webextension(&pending).unwrap();
        assert_eq!(again, dir);
        storage.verified_webextension_path(&pending.info).unwrap();
        verify_package_dir(&dir, &pending.info).unwrap();
        // Un nouveau retrait aboutit même avec un reliquat précédent.
        let (removed, warning) = storage
            .remove_webextension_package_reporting(&pending.info)
            .unwrap();
        assert!(removed && warning.is_none());
        assert!(fs::symlink_metadata(&dir).is_err());
    }

    #[test]
    fn detach_failure_keeps_the_managed_copy_intact() {
        let (storage, profile) = storage("remove-detach-fail");
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        let dir = storage.stage_webextension(&pending).unwrap();
        // Dossier parent inexistant : le renommage échoue.
        let missing = profile.join("absent");
        let err = detach_package_dir(&missing, &dir, &pending.info.id).unwrap_err();
        assert!(err.contains("copie conservée"));
        storage.verified_webextension_path(&pending.info).unwrap();
    }

    #[test]
    fn in_memory_profile_is_not_installable() {
        let storage = Storage::open_in_memory().unwrap();
        let pending = inspect_webextension(Path::new(EXAMPLE)).unwrap();
        assert!(storage.load_webextensions().unwrap().is_empty());
        assert!(storage.stage_webextension(&pending).is_err());
        assert!(storage.verified_webextension_path(&pending.info).is_err());
    }
}
