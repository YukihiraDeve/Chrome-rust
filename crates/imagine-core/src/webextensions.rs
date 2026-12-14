//! WebExtensions MV3 locales (contrat N2 v0.5.1), distinctes des extensions déclaratives N1.
//!
//! Imagine n'accepte qu'un sous-ensemble réellement exploitable : des `content_scripts`
//! isolés (JS et/ou CSS locaux) ciblant des origines HTTPS exactes. Ce module porte le
//! type persistant [`WebExtension`] et les règles pures de validation ; la lecture du
//! paquet, le calcul d'empreinte et l'écriture sont faits par `imagine-storage`.
//! Imagine n'analyse pas la sûreté du code tiers : les permissions affichées le disent.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::extensions::{has_forbidden_char, validate_host};

/// Nombre maximal de WebExtensions installées.
pub const MAX_WEBEXTENSIONS: usize = 10;
/// Taille maximale du `manifest.json` choisi (64 Kio), vérifiée avant lecture.
pub const MAX_WEBEXT_MANIFEST_BYTES: u64 = 64 * 1024;
/// Taille maximale d'une ressource JS/CSS (1 Mio), vérifiée avant lecture.
pub const MAX_WEBEXT_RESOURCE_BYTES: u64 = 1024 * 1024;
/// Taille cumulée maximale des ressources d'une extension (4 Mio).
pub const MAX_WEBEXT_TOTAL_BYTES: u64 = 4 * 1024 * 1024;
/// Nombre maximal de ressources distinctes par extension.
pub const MAX_WEBEXT_RESOURCES: usize = 32;
/// Nombre maximal d'origines distinctes par extension.
pub const MAX_WEBEXT_ORIGINS: usize = 16;
/// Longueur d'un identifiant : SHA-256 en hexadécimal minuscule.
pub const WEBEXT_ID_LEN: usize = 64;

const MAX_NAME_CHARS: usize = 75;
const MAX_DESCRIPTION_CHARS: usize = 280;
const MAX_VERSION_PARTS: usize = 4;
const MAX_PATTERN_PATH_LEN: usize = 128;

/// WebExtension installée (état de profil, séparé du format `.imagine-ext`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebExtension {
    /// SHA-256 (hex minuscule) du paquet vérifié : manifeste canonique et ressources.
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    /// Origines HTTPS exactes, sans slash final, triées et uniques.
    pub origins: Vec<String>,
    pub enabled: bool,
}

impl WebExtension {
    /// Valide strictement l'enregistrement ; le message est destiné à l'utilisateur.
    pub fn validate(&self) -> Result<(), String> {
        if !is_valid_webextension_id(&self.id) {
            return Err(format!(
                "identifiant invalide : {WEBEXT_ID_LEN} caractères hexadécimaux minuscules attendus"
            ));
        }
        validate_webextension_name(&self.name)?;
        validate_webextension_version(&self.version)?;
        validate_webextension_description(&self.description)?;
        if self.origins.is_empty() {
            return Err("aucune origine ciblée".to_string());
        }
        if self.origins.len() > MAX_WEBEXT_ORIGINS {
            return Err(format!("trop d'origines (maximum {MAX_WEBEXT_ORIGINS})"));
        }
        let mut seen = HashSet::new();
        for origin in &self.origins {
            validate_webextension_origin(origin)?;
            if !seen.insert(origin.as_str()) {
                return Err(format!("l'origine « {origin} » est répétée"));
            }
        }
        if !self.origins.windows(2).all(|w| w[0] < w[1]) {
            return Err("les origines doivent être triées".to_string());
        }
        Ok(())
    }

    /// Permissions lisibles (français) à présenter avant le consentement.
    pub fn permissions(&self) -> Vec<String> {
        let mut out = vec![
            "Exécuter le code d'un tiers dans les pages des sites listés ci-dessous : ce code \
             peut lire et modifier leur contenu (texte, formulaires, saisies, éléments affichés) \
             et agir comme vous sur ces sites. Imagine n'analyse pas la sûreté de ce code."
                .to_string(),
        ];
        out.extend(self.origins.iter().map(|origin| {
            format!("Lire et modifier le contenu des pages de {origin} (tous ports HTTPS)")
        }));
        out
    }
}

