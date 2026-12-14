//! Extensions déclaratives d'Imagine (contrat N1 v0.5.0).
//!
//! Une extension est un simple manifeste JSON (`.imagine-ext`) : aucun code, aucun CSS,
//! aucune URL ou JS libres. Elle peut seulement :
//! - forcer un thème et/ou une couleur d'accent ;
//! - ajouter un mot-clé de recherche (`yt chat noir`) vers un modèle d'URL HTTPS ;
//! - masquer des éléments simples (`#id` / `.classe`) sur une origine HTTPS exacte.
//!
//! Tout est validé ici de façon stricte ; le stockage et l'interface réutilisent ces règles.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::types::{AccentColor, ThemeMode};

/// Nombre maximal d'extensions installées.
pub const MAX_EXTENSIONS: usize = 20;
/// Taille maximale d'un fichier manifeste, en octets (64 Kio).
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

const MAX_ID_LEN: usize = 48;
const MIN_ID_LEN: usize = 2;
const MAX_NAME_CHARS: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_VERSION_PART_DIGITS: usize = 9;
const MIN_KEYWORD_LEN: usize = 2;
const MAX_KEYWORD_LEN: usize = 16;
const MAX_URL_LEN: usize = 512;
const MAX_QUERY_CHARS: usize = 256;
const MAX_HOST_LEN: usize = 253;
const MAX_HIDE_RULES: usize = 16;
const MAX_SELECTORS_PER_RULE: usize = 32;
const MAX_SELECTOR_LEN: usize = 64;

