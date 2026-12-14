//! Modèle pur du catalogue intégré hors ligne « Imagine Store » (contrat N3 v0.5.2).
//!
//! Chaque entrée du catalogue embarque un [`ExtensionManifest`] déclaratif N1, une catégorie,
//! un éditeur vérifié et l'empreinte SHA-256 attendue du paquet JSON brut.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::extensions::{
    has_forbidden_char, is_newer_version, ExtensionManifest, InstalledExtension, MAX_EXTENSIONS,
};
use crate::webextensions::WEBEXT_ID_LEN;

/// Longueur maximale du nom d'éditeur d'une entrée du catalogue, en caractères Unicode.
pub const MAX_PUBLISHER_CHARS: usize = 40;

/// Catégorie thématique d'une extension du catalogue « Imagine Store ».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CatalogCategory {
    Appearance,
    Search,
    Focus,
}

impl CatalogCategory {
    pub const ALL: [Self; 3] = [Self::Appearance, Self::Search, Self::Focus];

    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Apparence",
            Self::Search => "Recherche",
            Self::Focus => "Confort",
        }
    }
}

/// Entrée vérifiée du catalogue intégré « Imagine Store ».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogItem {
    pub manifest: ExtensionManifest,
    pub category: CatalogCategory,
    pub publisher: String,
    pub sha256: String,
}

impl CatalogItem {
    /// Valide individuellement l'entrée du catalogue (manifeste, empreinte SHA-256 et éditeur).
    pub fn validate(&self) -> Result<(), String> {
        self.manifest.validate()?;
        if !is_valid_sha256_hex(&self.sha256) {
            return Err(format!(
                "empreinte SHA-256 invalide : {WEBEXT_ID_LEN} caractères hexadécimaux minuscules attendus"
            ));
        }
        validate_publisher(&self.publisher)?;
        Ok(())
    }
}

/// État d'une entrée du catalogue par rapport aux extensions actuellement installées.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogItemStatus {
    Available,
    Installed,
    UpdateAvailable {
        installed_version: String,
    },
    /// Une extension locale (import de fichier) porte le même identifiant sans provenance
    /// vérifiée du catalogue : ni installation, ni mise à jour, ni écrasement n'est proposé.
    LocalConflict {
        installed_version: String,
    },
}

/// Vrai si `s` contient exactement 64 caractères hexadécimaux ASCII minuscules (`0-9`, `a-f`).
pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == WEBEXT_ID_LEN && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Valide le nom d'éditeur d'une entrée du catalogue.
pub fn validate_publisher(publisher: &str) -> Result<(), String> {
    if publisher.trim().is_empty() {
        return Err("l'éditeur est vide".to_string());
    }
    if publisher != publisher.trim() {
        return Err("l'éditeur ne doit pas commencer ou finir par un espace".to_string());
    }
    if publisher.chars().count() > MAX_PUBLISHER_CHARS {
        return Err(format!(
            "l'éditeur dépasse {MAX_PUBLISHER_CHARS} caractères"
        ));
    }
    if has_forbidden_char(publisher) {
        return Err("l'éditeur contient un caractère de contrôle ou invisible".to_string());
    }
    Ok(())
}

/// Calcule le statut d'une entrée du catalogue au regard des extensions installées.
///
/// Seule une installation de provenance catalogue (`catalog_sha256`) est « installée » ou
/// « à mettre à jour ». Un enregistrement ancien sans provenance n'est reconnu que s'il est
/// intégralement identique au paquet vérifié ; tout autre homonyme local est un conflit.
pub fn catalog_status(item: &CatalogItem, installed: &[InstalledExtension]) -> CatalogItemStatus {
    let Some(existing) = installed.iter().find(|e| e.manifest.id == item.manifest.id) else {
        return CatalogItemStatus::Available;
    };
    if existing.is_from_catalog() {
        if is_newer_version(&item.manifest.version, &existing.manifest.version) {
            CatalogItemStatus::UpdateAvailable {
                installed_version: existing.manifest.version.clone(),
            }
        } else {
            CatalogItemStatus::Installed
        }
    } else if existing.manifest == item.manifest {
        CatalogItemStatus::Installed
    } else {
        CatalogItemStatus::LocalConflict {
            installed_version: existing.manifest.version.clone(),
        }
    }
}