/// Valide une liste de WebExtensions : 10 au plus, chacune valide, aucun identifiant en double.
pub fn validate_webextensions(items: &[WebExtension]) -> Result<(), String> {
    if items.len() > MAX_WEBEXTENSIONS {
        return Err(format!(
            "trop de WebExtensions (maximum {MAX_WEBEXTENSIONS})"
        ));
    }
    let mut ids = HashSet::new();
    for item in items {
        item.validate()
            .map_err(|e| format!("WebExtension « {} » : {e}", item.name))?;
        if !ids.insert(item.id.as_str()) {
            return Err(format!("l'identifiant de « {} » est répété", item.name));
        }
    }
    Ok(())
}

/// Vrai si `id` est un SHA-256 en hexadécimal minuscule (seul format utilisable comme nom de dossier).
pub fn is_valid_webextension_id(id: &str) -> bool {
    id.len() == WEBEXT_ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn validate_webextension_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("le nom est vide".to_string());
    }
    if name != name.trim() {
        return Err("le nom ne doit pas commencer ou finir par un espace".to_string());
    }
    if name.starts_with("__MSG_") {
        return Err("les noms localisés (__MSG_…__) ne sont pas pris en charge".to_string());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(format!("le nom dépasse {MAX_NAME_CHARS} caractères"));
    }
    if has_forbidden_char(name) {
        return Err("le nom contient un caractère de contrôle ou invisible".to_string());
    }
    Ok(())
}

/// Version au format Chrome : 1 à 4 entiers (0-65535) séparés par des points, sans zéro initial.
pub fn validate_webextension_version(version: &str) -> Result<(), String> {
    let parts: Vec<&str> = version.split('.').collect();
    let ok = (1..=MAX_VERSION_PARTS).contains(&parts.len())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && (*p == "0" || !p.starts_with('0'))
                && p.parse::<u32>().is_ok_and(|n| n <= 65_535)
        });
    if ok {
        Ok(())
    } else {
        Err("version invalide : 1 à 4 nombres de 0 à 65535 séparés par des points (par exemple 1.0.0)"
            .to_string())
    }
}

pub fn validate_webextension_description(description: &str) -> Result<(), String> {
    if description.starts_with("__MSG_") {
        return Err(
            "les descriptions localisées (__MSG_…__) ne sont pas prises en charge".to_string(),
        );
    }
    if description.chars().count() > MAX_DESCRIPTION_CHARS {
        return Err(format!(
            "la description dépasse {MAX_DESCRIPTION_CHARS} caractères"
        ));
    }
    if has_forbidden_char(description) {
        return Err("la description contient un caractère de contrôle ou invisible".to_string());
    }
    Ok(())
}

/// Origine HTTPS exacte : `https://domaine`, sans slash final, port, joker ni domaine interne.
pub fn validate_webextension_origin(origin: &str) -> Result<(), String> {
    let host = origin.strip_prefix("https://").ok_or_else(|| {
        format!("origine invalide « {origin} » : elle doit être de la forme https://domaine")
    })?;
    validate_host(host).map_err(|_| {
        format!(
            "origine invalide « {origin} » : domaine exact attendu, sans port, chemin, joker \
             ni caractère trompeur"
        )
    })
}