/// Suffixes de domaine réservés ou internes, refusés comme cible.
const RESERVED_TLDS: &[&str] = &[
    "local",
    "localhost",
    "internal",
    "lan",
    "home",
    "corp",
    "intranet",
    "invalid",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<ThemeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<AccentColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<SearchShortcut>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hide: Vec<HideRule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchShortcut {
    pub keyword: String,
    /// Modèle HTTPS ; `%s` apparaît une seule fois, comme valeur d'un paramètre de la query.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HideRule {
    /// Origine canonique exacte, par exemple `https://www.youtube.com`.
    pub origin: String,
    /// Sélecteurs simples : `#identifiant` ou `.classe`.
    pub selectors: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledExtension {
    pub manifest: ExtensionManifest,
    pub enabled: bool,
    /// Empreinte SHA-256 du paquet du catalogue intégré dont cette installation provient.
    /// Posée uniquement par une installation ou une mise à jour du catalogue vérifiée, jamais
    /// par un import local : un manifeste ne peut pas la porter (il refuse les champs inconnus).
    /// Absente (`None`) pour un import local et pour les enregistrements antérieurs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_sha256: Option<String>,
}

impl InstalledExtension {
    /// Installation locale (import de fichier) : aucune provenance du catalogue.
    pub fn local(manifest: ExtensionManifest, enabled: bool) -> Self {
        Self {
            manifest,
            enabled,
            catalog_sha256: None,
        }
    }

    /// Installation issue d'un paquet du catalogue vérifié (`sha256` = empreinte du paquet).
    pub fn from_catalog(manifest: ExtensionManifest, enabled: bool, sha256: String) -> Self {
        Self {
            manifest,
            enabled,
            catalog_sha256: Some(sha256),
        }
    }

    /// Vrai si l'installation provient d'un paquet du catalogue vérifié.
    pub fn is_from_catalog(&self) -> bool {
        self.catalog_sha256.is_some()
    }
}

impl ExtensionManifest {
    /// Valide strictement le manifeste ; le message d'erreur est destiné à l'utilisateur.
    pub fn validate(&self) -> Result<(), String> {
        validate_id(&self.id)?;
        validate_name(&self.name)?;
        validate_version(&self.version)?;
        validate_description(&self.description)?;
        if let Some(search) = &self.search {
            validate_search(search)?;
        }
        validate_hide(&self.hide)?;
        if self.theme.is_none()
            && self.accent.is_none()
            && self.search.is_none()
            && self.hide.is_empty()
        {
            return Err(
                "l'extension est vide : elle doit définir un thème, une couleur d'accent, \
                 un mot-clé de recherche ou des éléments à masquer"
                    .to_string(),
            );
        }
        Ok(())
    }

    /// Permissions lisibles (français) demandées par l'extension, domaines inclus.
    pub fn permissions(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(theme) = self.theme {
            let label = match theme {
                ThemeMode::System => "du système",
                ThemeMode::Light => "clair",
                ThemeMode::Dark => "sombre",
            };
            out.push(format!("Changer le thème de l'interface : thème {label}"));
        }
        if let Some(accent) = self.accent {
            out.push(format!(
                "Changer la couleur d'accent de l'interface : {}",
                accent.label()
            ));
        }
        if let Some(search) = &self.search {
            let host = url_host(&search.url);
            out.push(format!(
                "Rechercher avec le mot-clé « {} » : le texte saisi après ce mot est envoyé à {host}",
                search.keyword
            ));
        }
        for rule in &self.hide {
            let host = rule.origin.strip_prefix("https://").unwrap_or(&rule.origin);
            out.push(format!(
                "Masquer des éléments de page sur {host} ({}) : {}",
                rule.origin,
                rule.selectors.join(", ")
            ));
        }
        out
    }
}

/// Valide une liste d'extensions installées : 20 maximum, chaque manifeste valide,
/// aucun identifiant en double et aucun mot-clé en double parmi les extensions actives.
pub fn validate_installation(items: &[InstalledExtension]) -> Result<(), String> {
    if items.len() > MAX_EXTENSIONS {
        return Err(format!(
            "trop d'extensions installées ({} sur {MAX_EXTENSIONS} au maximum)",
            items.len()
        ));
    }
    let mut ids = HashSet::new();
    let mut keywords = HashSet::new();
    for item in items {
        let m = &item.manifest;
        m.validate()
            .map_err(|e| format!("extension « {} » : {e}", m.id))?;
        if let Some(sha) = &item.catalog_sha256 {
            if !crate::catalog::is_valid_sha256_hex(sha) {
                return Err(format!(
                    "extension « {} » : provenance du catalogue invalide (empreinte SHA-256 attendue)",
                    m.id
                ));
            }
        }
        if !ids.insert(m.id.as_str()) {
            return Err(format!(
                "l'identifiant « {} » est installé plusieurs fois",
                m.id
            ));
        }
        if item.enabled {
            if let Some(search) = &m.search {
                if !keywords.insert(search.keyword.as_str()) {
                    return Err(format!(
                        "le mot-clé « {} » est déjà utilisé par une autre extension active",
                        search.keyword
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Si `input` commence par le mot-clé d'une extension active suivi d'une requête,
/// renvoie l'URL de recherche, la requête étant encodée comme valeur de paramètre.
pub fn search_url(items: &[InstalledExtension], input: &str) -> Option<String> {
    let mut words = input.split_whitespace();
    let keyword = words.next()?.to_ascii_lowercase();
    let terms: Vec<&str> = words.collect();
    if terms.is_empty() {
        return None;
    }
    let query = terms.join(" ");
    if query.chars().count() > MAX_QUERY_CHARS || query.chars().any(char::is_control) {
        return None;
    }
    let search = items
        .iter()
        .filter(|item| item.enabled)
        .filter_map(|item| item.manifest.search.as_ref())
        .find(|search| search.keyword == keyword)?;
    let (before, after) = split_search_template(&search.url).ok()?;
    Some(format!("{before}{}{after}", encode_query_value(&query)))
}

// ---------- Validations ----------

pub(crate) fn has_forbidden_char(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_control()
            || matches!(
                c,
                '\u{200B}'..='\u{200F}'
                    | '\u{2028}'..='\u{202E}'
                    | '\u{2060}'..='\u{2064}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
    })
}

fn validate_id(id: &str) -> Result<(), String> {
    let b = id.as_bytes();
    let valid_chars = b
        .iter()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-');
    if !(MIN_ID_LEN..=MAX_ID_LEN).contains(&b.len())
        || !valid_chars
        || b[0] == b'-'
        || b[b.len() - 1] == b'-'
        || id.contains("--")
    {
        return Err(format!(
            "identifiant invalide : {MIN_ID_LEN} à {MAX_ID_LEN} caractères parmi a-z, 0-9 et « - » \
             (sans « - » au début, à la fin ou doublé)"
        ));
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("le nom est vide".to_string());
    }
    if name != name.trim() {
        return Err("le nom ne doit pas commencer ou finir par un espace".to_string());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("le nom dépasse {MAX_NAME_CHARS} caractères"));
    }
    if has_forbidden_char(name) {
        return Err("le nom contient un caractère de contrôle".to_string());
    }
    Ok(())
}

/// Analyse une version stricte `x.y.z` (3 segments numériques ASCII de 1 à 9 chiffres,
/// sans zéro en tête sauf `"0"`).
pub fn parse_version(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.split('.');
    let major = parse_version_part(parts.next()?)?;
    let minor = parse_version_part(parts.next()?)?;
    let patch = parse_version_part(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn parse_version_part(part: &str) -> Option<u32> {
    if part.is_empty()
        || part.len() > MAX_VERSION_PART_DIGITS
        || !part.bytes().all(|b| b.is_ascii_digit())
        || (part != "0" && part.starts_with('0'))
    {
        return None;
    }
    part.parse::<u32>().ok()
}

/// Compare deux versions strictes `x.y.z`. Renvoie `None` si l'une des deux est invalide.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    Some(parse_version(a)?.cmp(&parse_version(b)?))
}

/// Vrai si `candidate` et `current` sont des versions valides et que `candidate > current`.
pub fn is_newer_version(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(std::cmp::Ordering::Greater)
}

fn validate_version(version: &str) -> Result<(), String> {
    if parse_version(version).is_some() {
        Ok(())
    } else {
        Err(
            "version invalide : le format attendu est x.y.z (chiffres, par exemple 1.0.0)"
                .to_string(),
        )
    }
}

fn validate_description(description: &str) -> Result<(), String> {
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "la description dépasse {MAX_DESCRIPTION_CHARS} caractères"
        ));
    }
    if has_forbidden_char(description) {
        return Err("la description contient un caractère de contrôle".to_string());
    }
    Ok(())
}

/// Nom de domaine complet, ASCII minuscule, sans port, IP, punycode ni domaine interne.
pub(crate) fn validate_host(host: &str) -> Result<(), String> {
    let bad = || format!("domaine invalide ou trompeur : « {host} »");
    if host.is_empty() || host.len() > MAX_HOST_LEN {
        return Err(bad());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return Err(bad());
    }
    for label in &labels {
        let b = label.as_bytes();
        let ok = (1..=63).contains(&b.len())
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
            && b[0] != b'-'
            && b[b.len() - 1] != b'-'
            && !label.starts_with("xn--");
        if !ok {
            return Err(bad());
        }
    }
    let tld = labels[labels.len() - 1];
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_lowercase()) || RESERVED_TLDS.contains(&tld)
    {
        return Err(bad());
    }
    Ok(())
}

fn validate_search(search: &SearchShortcut) -> Result<(), String> {
    let k = search.keyword.as_bytes();
    if !(MIN_KEYWORD_LEN..=MAX_KEYWORD_LEN).contains(&k.len())
        || !k[0].is_ascii_lowercase()
        || !k
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Err(format!(
            "mot-clé invalide : {MIN_KEYWORD_LEN} à {MAX_KEYWORD_LEN} caractères a-z ou 0-9, \
             commençant par une lettre"
        ));
    }
    split_search_template(&search.url).map(|_| ())
}

fn is_url_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-._~%/+,:;@!$'()*=&?".contains(&c)
}

/// Valide le modèle d'URL de recherche et le coupe autour de l'unique `%s`.
fn split_search_template(url: &str) -> Result<(&str, &str), String> {
    let invalid = |why: &str| format!("URL de recherche invalide : {why}");
    if url.len() > MAX_URL_LEN {
        return Err(invalid("trop longue"));
    }
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| invalid("elle doit commencer par https://"))?;
    // Le domaine doit être lisible tel quel : ni identifiants, ni port, ni caractères masqués.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(authority_end);
    validate_host(authority)?;
    if !tail.bytes().all(is_url_char) {
        return Err(invalid(
            "caractère non autorisé (espace, #, accolade, etc.)",
        ));
    }
    if url.matches("%s").count() != 1 {
        return Err(invalid("%s doit apparaître exactement une fois"));
    }
    let (path, query) = tail
        .split_once('?')
        .ok_or_else(|| invalid("%s doit se trouver dans la query (après « ? »)"))?;
    if path.contains("%s") || !query.contains("%s") {
        return Err(invalid("%s doit se trouver dans la query (après « ? »)"));
    }
    // Tout autre « % » doit être une séquence %HH valide.
    let b = tail.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'%' && !tail[i..].starts_with("%s") {
            let hex = b
                .get(i + 1..i + 3)
                .is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit));
            if !hex {
                return Err(invalid("séquence « % » incorrecte"));
            }
        }
    }
    let pair = query
        .split('&')
        .find(|p| p.contains("%s"))
        .unwrap_or_default();
    match pair.strip_suffix("=%s") {
        Some(key) if !key.is_empty() && !key.contains(['=', '%']) => {}
        _ => {
            return Err(invalid(
                "%s doit être la valeur complète d'un paramètre (par ex. q=%s)",
            ))
        }
    }
    let sample = url.replacen("%s", "x", 1);
    match url::Url::parse(&sample) {
        Ok(u) if u.scheme() == "https" && u.host_str() == Some(authority) && u.port().is_none() => {
        }
        _ => return Err(invalid("adresse illisible")),
    }
    let idx = url.find("%s").unwrap_or(0);
    Ok((&url[..idx], &url[idx + 2..]))
}