/// Valide l'ensemble du catalogue : taille bornée par [`MAX_EXTENSIONS`], validité de chaque
/// entrée, unicité des identifiants et unicité des mots-clés de recherche.
pub fn validate_catalog(items: &[CatalogItem]) -> Result<(), String> {
    if items.len() > MAX_EXTENSIONS {
        return Err(format!(
            "trop d'entrées dans le catalogue ({} sur {MAX_EXTENSIONS} au maximum)",
            items.len()
        ));
    }
    let mut ids = HashSet::new();
    let mut keywords = HashSet::new();
    for item in items {
        item.validate()
            .map_err(|e| format!("catalogue « {} » : {e}", item.manifest.id))?;
        if !ids.insert(item.manifest.id.as_str()) {
            return Err(format!(
                "l'identifiant « {} » apparaît plusieurs fois dans le catalogue",
                item.manifest.id
            ));
        }
        if let Some(search) = &item.manifest.search {
            if !keywords.insert(search.keyword.as_str()) {
                return Err(format!(
                    "le mot-clé « {} » apparaît plusieurs fois dans le catalogue",
                    search.keyword
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::extensions::{HideRule, SearchShortcut};
    use crate::types::{AccentColor, ThemeMode};

    const VALID_SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sample_theme_item(id: &str, version: &str) -> CatalogItem {
        CatalogItem {
            manifest: ExtensionManifest {
                id: id.into(),
                name: "Thème Minuit".into(),
                version: version.into(),
                description: "Thème sombre violet.".into(),
                theme: Some(ThemeMode::Dark),
                accent: Some(AccentColor::Purple),
                search: None,
                hide: Vec::new(),
            },
            category: CatalogCategory::Appearance,
            publisher: "Imagine".into(),
            sha256: VALID_SHA.into(),
        }
    }

    fn sample_search_item(id: &str, keyword: &str) -> CatalogItem {
        CatalogItem {
            manifest: ExtensionManifest {
                id: id.into(),
                name: format!("Recherche {keyword}"),
                version: "1.0.0".into(),
                description: "Raccourci de recherche.".into(),
                theme: None,
                accent: None,
                search: Some(SearchShortcut {
                    keyword: keyword.into(),
                    url: "https://fr.wikipedia.org/w/index.php?search=%s".into(),
                }),
                hide: Vec::new(),
            },
            category: CatalogCategory::Search,
            publisher: "Imagine".into(),
            sha256: VALID_SHA.into(),
        }
    }

    #[test]
    fn category_labels_are_french() {
        assert_eq!(CatalogCategory::Appearance.label(), "Apparence");
        assert_eq!(CatalogCategory::Search.label(), "Recherche");
        assert_eq!(CatalogCategory::Focus.label(), "Confort");
        assert_eq!(CatalogCategory::ALL.len(), 3);
    }

    #[test]
    fn sha256_hex_validation() {
        assert!(is_valid_sha256_hex(VALID_SHA));
        assert!(is_valid_sha256_hex(&"a".repeat(64)));
        assert!(is_valid_sha256_hex(&"0".repeat(64)));

        for bad in [
            "",
            &"a".repeat(63),
            &"a".repeat(65),
            &"A".repeat(64),
            &format!("{}g", "a".repeat(63)),
            &format!("{} ", "a".repeat(63)),
            &format!("{}\n", "a".repeat(63)),
            &"é".repeat(32),
        ] {
            assert!(!is_valid_sha256_hex(bad), "{bad:?}");
        }
    }

    fn from_catalog(id: &str, version: &str, enabled: bool) -> InstalledExtension {
        InstalledExtension::from_catalog(
            sample_theme_item(id, version).manifest,
            enabled,
            VALID_SHA.into(),
        )
    }

    fn local(id: &str, version: &str, enabled: bool) -> InstalledExtension {
        InstalledExtension::local(sample_theme_item(id, version).manifest, enabled)
    }

    #[test]
    fn catalog_status_covers_available_installed_update_and_higher_catalog_version() {
        let catalog_item = sample_theme_item("imagine-theme-midnight", "1.2.0");

        assert_eq!(
            catalog_status(&catalog_item, &[]),
            CatalogItemStatus::Available
        );
        assert_eq!(
            catalog_status(&catalog_item, &[local("other-theme", "1.0.0", true)]),
            CatalogItemStatus::Available
        );

        // Même version (active ou désactivée, redémarrage compris) -> Installed
        for enabled in [true, false] {
            assert_eq!(
                catalog_status(
                    &catalog_item,
                    &[from_catalog("imagine-theme-midnight", "1.2.0", enabled)]
                ),
                CatalogItemStatus::Installed
            );
        }
        // Version installée plus ancienne -> UpdateAvailable, même désactivée
        for enabled in [true, false] {
            assert_eq!(
                catalog_status(
                    &catalog_item,
                    &[from_catalog("imagine-theme-midnight", "1.1.9", enabled)]
                ),
                CatalogItemStatus::UpdateAvailable {
                    installed_version: "1.1.9".into()
                }
            );
        }
        // Installation catalogue de version supérieure (pas de downgrade) -> Installed
        assert_eq!(
            catalog_status(
                &catalog_item,
                &[from_catalog("imagine-theme-midnight", "2.0.0", true)]
            ),
            CatalogItemStatus::Installed
        );
    }

    #[test]
    fn local_homonym_is_a_conflict_whatever_its_version() {
        let catalog_item = sample_theme_item("imagine-theme-midnight", "1.2.0");
        let mut other_content = sample_theme_item("imagine-theme-midnight", "1.2.0").manifest;
        other_content.description = "Autre contenu local.".into();

        // Même version, version supérieure, version inférieure : jamais Installed ni update.
        for (version, manifest) in [
            ("1.2.0", other_content),
            (
                "9.0.0",
                sample_theme_item("imagine-theme-midnight", "9.0.0").manifest,
            ),
            (
                "0.1.0",
                sample_theme_item("imagine-theme-midnight", "0.1.0").manifest,
            ),
        ] {
            for enabled in [true, false] {
                let imported = InstalledExtension::local(manifest.clone(), enabled);
                assert_eq!(
                    catalog_status(&catalog_item, &[imported]),
                    CatalogItemStatus::LocalConflict {
                        installed_version: version.into()
                    },
                    "{version} enabled={enabled}"
                );
            }
        }
    }

    #[test]
    fn legacy_record_is_recognized_only_if_identical_to_the_verified_package() {
        let catalog_item = sample_theme_item("imagine-theme-midnight", "1.2.0");
        // Ancien stockage (sans provenance) exactement égal au paquet : reconnu.
        assert_eq!(
            catalog_status(
                &catalog_item,
                &[local("imagine-theme-midnight", "1.2.0", false)]
            ),
            CatalogItemStatus::Installed
        );
        // Ancien enregistrement plus ancien : pas de mise à jour automatique sans provenance.
        assert_eq!(
            catalog_status(
                &catalog_item,
                &[local("imagine-theme-midnight", "1.1.0", true)]
            ),
            CatalogItemStatus::LocalConflict {
                installed_version: "1.1.0".into()
            }
        );
    }

    #[test]
    fn validate_catalog_accepts_valid_entries_and_checks_bounds() {
        let a = sample_theme_item("theme-a", "1.0.0");
        let b = sample_search_item("search-wk", "wk");
        let c = CatalogItem {
            manifest: ExtensionManifest {
                id: "focus-wiki".into(),
                name: "Wikipédia épuré".into(),
                version: "1.0.0".into(),
                description: "Masque les bannières.".into(),
                theme: None,
                accent: None,
                search: None,
                hide: vec![HideRule {
                    origin: "https://fr.wikipedia.org".into(),
                    selectors: vec!["#siteNotice".into()],
                }],
            },
            category: CatalogCategory::Focus,
            publisher: "Équipe Imagine".into(),
            sha256: VALID_SHA.into(),
        };
        assert!(validate_catalog(&[]).is_ok());
        assert!(validate_catalog(&[a, b, c]).is_ok());

        let max_items: Vec<_> = (0..MAX_EXTENSIONS)
            .map(|i| sample_theme_item(&format!("theme-{i}"), "1.0.0"))
            .collect();
        assert!(validate_catalog(&max_items).is_ok());

        let mut too_many = max_items;
        too_many.push(sample_theme_item("theme-extra", "1.0.0"));
        assert!(validate_catalog(&too_many).unwrap_err().contains("trop"));
    }

    #[test]
    fn validate_catalog_rejects_duplicate_ids_and_keywords() {
        let a1 = sample_theme_item("same-id", "1.0.0");
        let a2 = sample_theme_item("same-id", "1.1.0");
        let err = validate_catalog(&[a1, a2]).unwrap_err();
        assert!(err.contains("same-id"), "{err}");

        let s1 = sample_search_item("search-a", "wk");
        let s2 = sample_search_item("search-b", "wk");
        let err = validate_catalog(&[s1, s2]).unwrap_err();
        assert!(err.contains("wk"), "{err}");
    }

    #[test]
    fn validate_catalog_rejects_invalid_sha256_manifest_and_publisher() {
        let mut bad_sha = sample_theme_item("theme-a", "1.0.0");
        bad_sha.sha256 = "A".repeat(64);
        assert!(validate_catalog(&[bad_sha])
            .unwrap_err()
            .contains("SHA-256"));

        let mut bad_manifest = sample_theme_item("theme-a", "01.0.0");
        assert!(validate_catalog(&[bad_manifest.clone()]).is_err());
        bad_manifest.manifest.version = "1.0.0".into();

        for bad_pub in [
            "",
            "   ",
            " Imagine",
            "Imagine ",
            "Imagine\nStore",
            "Imagine\u{200B}Store",
            "Imagine\u{202E}Store",
            &"x".repeat(41),
        ] {
            let mut item = bad_manifest.clone();
            item.publisher = bad_pub.into();
            assert!(validate_catalog(&[item]).is_err(), "{bad_pub:?}");
        }

        let mut max_pub = bad_manifest;
        max_pub.publisher = "é".repeat(40);
        assert!(validate_catalog(&[max_pub]).is_ok());
    }

    #[test]
    fn catalog_item_json_roundtrip() {
        let item = sample_theme_item("imagine-theme-midnight", "1.0.0");
        let json = serde_json::to_string(&item).unwrap();
        let back: CatalogItem = serde_json::from_str(&json).unwrap();
        assert_eq!(back, item);
    }
}