/// Analyse un motif `matches` (`https://www.example.org/*`) et renvoie son origine exacte.
///
/// Refusés : tout autre schéma que https, `<all_urls>`, jokers de schéma ou de domaine
/// (`*.example.org`), ports, IP et domaines internes ; le chemin n'accepte qu'un `*` final.
pub fn parse_match_pattern(pattern: &str) -> Result<String, String> {
    let bad = |why: &str| format!("motif d'accès « {pattern} » refusé : {why}");
    if pattern == "<all_urls>" || pattern.starts_with("*://") || pattern.starts_with("*/") {
        return Err(bad("l'accès à tous les sites n'est pas pris en charge"));
    }
    let rest = pattern
        .strip_prefix("https://")
        .ok_or_else(|| bad("seul le schéma https:// est pris en charge"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => {
            return Err(bad(
                "un chemin est requis (par exemple https://www.example.org/*)",
            ))
        }
    };
    if host.contains('*') {
        return Err(bad(
            "les jokers de domaine ne sont pas pris en charge, indiquez le domaine exact",
        ));
    }
    let origin = format!("https://{host}");
    validate_webextension_origin(&origin)
        .map_err(|_| bad("domaine exact attendu, sans port ni IP"))?;
    let path_ok = path.len() <= MAX_PATTERN_PATH_LEN
        && path.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'_' | b'~' | b'%' | b'*')
        })
        && path.bytes().filter(|&b| b == b'*').count() <= 1
        && (!path.contains('*') || path.ends_with('*'));
    if !path_ok {
        return Err(bad(
            "chemin invalide (un seul « * » est permis, en dernière position)",
        ));
    }
    Ok(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> WebExtension {
        WebExtension {
            id: "a".repeat(64),
            name: "Exemple".into(),
            version: "1.0.0".into(),
            description: String::new(),
            origins: vec![
                "https://example.org".into(),
                "https://www.example.org".into(),
            ],
            enabled: false,
        }
    }

    #[test]
    fn valid_record() {
        assert!(sample().validate().is_ok());
        assert!(validate_webextensions(&[sample()]).is_ok());
    }

    #[test]
    fn invalid_records() {
        let mut e = sample();
        e.id = "A".repeat(64);
        assert!(e.validate().is_err());
        e.id = "a".repeat(63);
        assert!(e.validate().is_err());
        let mut e = sample();
        e.origins = vec![];
        assert!(e.validate().is_err());
        e.origins = vec!["https://example.org/".into()];
        assert!(e.validate().is_err());
        e.origins = vec!["https://*.example.org".into()];
        assert!(e.validate().is_err());
        e.origins = vec![
            "https://www.example.org".into(),
            "https://example.org".into(),
        ];
        assert!(e.validate().is_err(), "origines non triées");
        let mut e = sample();
        e.name = " x".into();
        assert!(e.validate().is_err());
        let mut e = sample();
        e.version = "1.0.0.0.0".into();
        assert!(e.validate().is_err());
        let mut e = sample();
        e.description = "a\u{202E}b".into();
        assert!(e.validate().is_err());
        let a = sample();
        assert!(
            validate_webextensions(&[a.clone(), a]).is_err(),
            "doublon d'id"
        );
        let many: Vec<WebExtension> = (0..=MAX_WEBEXTENSIONS)
            .map(|i| WebExtension {
                id: format!("{i:064x}"),
                ..sample()
            })
            .collect();
        assert!(validate_webextensions(&many).is_err());
    }

    #[test]
    fn version_rules() {
        for v in ["1", "1.0", "1.2.3", "1.2.3.4", "0.0.1", "65535.0"] {
            assert!(validate_webextension_version(v).is_ok(), "{v}");
        }
        for v in [
            "",
            "1.",
            ".1",
            "01.0",
            "65536",
            "1.2.3.4.5",
            "1.a",
            "1.-1",
            "v1",
        ] {
            assert!(validate_webextension_version(v).is_err(), "{v}");
        }
    }

    #[test]
    fn permissions_are_explicit_in_french() {
        let p = sample().permissions();
        assert!(p[0].contains("lire et modifier"));
        assert!(p[0].contains("code d'un tiers"));
        assert_eq!(p.len(), 3);
        assert!(p.iter().any(|l| l.contains("https://www.example.org")));
    }

    #[test]
    fn match_patterns() {
        assert_eq!(
            parse_match_pattern("https://www.example.org/*").unwrap(),
            "https://www.example.org"
        );
        assert_eq!(
            parse_match_pattern("https://example.org/*").unwrap(),
            "https://example.org"
        );
        assert_eq!(
            parse_match_pattern("https://example.org/a/b*").unwrap(),
            "https://example.org"
        );
        assert_eq!(
            parse_match_pattern("https://example.org/a/b.html").unwrap(),
            "https://example.org"
        );
        for p in [
            "<all_urls>",
            "*://*/*",
            "*://example.org/*",
            "http://example.org/*",
            "https://*.example.org/*",
            "https://*/*",
            "https://example.org",
            "https://example.org:8443/*",
            "https://127.0.0.1/*",
            "https://localhost/*",
            "https://intranet.local/*",
            "https://user@example.org/*",
            "https://example.org/a*b",
            "https://example.org/**",
            "https://example.org/a b",
            "https://example.org/?q",
            "file:///etc/passwd",
            "https://EXAMPLE.org/*",
            "",
        ] {
            assert!(parse_match_pattern(p).is_err(), "{p}");
        }
    }
}
