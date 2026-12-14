//! Catalogue intégré hors ligne « Imagine Store » (contrat N3 v0.5.2) :
//! paquets déclaratifs embarqués et vérification d'intégrité par empreinte SHA-256.
//!
//! Aucune requête réseau n'est effectuée : chaque manifeste JSON est embarqué tel quel
//! dans le binaire avec son empreinte SHA-256 attendue, vérifiée avant toute lecture
//! ou installation.

use std::fmt::Write as _;

use imagine_core::catalog::{
    is_valid_sha256_hex, validate_catalog, validate_publisher, CatalogCategory, CatalogItem,
};
use imagine_core::extensions::{ExtensionManifest, MAX_MANIFEST_BYTES};
use sha2::{Digest, Sha256};

const DEFAULT_PUBLISHER: &str = "Imagine";

struct RawCatalogEntry {
    id: &'static str,
    category: CatalogCategory,
    publisher: &'static str,
    sha256: &'static str,
    manifest_json: &'static str,
}

const RAW_ENTRIES: &[RawCatalogEntry] = &[
    RawCatalogEntry {
        id: "imagine-theme-midnight",
        category: CatalogCategory::Appearance,
        publisher: DEFAULT_PUBLISHER,
        sha256: "f569402d0ca72ab4bf378c988ea663a789255f1bec9b9200c1502ad0779c5ae7",
        manifest_json: r#"{"id":"imagine-theme-midnight","name":"Thème Minuit","version":"1.0.0","description":"Applique le thème sombre et la couleur d'accent violette à l'interface d'Imagine.","theme":"Dark","accent":"Purple"}"#,
    },
    RawCatalogEntry {
        id: "imagine-theme-clair-bleu",
        category: CatalogCategory::Appearance,
        publisher: DEFAULT_PUBLISHER,
        sha256: "cfe64634fbc22b1736850dc5ccf6f313a1284bd6c201612b9cb039f9149525e4",
        manifest_json: r#"{"id":"imagine-theme-clair-bleu","name":"Thème Clair Bleu","version":"1.0.0","description":"Applique le thème clair et la couleur d'accent bleue pour une lecture lumineuse.","theme":"Light","accent":"Blue"}"#,
    },
    RawCatalogEntry {
        id: "imagine-search-wikipedia",
        category: CatalogCategory::Search,
        publisher: DEFAULT_PUBLISHER,
        sha256: "449a9ded786df05f832065ebff4ad1a8b77d6fab992f25b01397d4f2db3c7c6a",
        manifest_json: r#"{"id":"imagine-search-wikipedia","name":"Recherche Wikipédia","version":"1.0.0","description":"Recherche directement sur Wikipédia en français avec le mot-clé « wk » dans la barre d'adresse.","search":{"keyword":"wk","url":"https://fr.wikipedia.org/w/index.php?search=%s"}}"#,
    },
    RawCatalogEntry {
        id: "imagine-search-mdn",
        category: CatalogCategory::Search,
        publisher: DEFAULT_PUBLISHER,
        sha256: "d9f523036227984f842ae948e4cf57bc9df2cc3795cfa324d2ab59c06648e386",
        manifest_json: r#"{"id":"imagine-search-mdn","name":"Recherche MDN","version":"1.0.0","description":"Consulte la documentation Web MDN en français avec le mot-clé « mdn » dans la barre d'adresse.","search":{"keyword":"mdn","url":"https://developer.mozilla.org/fr/search?q=%s"}}"#,
    },
    RawCatalogEntry {
        id: "imagine-search-crates",
        category: CatalogCategory::Search,
        publisher: DEFAULT_PUBLISHER,
        sha256: "28e8b13b31648c9ebafbc6ce424a2f8dfcf8ece3cd6325e85f950e11611244e2",
        manifest_json: r#"{"id":"imagine-search-crates","name":"Recherche Crates.io","version":"1.0.0","description":"Recherche une bibliothèque Rust sur Crates.io avec le mot-clé « cr » dans la barre d'adresse.","search":{"keyword":"cr","url":"https://crates.io/search?q=%s"}}"#,
    },
    RawCatalogEntry {
        id: "imagine-focus-wikipedia",
        category: CatalogCategory::Focus,
        publisher: DEFAULT_PUBLISHER,
        sha256: "a05e76baf9c030e4db0dc7a1bfb9d3ecc9014d5a9aa170fcacea60f0ca95acd9",
        manifest_json: r##"{"id":"imagine-focus-wikipedia","name":"Wikipédia épuré","version":"1.0.0","description":"Masque les bannières d'annonce et le pied de page sur Wikipédia (FR et EN) pour une lecture concentrée.","hide":[{"origin":"https://fr.wikipedia.org","selectors":["#siteNotice","#centralNotice",".mw-footer-container"]},{"origin":"https://en.wikipedia.org","selectors":["#siteNotice","#centralNotice",".mw-footer-container"]}]}"##,
    },
];