/// Encode une valeur de paramètre de query (UTF-8, tout sauf les caractères non réservés).
fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for &b in value.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_host(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())]
}

fn validate_origin(origin: &str) -> Result<(), String> {
    let host = origin.strip_prefix("https://").ok_or_else(|| {
        format!("origine invalide « {origin} » : elle doit être de la forme https://domaine")
    })?;
    validate_host(host).map_err(|_| {
        format!(
            "origine invalide « {origin} » : domaine exact attendu, sans port, chemin, \
             joker ni caractère trompeur"
        )
    })
}

fn validate_selector(selector: &str) -> Result<(), String> {
    let name = selector.strip_prefix(['#', '.']);
    let ok = selector.len() <= MAX_SELECTOR_LEN
        && name.is_some_and(|n| {
            let b = n.as_bytes();
            !b.is_empty()
                && (b[0].is_ascii_alphabetic() || b[0] == b'_')
                && b.iter()
                    .all(|c| c.is_ascii_alphanumeric() || *c == b'_' || *c == b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(format!(
            "sélecteur invalide « {selector} » : seuls #identifiant ou .classe (ASCII, \
             {MAX_SELECTOR_LEN} caractères au plus) sont acceptés"
        ))
    }
}

fn validate_hide(rules: &[HideRule]) -> Result<(), String> {
    if rules.len() > MAX_HIDE_RULES {
        return Err(format!(
            "trop de règles de masquage (maximum {MAX_HIDE_RULES})"
        ));
    }
    let mut origins = HashSet::new();
    for rule in rules {
        validate_origin(&rule.origin)?;
        if !origins.insert(rule.origin.as_str()) {
            return Err(format!("l'origine « {} » est répétée", rule.origin));
        }
        if rule.selectors.is_empty() {
            return Err(format!(
                "aucun sélecteur pour l'origine « {} »",
                rule.origin
            ));
        }
        if rule.selectors.len() > MAX_SELECTORS_PER_RULE {
            return Err(format!(
                "trop de sélecteurs pour « {} » (maximum {MAX_SELECTORS_PER_RULE})",
                rule.origin
            ));
        }
        let mut seen = HashSet::new();
        for selector in &rule.selectors {
            validate_selector(selector)?;
            if !seen.insert(selector.as_str()) {
                return Err(format!("le sélecteur « {selector} » est répété"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yt_zen() -> ExtensionManifest {
        ExtensionManifest {
            id: "youtube-zen".into(),
            name: "YouTube Zen".into(),
            version: "1.0.0".into(),
            description: String::new(),
            theme: None,
            accent: None,
            search: None,
            hide: vec![HideRule {
                origin: "https://www.youtube.com".into(),
                selectors: vec!["#related".into()],
            }],
        }
    }

    fn with_search(id: &str, keyword: &str, url: &str) -> ExtensionManifest {
        ExtensionManifest {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            description: String::new(),
            theme: None,
            accent: None,
            search: Some(SearchShortcut {
                keyword: keyword.into(),
                url: url.into(),
            }),
            hide: vec![],
        }
    }

    fn installed(m: ExtensionManifest, enabled: bool) -> InstalledExtension {
        InstalledExtension::local(m, enabled)
    }

    const YT: &str = "https://www.youtube.com/results?search_query=%s";

    #[test]
    fn minimal_json_example_parses_and_validates() {
        let json = r##"{"id":"youtube-zen","name":"YouTube Zen","version":"1.0.0","hide":[{"origin":"https://www.youtube.com","selectors":["#related"]}]}"##;
        let m: ExtensionManifest = serde_json::from_str(json).unwrap();
        assert_eq!(m, yt_zen());
        assert!(m.validate().is_ok());
        let back: ExtensionManifest =
            serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(back, m);
    }

    #[test]
    fn malformed_json_is_rejected() {
        for json in [
            "",
            "{",
            "[]",
            "null",
            r#"{"id":"a-b","name":"X"}"#,
            r#"{"id":1,"name":"X","version":"1.0.0"}"#,
            r#"{"id":"ab","name":"X","version":"1.0.0","theme":"Pink"}"#,
            r#"{"id":"ab","name":"X","version":"1.0.0","accent":"Fuchsia"}"#,
            r##"{"id":"ab","name":"X","version":"1.0.0","hide":"#a"}"##,
            r#"{"id":"ab","id":"cd","name":"X","version":"1.0.0","theme":"Dark"}"#,
        ] {
            assert!(
                serde_json::from_str::<ExtensionManifest>(json).is_err(),
                "{json}"
            );
        }
    }

    #[test]
    fn unknown_fields_are_rejected_everywhere() {
        for json in [
            r#"{"id":"ab","name":"X","version":"1.0.0","theme":"Dark","script":"alert(1)"}"#,
            r#"{"id":"ab","name":"X","version":"1.0.0","search":{"keyword":"yt","url":"https://a.fr/?q=%s","extra":1}}"#,
            r##"{"id":"ab","name":"X","version":"1.0.0","hide":[{"origin":"https://a.fr","selectors":["#a"],"css":"x"}]}"##,
        ] {
            assert!(
                serde_json::from_str::<ExtensionManifest>(json).is_err(),
                "{json}"
            );
        }
        assert!(serde_json::from_str::<InstalledExtension>(
            r#"{"manifest":{"id":"ab","name":"X","version":"1.0.0","theme":"Dark"},"enabled":true,"x":1}"#
        )
        .is_err());
    }

    #[test]
    fn optional_fields_and_empty_extension() {
        let mut m = yt_zen();
        m.hide.clear();
        assert!(m.validate().unwrap_err().contains("vide"));
        m.hide = vec![];
        m.theme = Some(ThemeMode::Dark);
        assert!(m.validate().is_ok());
        m.theme = None;
        m.accent = Some(AccentColor::Blue);
        assert!(m.validate().is_ok());
        assert!(with_search("ab", "yt", YT).validate().is_ok());
    }

    #[test]
    fn id_rules() {
        for ok in ["ab", "youtube-zen", "a1", "x-1-y", &"a".repeat(48)] {
            let mut m = yt_zen();
            m.id = ok.into();
            assert!(m.validate().is_ok(), "{ok}");
        }
        for bad in [
            "",
            "a",
            "A-b",
            "-ab",
            "ab-",
            "a--b",
            "a_b",
            "a b",
            "é-é",
            "../x",
            "a/b",
            "ab\n",
            &"a".repeat(49),
        ] {
            let mut m = yt_zen();
            m.id = bad.into();
            assert!(m.validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn version_rules() {
        for ok in ["0.0.0", "1.0.0", "10.20.30", "999999999.0.1"] {
            let mut m = yt_zen();
            m.version = ok.into();
            assert!(m.validate().is_ok(), "{ok}");
        }
        for bad in [
            "",
            "1",
            "1.0",
            "1.0.0.0",
            "1.0.",
            ".1.0",
            "01.0.0",
            "1.0.0-beta",
            "v1.0.0",
            "1.a.0",
            "1.0.0 ",
            "-1.0.0",
            "1000000000.0.0",
            "１.0.0",
        ] {
            let mut m = yt_zen();
            m.version = bad.into();
            assert!(m.validate().is_err(), "{bad:?}");
            assert_eq!(parse_version(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn version_parsing_and_comparison() {
        use std::cmp::Ordering;

        assert_eq!(parse_version("0.0.0"), Some((0, 0, 0)));
        assert_eq!(parse_version("1.10.2"), Some((1, 10, 2)));
        assert_eq!(parse_version("999999999.0.1"), Some((999_999_999, 0, 1)));
        assert_eq!(parse_version("01.0.0"), None);
        assert_eq!(parse_version("1.02.0"), None);
        assert_eq!(parse_version("1.0.03"), None);

        // Égalité
        assert_eq!(compare_versions("1.0.0", "1.0.0"), Some(Ordering::Equal));
        assert!(!is_newer_version("1.0.0", "1.0.0"));

        // Mises à jour majeure, mineure et corrective
        assert_eq!(compare_versions("2.0.0", "1.9.9"), Some(Ordering::Greater));
        assert!(is_newer_version("2.0.0", "1.9.9"));
        assert_eq!(compare_versions("1.3.0", "1.2.9"), Some(Ordering::Greater));
        assert!(is_newer_version("1.3.0", "1.2.9"));
        assert_eq!(compare_versions("1.2.4", "1.2.3"), Some(Ordering::Greater));
        assert!(is_newer_version("1.2.4", "1.2.3"));

        // Ordre numérique (et non lexicographique) : "1.10.0" > "1.2.0"
        assert_eq!(compare_versions("1.10.0", "1.2.0"), Some(Ordering::Greater));
        assert!(is_newer_version("1.10.0", "1.2.0"));
        assert!(!is_newer_version("1.2.0", "1.10.0"));

        // Refus downgrade
        assert_eq!(compare_versions("1.0.0", "2.0.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("1.1.0", "1.2.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("1.2.2", "1.2.3"), Some(Ordering::Less));
        assert!(!is_newer_version("1.0.0", "2.0.0"));
        assert!(!is_newer_version("1.1.0", "1.2.0"));
        assert!(!is_newer_version("1.2.2", "1.2.3"));

        // Versions invalides
        for bad in [
            "",
            "1.0",
            "1.0.0.0",
            "01.0.0",
            "v1.0.0",
            "1.0.0-alpha",
            "1000000000.0.0",
        ] {
            assert_eq!(compare_versions(bad, "1.0.0"), None, "{bad:?}");
            assert_eq!(compare_versions("1.0.0", bad), None, "{bad:?}");
            assert!(!is_newer_version(bad, "1.0.0"), "{bad:?}");
            assert!(!is_newer_version("1.0.0", bad), "{bad:?}");
        }
    }

    #[test]
    fn name_and_description_rules() {
        let mut m = yt_zen();
        for bad in [
            "",
            "   ",
            " X",
            "X ",
            "A\nB",
            "A\tB",
            "A\u{0}B",
            "A\u{202E}B",
            "A\u{200B}B",
            "A\u{7f}B",
            &"x".repeat(61),
        ] {
            m.name = bad.into();
            assert!(m.validate().is_err(), "{bad:?}");
        }
        m.name = "Éléphant 🐘 Zen".into();
        assert!(m.validate().is_ok());
        m.name = "x".repeat(60);
        assert!(m.validate().is_ok());
        m.description = "Masque les suggestions.".into();
        assert!(m.validate().is_ok());
        m.description = "a\nb".into();
        assert!(m.validate().is_err());
        m.description = "x".repeat(281);
        assert!(m.validate().is_err());
    }

    #[test]
    fn deceptive_search_domains_are_rejected() {
        for url in [
            "http://www.youtube.com/results?q=%s",
            "ftp://www.youtube.com/results?q=%s",
            "//www.youtube.com/results?q=%s",
            "HTTPS://www.youtube.com/results?q=%s",
            "https://www.youtube.com@evil.com/results?q=%s",
            "https://user:pass@www.youtube.com/?q=%s",
            "https://www.youtube.com:8443/results?q=%s",
            "https://www.youtube.com:443/results?q=%s",
            "https://evil.com\\@www.youtube.com/?q=%s",
            "https://www.youtube.com\\.evil.com/?q=%s",
            "https://127.0.0.1/?q=%s",
            "https://[::1]/?q=%s",
            "https://localhost/?q=%s",
            "https://intranet/?q=%s",
            "https://printer.local/?q=%s",
            "https://xn--yutube-ctb.com/?q=%s",
            "https://yоutube.com/?q=%s",
            "https://WWW.youtube.com/?q=%s",
            "https://www.youtube.com./?q=%s",
            "https://-bad.com/?q=%s",
            "https://a..com/?q=%s",
            "https://www.youtube.com /?q=%s",
            "https://www.youtube.com%2eevil.com/?q=%s",
            "https://1.2.3.4.5/?q=%s",
            "https://",
            "",
        ] {
            let m = with_search("ab", "yt", url);
            assert!(m.validate().is_err(), "{url:?}");
        }
    }

    #[test]
    fn search_template_placeholder_rules() {
        for ok in [
            "https://www.google.com/search?q=%s",
            "https://duckduckgo.com/?q=%s&kp=-2",
            "https://example.org/s?lang=fr&query=%s&x=1",
            "https://example.org?q=%s",
        ] {
            assert!(with_search("ab", "yt", ok).validate().is_ok(), "{ok}");
        }
        for bad in [
            "https://www.google.com/search",
            "https://www.google.com/search?q=",
            "https://www.google.com/search?q=chat",
            "https://www.google.com/%s?q=x",
            "https://www.google.com/search/%s",
            "https://www.google.com/search?q=%s%s",
            "https://www.google.com/search?q=%s&r=%s",
            "https://www.google.com/search?q=a%s",
            "https://www.google.com/search?q=%sb",
            "https://www.google.com/search?%s",
            "https://www.google.com/search?=%s",
            "https://www.google.com/search?%s=1",
            "https://www.google.com/search?q=%s#frag",
            "https://www.google.com/search?q=%s&r=%zz",
            "https://www.google.com/search?q=%s&r=%4",
            "https://www.google.com/search?q=%s&r=<",
            "https://www.google.com/search?q=%s&r=a b",
            "https://www.google.com/search?q=%s\n",
            "https://www.google.com/search?q=é%s",
            "https://%s.google.com/?q=x",
        ] {
            assert!(with_search("ab", "yt", bad).validate().is_err(), "{bad:?}");
        }
        let long = format!("https://example.org/?q=%s&x={}", "a".repeat(600));
        assert!(with_search("ab", "yt", &long).validate().is_err());
    }

    #[test]
    fn keyword_rules() {
        for ok in ["yt", "gh", "wiki2", "abcdefghijklmnop"] {
            assert!(with_search("ab", ok, YT).validate().is_ok(), "{ok}");
        }
        for bad in [
            "",
            "y",
            "YT",
            "1yt",
            "y-t",
            "y t",
            "yt\n",
            "été",
            "abcdefghijklmnopq",
        ] {
            assert!(with_search("ab", bad, YT).validate().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn hide_origins_must_be_exact() {
        let rule = |origin: &str, sel: &[&str]| HideRule {
            origin: origin.into(),
            selectors: sel.iter().map(|s| s.to_string()).collect(),
        };
        let check = |r: HideRule| {
            let mut m = yt_zen();
            m.hide = vec![r];
            m.validate()
        };
        assert!(check(rule("https://www.youtube.com", &["#a"])).is_ok());
        assert!(check(rule("https://youtube.com", &[".b"])).is_ok());
        for bad in [
            "http://www.youtube.com",
            "https://www.youtube.com/",
            "https://www.youtube.com/watch",
            "https://www.youtube.com:443",
            "https://www.youtube.com:8080",
            "https://*.youtube.com",
            "https://*",
            "*",
            "www.youtube.com",
            "https://WWW.youtube.com",
            "https://user@www.youtube.com",
            "https://www.youtube.com?x=1",
            "https://www.youtube.com#a",
            "https://xn--yutube-ctb.com",
            "https://localhost",
            "https://127.0.0.1",
            "https://com",
            "https://",
            "",
        ] {
            assert!(check(rule(bad, &["#a"])).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn selectors_are_simple_ids_or_classes() {
        let check = |sel: &str| {
            let mut m = yt_zen();
            m.hide[0].selectors = vec![sel.into()];
            m.validate()
        };
        for ok in [
            "#related",
            ".ads",
            "#a",
            ".sidebar-left_2",
            "#_x",
            ".Banner",
        ] {
            assert!(check(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "#",
            ".",
            "related",
            "div",
            "*",
            "#a .b",
            "#a>.b",
            "#a,#b",
            ".a.b",
            "#a:hover",
            "a#b",
            "[id=x]",
            "#1abc",
            ".-x",
            "#é",
            "#a{display:none}",
            "#a;",
            "#a\n",
            "<script>",
            "#a\\",
            "#a/*",
            "url(x)",
            &format!("#{}", "a".repeat(64)),
        ] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
        assert!(check(&format!("#{}", "a".repeat(63))).is_ok());
    }

    #[test]
    fn hide_rules_bounds_and_duplicates() {
        let mut m = yt_zen();
        m.hide[0].selectors = vec![];
        assert!(m.validate().is_err());
        m.hide[0].selectors = vec!["#a".into(), "#a".into()];
        assert!(m.validate().is_err());
        m.hide[0].selectors = (0..33).map(|i| format!("#a{i}")).collect();
        assert!(m.validate().is_err());
        m.hide[0].selectors = (0..32).map(|i| format!("#a{i}")).collect();
        assert!(m.validate().is_ok());
        let rule = |h: &str| HideRule {
            origin: format!("https://{h}"),
            selectors: vec!["#a".into()],
        };
        m.hide = vec![rule("a.fr"), rule("a.fr")];
        assert!(m.validate().is_err());
        m.hide = (0..16).map(|i| rule(&format!("site{i}.fr"))).collect();
        assert!(m.validate().is_ok());
        m.hide = (0..17).map(|i| rule(&format!("site{i}.fr"))).collect();
        assert!(m.validate().is_err());
    }

    #[test]
    fn permissions_are_readable_and_show_recipients() {
        let mut m = yt_zen();
        m.theme = Some(ThemeMode::Dark);
        m.accent = Some(AccentColor::Blue);
        m.search = Some(SearchShortcut {
            keyword: "yt".into(),
            url: YT.into(),
        });
        let p = m.permissions();
        assert_eq!(p.len(), 4);
        assert!(p[0].contains("sombre"));
        assert!(p[1].contains("Bleu"));
        assert!(p[2].contains("« yt »") && p[2].contains("envoyé à www.youtube.com"));
        assert!(!p[2].contains("search_query"));
        assert!(p[3].contains("https://www.youtube.com") && p[3].contains("#related"));
        let mut m = yt_zen();
        m.hide.clear();
        m.theme = Some(ThemeMode::System);
        assert_eq!(m.permissions().len(), 1);
    }

    #[test]
    fn installation_limits_duplicates_and_rules() {
        let many: Vec<_> = (0..20)
            .map(|i| {
                let mut m = yt_zen();
                m.id = format!("ext-{i}");
                installed(m, true)
            })
            .collect();
        assert!(validate_installation(&many).is_ok());
        let mut too_many = many.clone();
        let mut extra = yt_zen();
        extra.id = "ext-extra".into();
        too_many.push(installed(extra, true));
        assert!(validate_installation(&too_many)
            .unwrap_err()
            .contains("trop"));
        assert!(validate_installation(&[]).is_ok());

        let dup_id = vec![installed(yt_zen(), true), installed(yt_zen(), false)];
        assert!(validate_installation(&dup_id)
            .unwrap_err()
            .contains("plusieurs fois"));

        let a = with_search("ext-a", "yt", YT);
        let b = with_search("ext-b", "yt", YT);
        assert!(
            validate_installation(&[installed(a.clone(), true), installed(b.clone(), true)])
                .unwrap_err()
                .contains("mot-clé")
        );
        // un doublon avec une extension désactivée est permis
        assert!(
            validate_installation(&[installed(a.clone(), true), installed(b.clone(), false)])
                .is_ok()
        );
        assert!(validate_installation(&[installed(a, false), installed(b, false)]).is_ok());

        let mut bad = yt_zen();
        bad.version = "x".into();
        let err = validate_installation(&[installed(bad, false)]).unwrap_err();
        assert!(err.contains("youtube-zen") && err.contains("version"));
    }

    #[test]
    fn search_url_encodes_query_value() {
        let items = vec![installed(with_search("ext-yt", "yt", YT), true)];
        assert_eq!(
            search_url(&items, "yt chat noir").as_deref(),
            Some("https://www.youtube.com/results?search_query=chat%20noir")
        );
        assert_eq!(
            search_url(&items, "  YT   chat   noir  ").as_deref(),
            Some("https://www.youtube.com/results?search_query=chat%20noir")
        );
        assert_eq!(
            search_url(&items, "yt a&b=c#d%e+f/é").as_deref(),
            Some("https://www.youtube.com/results?search_query=a%26b%3Dc%23d%25e%2Bf%2F%C3%A9")
        );
        assert_eq!(
            search_url(&items, "yt https://evil.com?x=1&y=2").as_deref(),
            Some("https://www.youtube.com/results?search_query=https%3A%2F%2Fevil.com%3Fx%3D1%26y%3D2")
        );
        let multi = vec![installed(
            with_search("ext-ddg", "ddg", "https://duckduckgo.com/?q=%s&kp=-2"),
            true,
        )];
        assert_eq!(
            search_url(&multi, "ddg rust").as_deref(),
            Some("https://duckduckgo.com/?q=rust&kp=-2")
        );
    }

    #[test]
    fn search_url_ignores_disabled_and_non_matching() {
        let items = vec![installed(with_search("ext-yt", "yt", YT), false)];
        assert_eq!(search_url(&items, "yt chat"), None);
        let items = vec![installed(with_search("ext-yt", "yt", YT), true)];
        assert_eq!(search_url(&items, "yt"), None);
        assert_eq!(search_url(&items, "yt   "), None);
        assert_eq!(search_url(&items, ""), None);
        assert_eq!(search_url(&items, "ytx chat"), None);
        assert_eq!(search_url(&items, "chat yt"), None);
        assert_eq!(search_url(&items, "yt chat\u{0}noir"), None);
        assert_eq!(search_url(&items, &format!("yt {}", "a".repeat(257))), None);
        assert!(search_url(&items, &format!("yt {}", "a".repeat(256))).is_some());
        assert_eq!(search_url(&[], "yt chat"), None);
        // un modèle invalide (liste non validée) n'est jamais utilisé
        let broken = vec![installed(
            with_search("ext-yt", "yt", "http://x.com/?q=%s"),
            true,
        )];
        assert_eq!(search_url(&broken, "yt chat"), None);
        // le premier mot-clé actif correspondant gagne ; les désactivés sont sautés
        let two = vec![
            installed(with_search("ext-a", "yt", "https://a.fr/?q=%s"), false),
            installed(with_search("ext-b", "yt", "https://b.fr/?q=%s"), true),
        ];
        assert_eq!(
            search_url(&two, "yt x").as_deref(),
            Some("https://b.fr/?q=x")
        );
    }

    #[test]
    fn installed_extension_json_roundtrip() {
        let item = installed(with_search("ext-yt", "yt", YT), true);
        let json = serde_json::to_string(&item).unwrap();
        assert!(!json.contains("null"), "{json}");
        assert_eq!(
            serde_json::from_str::<InstalledExtension>(&json).unwrap(),
            item
        );
    }

    #[test]
    fn catalog_provenance_is_backward_compatible_and_validated() {
        // Ancien stockage (sans provenance) : lisible, local, réécrit sans champ ajouté.
        let legacy = r#"{"manifest":{"id":"ab","name":"X","version":"1.0.0","theme":"Dark"},"enabled":false}"#;
        let old: InstalledExtension = serde_json::from_str(legacy).unwrap();
        assert!(!old.is_from_catalog() && old.catalog_sha256.is_none());
        assert!(!serde_json::to_string(&old)
            .unwrap()
            .contains("catalog_sha256"));

        // Provenance conservée sur un aller-retour, même désactivée.
        let sha = "a".repeat(64);
        let item = InstalledExtension::from_catalog(yt_zen(), false, sha.clone());
        let json = serde_json::to_string(&item).unwrap();
        let back: InstalledExtension = serde_json::from_str(&json).unwrap();
        assert_eq!(back, item);
        assert_eq!(back.catalog_sha256.as_deref(), Some(sha.as_str()));
        assert!(validate_installation(&[back]).is_ok());

        // Empreinte invalide refusée ; un manifeste ne peut pas porter de provenance.
        for bad in ["", "ABC", &"A".repeat(64), &"g".repeat(64)] {
            let item = InstalledExtension::from_catalog(yt_zen(), true, bad.to_string());
            assert!(
                validate_installation(&[item])
                    .unwrap_err()
                    .contains("provenance"),
                "{bad:?}"
            );
        }
        assert!(serde_json::from_str::<ExtensionManifest>(
            r#"{"id":"ab","name":"X","version":"1.0.0","theme":"Dark","catalog_sha256":"aa"}"#
        )
        .is_err());
    }
}