/// Calcule l'empreinte SHA-256 hexadécimale minuscule (64 caractères) de `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Vérifie la taille, l'empreinte SHA-256, la syntaxe JSON, le manifeste et l'éditeur
/// d'une entrée brute du catalogue avant de construire un [`CatalogItem`].
pub fn verify_catalog_entry(
    manifest_json: &str,
    expected_sha256: &str,
    category: CatalogCategory,
    publisher: &str,
) -> Result<CatalogItem, String> {
    if manifest_json.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(format!(
            "manifeste du catalogue trop volumineux (maximum {MAX_MANIFEST_BYTES} octets)"
        ));
    }
    if !is_valid_sha256_hex(expected_sha256)
        || sha256_hex(manifest_json.as_bytes()) != expected_sha256
    {
        return Err(
            "intégrité du paquet du catalogue compromise : empreinte SHA-256 invalide".to_string(),
        );
    }
    let manifest: ExtensionManifest = serde_json::from_str(manifest_json)
        .map_err(|e| format!("manifeste du catalogue invalide : {e}"))?;
    manifest.validate()?;
    validate_publisher(publisher)?;
    Ok(CatalogItem {
        manifest,
        category,
        publisher: publisher.to_string(),
        sha256: expected_sha256.to_string(),
    })
}

/// Retourne la liste complète des paquets du catalogue intégré après vérification SHA-256
/// et validation globale.
pub fn builtin_catalog() -> Result<Vec<CatalogItem>, String> {
    let mut items = Vec::with_capacity(RAW_ENTRIES.len());
    for raw in RAW_ENTRIES {
        let item =
            verify_catalog_entry(raw.manifest_json, raw.sha256, raw.category, raw.publisher)?;
        if item.manifest.id != raw.id {
            return Err(format!(
                "incohérence du catalogue intégré : identifiant « {} » différent de « {} »",
                item.manifest.id, raw.id
            ));
        }
        items.push(item);
    }
    validate_catalog(&items)?;
    Ok(items)
}

/// Retrouve l'entrée `id` dans le catalogue vérifié, contrôle que son empreinte correspond
/// à `expected_sha256` et revérifie intégralement le paquet brut embarqué.
pub fn verify_catalog_item(id: &str, expected_sha256: &str) -> Result<CatalogItem, String> {
    let catalog = builtin_catalog()?;
    let found = catalog
        .iter()
        .find(|item| item.manifest.id == id)
        .ok_or_else(|| format!("paquet « {id} » introuvable dans le catalogue intégré"))?;
    if !is_valid_sha256_hex(expected_sha256) || found.sha256 != expected_sha256 {
        return Err(
            "intégrité du paquet du catalogue compromise : empreinte SHA-256 invalide".to_string(),
        );
    }
    let raw = RAW_ENTRIES
        .iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("paquet brut « {id} » introuvable dans le catalogue intégré"))?;
    verify_catalog_entry(
        raw.manifest_json,
        expected_sha256,
        raw.category,
        raw.publisher,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use imagine_core::{AccentColor, ThemeMode};

    #[test]
    fn builtin_catalog_verifies_all_six_offline_entries() {
        let items = builtin_catalog().expect("le catalogue intégré doit être valide");
        assert_eq!(items.len(), 6);

        let expected_ids = [
            "imagine-theme-midnight",
            "imagine-theme-clair-bleu",
            "imagine-search-wikipedia",
            "imagine-search-mdn",
            "imagine-search-crates",
            "imagine-focus-wikipedia",
        ];
        let actual_ids: Vec<&str> = items.iter().map(|i| i.manifest.id.as_str()).collect();
        assert_eq!(actual_ids, expected_ids);

        for (item, raw) in items.iter().zip(RAW_ENTRIES.iter()) {
            assert_eq!(item.sha256, sha256_hex(raw.manifest_json.as_bytes()));
            assert!(is_valid_sha256_hex(&item.sha256));
            assert!(item.manifest.validate().is_ok());
            assert!(!item.manifest.description.is_empty());
            assert_eq!(item.manifest.version, "1.0.0");
            assert_eq!(item.publisher, "Imagine");
        }

        // Vérifie les caractéristiques propres de chaque entrée
        assert_eq!(items[0].category, CatalogCategory::Appearance);
        assert_eq!(items[0].manifest.theme, Some(ThemeMode::Dark));
        assert_eq!(items[0].manifest.accent, Some(AccentColor::Purple));

        assert_eq!(items[1].category, CatalogCategory::Appearance);
        assert_eq!(items[1].manifest.theme, Some(ThemeMode::Light));
        assert_eq!(items[1].manifest.accent, Some(AccentColor::Blue));

        assert_eq!(items[2].category, CatalogCategory::Search);
        assert_eq!(
            items[2]
                .manifest
                .search
                .as_ref()
                .map(|s| s.keyword.as_str()),
            Some("wk")
        );
        assert_eq!(items[3].category, CatalogCategory::Search);
        assert_eq!(
            items[3]
                .manifest
                .search
                .as_ref()
                .map(|s| s.keyword.as_str()),
            Some("mdn")
        );
        assert_eq!(items[4].category, CatalogCategory::Search);
        assert_eq!(
            items[4]
                .manifest
                .search
                .as_ref()
                .map(|s| s.keyword.as_str()),
            Some("cr")
        );

        assert_eq!(items[5].category, CatalogCategory::Focus);
        assert_eq!(items[5].manifest.hide.len(), 2);
        assert_eq!(items[5].manifest.hide[0].origin, "https://fr.wikipedia.org");
        assert_eq!(items[5].manifest.hide[1].origin, "https://en.wikipedia.org");
    }

    #[test]
    fn verify_catalog_entry_rejects_tampered_bytes_malformed_sha_invalid_or_oversized_manifest() {
        let raw = &RAW_ENTRIES[0];
        assert!(
            verify_catalog_entry(raw.manifest_json, raw.sha256, raw.category, raw.publisher)
                .is_ok()
        );

        // Octet modifié -> empreinte SHA-256 cassée
        let tampered = raw.manifest_json.replacen("1.0.0", "1.0.1", 1);
        let err =
            verify_catalog_entry(&tampered, raw.sha256, raw.category, raw.publisher).unwrap_err();
        assert!(
            err.contains("intégrité du paquet du catalogue compromise") && err.contains("SHA-256"),
            "{err}"
        );

        // SHA-256 mal formé (majuscules, trop court, non-hex)
        for bad_sha in [
            "",
            "abc",
            &raw.sha256.to_ascii_uppercase(),
            &format!("{}g", &raw.sha256[..63]),
        ] {
            let err = verify_catalog_entry(raw.manifest_json, bad_sha, raw.category, raw.publisher)
                .unwrap_err();
            assert!(err.contains("SHA-256"), "{bad_sha:?} -> {err}");
        }

        // JSON syntaxiquement invalide (avec son propre SHA-256 recalculé)
        let broken_json = r#"{"id":"imagine-theme-midnight","name":}"#;
        let broken_sha = sha256_hex(broken_json.as_bytes());
        assert!(
            verify_catalog_entry(broken_json, &broken_sha, raw.category, raw.publisher).is_err()
        );

        // Manifeste sémantiquement invalide (extension vide, avec son propre SHA-256)
        let empty_ext = r#"{"id":"ext-vide","name":"Vide","version":"1.0.0"}"#;
        let empty_sha = sha256_hex(empty_ext.as_bytes());
        assert!(verify_catalog_entry(empty_ext, &empty_sha, raw.category, raw.publisher).is_err());

        // Éditeur invalide
        assert!(verify_catalog_entry(raw.manifest_json, raw.sha256, raw.category, "   ").is_err());

        // Manifeste trop volumineux (> MAX_MANIFEST_BYTES)
        let oversized = " ".repeat((MAX_MANIFEST_BYTES as usize) + 1);
        let oversized_sha = sha256_hex(oversized.as_bytes());
        let err = verify_catalog_entry(&oversized, &oversized_sha, raw.category, raw.publisher)
            .unwrap_err();
        assert!(err.contains("volumineux"), "{err}");
    }

    #[test]
    fn verify_catalog_item_checks_id_and_expected_sha256() {
        let items = builtin_catalog().unwrap();
        for entry in &items {
            let verified = verify_catalog_item(&entry.manifest.id, &entry.sha256).unwrap();
            assert_eq!(&verified, entry);
        }

        // ID inconnu
        let err = verify_catalog_item("extension-inconnue", &items[0].sha256).unwrap_err();
        assert!(err.contains("introuvable"), "{err}");

        // SHA-256 erroné (empreinte d'une autre entrée)
        let err = verify_catalog_item(&items[0].manifest.id, &items[1].sha256).unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");

        // SHA-256 mal formé
        let err = verify_catalog_item(&items[0].manifest.id, "invalide").unwrap_err();
        assert!(err.contains("SHA-256"), "{err}");
    }
}
