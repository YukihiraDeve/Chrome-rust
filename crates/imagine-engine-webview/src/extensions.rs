//! Masquage par site demandé par les extensions installées.
//!
//! Aucune feuille n'est enregistrée de façon permanente : chaque application est un script
//! évalué sur le document courant, qui remplace ou retire une feuille de style gérée. Le document
//! ne reçoit que l'origine courante et les sélecteurs qui la concernent, jamais la liste des
//! extensions ni des autres sites.

use imagine_core::extensions::{validate_installation, InstalledExtension};

/// Clé (symbole global) sous laquelle le document garde la feuille gérée, sans passer par un `id`.
const STATE_KEY: &str = "imagine.extensions.hide";

/// Origine canonique `https://hôte` (sans port, chemin ni identifiants) d'une URL de document.
/// Retourne `None` hors HTTPS, pour un hôte non DNS (IP, schéma interne) ou un port explicite.
pub fn exact_https_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let url::Host::Domain(host) = url.host()? else {
        return None;
    };
    if host.is_empty() || host.ends_with('.') {
        return None;
    }
    Some(format!("https://{host}"))
}

/// Sélecteurs des règles activées dont l'origine est exactement `origin`, triés et sans doublon.
///
/// La validation est celle du cœur (`validate_installation`) : forme `#id`/`.classe` ASCII de 64
/// caractères au plus, une règle par origine et par extension, 32 sélecteurs par règle, 20
/// extensions. Un profil refusé n'émet rien (le stockage ne peut pas en fournir un) ; un profil
/// accepté émet tous ses sélecteurs, sans troncature : au plus 20 × 32 par origine.
pub fn hide_selectors_for(items: &[InstalledExtension], origin: &str) -> Vec<String> {
    if validate_installation(items).is_err() {
        return Vec::new();
    }
    let mut out: Vec<String> = items
        .iter()
        .filter(|item| item.enabled)
        .flat_map(|item| item.manifest.hide.iter())
        .filter(|rule| rule.origin == origin)
        .flat_map(|rule| rule.selectors.iter())
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

const DROP_FN: &str = r#"const drop = () => {
        let st;
        try { st = document[key]; } catch (_) {}
        if (!st) return;
        try {
            if (st.sheet) document.adoptedStyleSheets = Array.from(document.adoptedStyleSheets).filter(s => s !== st.sheet);
        } catch (_) {}
        try { if (st.el && st.el.isConnected) st.el.remove(); } catch (_) {}
        try { delete document[key]; } catch (_) {}
    };"#;

/// Script qui (re)pose la feuille masquant `selectors` si le document est bien de `origin`.
/// Le script retire toujours l'ancienne feuille d'abord : le résultat est idempotent.
pub fn build_hide_script(origin: &str, selectors: &[String]) -> String {
    let css = format!("{}{{display:none !important}}", selectors.join(","));
    format!(
        r#"(() => {{
    const key = Symbol.for({key});
    {DROP_FN}
    drop();
    if (location.origin !== {origin}) return;
    const css = {css};
    const keep = (value) => Object.defineProperty(document, key, {{ value, configurable: true }});
    try {{
        if (typeof CSSStyleSheet === 'function' && 'adoptedStyleSheets' in document) {{
            const sheet = new CSSStyleSheet();
            sheet.replaceSync(css);
            document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
            keep({{ sheet }});
            return;
        }}
    }} catch (_) {{}}
    const root = document.head || document.documentElement;
    if (!root) return;
    const el = document.createElement('style');
    el.textContent = css;
    root.append(el);
    keep({{ el }});
}})();"#,
        key = js_string(STATE_KEY),
        origin = js_string(origin),
        css = js_string(&css),
    )
}

/// Script qui retire la feuille gérée, sans toucher à aucun élément du site.
pub fn build_clear_script() -> String {
    format!(
        "(() => {{\n    const key = Symbol.for({key});\n    {DROP_FN}\n    drop();\n}})();",
        key = js_string(STATE_KEY),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use imagine_core::extensions::{ExtensionManifest, HideRule};

    fn ext(id: &str, enabled: bool, origin: &str, selectors: &[&str]) -> InstalledExtension {
        InstalledExtension {
            manifest: ExtensionManifest {
                id: id.into(),
                name: id.into(),
                version: "1.0.0".into(),
                description: String::new(),
                theme: None,
                accent: None,
                search: None,
                hide: vec![HideRule {
                    origin: origin.into(),
                    selectors: selectors.iter().map(|s| (*s).to_string()).collect(),
                }],
            },
            enabled,
            catalog_sha256: None,
        }
    }

    const YT: &str = "https://www.youtube.com";

    #[test]
    fn origin_is_exact_https_only() {
        for url in [
            "https://www.youtube.com/watch?v=1",
            "https://www.youtube.com",
            "https://www.youtube.com:443/x",
        ] {
            assert_eq!(exact_https_origin(url).as_deref(), Some(YT), "{url}");
        }
        for url in [
            "http://www.youtube.com/",
            "https://www.youtube.com:8443/",
            "https://www.youtube.com.evil.example/",
            "https://www.youtube.com@evil.example/",
            "https://evil.example/https://www.youtube.com",
            "https://www.youtube.com./",
            "https://127.0.0.1/",
            "https://[::1]/",
            "about:blank",
            "imagine://extensions",
            "file:///tmp/x.html",
            "",
        ] {
            assert_ne!(exact_https_origin(url).as_deref(), Some(YT), "{url}");
        }
        assert_eq!(
            exact_https_origin("https://youtube.com/").as_deref(),
            Some("https://youtube.com")
        );
        assert_ne!(
            exact_https_origin("https://youtube.com/"),
            exact_https_origin("https://www.youtube.com/")
        );
        assert!(exact_https_origin("https://127.0.0.1/").is_none());
        assert!(exact_https_origin("https://www.youtube.com:8443/").is_none());
    }

    fn ident(prefix: char, len: usize) -> String {
        format!("{prefix}{}", "a".repeat(len - 1))
    }

    #[test]
    fn selectors_follow_exact_origin_and_enabled_state() {
        let items = [
            ext("ext-a", true, YT, &["#related", ".ad"]),
            ext("ext-b", true, YT, &[".ad", "#chat"]),
            ext("ext-c", false, YT, &["#disabled"]),
            ext("ext-d", true, "https://m.youtube.com", &["#mobile"]),
            ext(
                "ext-e",
                true,
                "https://www.youtube.com.evil.example",
                &["#evil"],
            ),
        ];
        assert!(validate_installation(&items).is_ok());
        assert_eq!(hide_selectors_for(&items, YT), ["#chat", "#related", ".ad"]);
        assert_eq!(
            hide_selectors_for(&items, "https://m.youtube.com"),
            ["#mobile"]
        );
        assert!(hide_selectors_for(&items, "https://www.youtube.com.evil.example.fr").is_empty());
        assert!(hide_selectors_for(&items[2..3], YT).is_empty());
        assert!(hide_selectors_for(&[], YT).is_empty());
    }

    #[test]
    fn rejected_profiles_emit_nothing_for_the_right_reason() {
        let valid = ext("ext-ok", true, YT, &["#fine"]);
        assert!(validate_installation(std::slice::from_ref(&valid)).is_ok());

        let cases: [(InstalledExtension, &str); 6] = [
            (
                ext("ext-bad", true, YT, &["#ok", "body{display:none}"]),
                "sélecteur invalide",
            ),
            (
                ext("ext-bad", true, YT, &["#ok", "a b"]),
                "sélecteur invalide",
            ),
            (
                ext("ext-bad", true, YT, &[&ident('#', 65)]),
                "sélecteur invalide",
            ),
            (
                ext("ext-wild", true, "https://*.youtube.com", &["#x"]),
                "origine invalide",
            ),
            (
                ext("ext-path", true, "https://www.youtube.com/watch", &["#x"]),
                "origine invalide",
            ),
            (ext("x", true, YT, &["#x"]), "identifiant invalide"),
        ];
        for (bad, reason) in cases {
            let items = [valid.clone(), bad.clone()];
            let err = validate_installation(&items).unwrap_err();
            assert!(err.contains(reason), "{err}");
            // Le profil entier est refusé : aucun CSS libre ne passe, pas même le manifeste valide.
            assert!(hide_selectors_for(&items, YT).is_empty(), "{err}");
            assert!(
                hide_selectors_for(&items, &bad.manifest.hide[0].origin).is_empty(),
                "{err}"
            );
        }
        // Identifiant en double : refusé pour ce motif précis.
        let dup = [valid.clone(), valid];
        assert!(validate_installation(&dup)
            .unwrap_err()
            .contains("plusieurs fois"));
        assert!(hide_selectors_for(&dup, YT).is_empty());
    }

    #[test]
    fn accepted_profile_emits_every_selector_without_truncation() {
        // Profil au maximum du cœur : 20 extensions x 32 sélecteurs distincts pour une origine.
        let items: Vec<_> = (0..20)
            .map(|e| {
                let selectors: Vec<String> = (0..32).map(|s| format!(".s{e:02}-{s:02}")).collect();
                let refs: Vec<&str> = selectors.iter().map(String::as_str).collect();
                ext(&format!("ext-{e:02}"), true, YT, &refs)
            })
            .collect();
        assert!(validate_installation(&items).is_ok());
        let out = hide_selectors_for(&items, YT);
        assert_eq!(out.len(), 640);
        assert!(out.len() > 256);
        assert!(out.windows(2).all(|w| w[0] < w[1]), "trié et sans doublon");
        assert_eq!(out.first().map(String::as_str), Some(".s00-00"));
        assert_eq!(out.last().map(String::as_str), Some(".s19-31"));

        // Frontière : 256 puis 257 sélecteurs (un de plus que l'ancienne troncature).
        for count in [256usize, 257] {
            let part: Vec<InstalledExtension> = items
                .iter()
                .cloned()
                .scan(0usize, |left, mut item| {
                    if *left >= count {
                        return None;
                    }
                    let take = (count - *left).min(32);
                    item.manifest.hide[0].selectors.truncate(take);
                    *left += take;
                    Some(item)
                })
                .collect();
            assert!(validate_installation(&part).is_ok());
            assert_eq!(hide_selectors_for(&part, YT).len(), count);
        }
    }

    #[test]
    fn selector_length_boundary_is_the_core_one() {
        // 64 caractères au total, préfixe inclus : accepté ; 65 : profil refusé.
        let at_limit = [ext("ext-max", true, YT, &[&ident('.', 64)])];
        assert_eq!(hide_selectors_for(&at_limit, YT), [ident('.', 64)]);
        let over = [ext("ext-over", true, YT, &[&ident('.', 65)])];
        assert!(hide_selectors_for(&over, YT).is_empty());
    }

    #[test]
    fn hide_script_is_scoped_idempotent_and_ipc_free() {
        let sel = vec!["#related".to_string(), ".ad".to_string()];
        let script = build_hide_script(YT, &sel);
        assert_eq!(script, build_hide_script(YT, &sel));
        assert!(script.contains(r##""#related,.ad{display:none !important}""##));
        assert!(script.contains(r#"location.origin !== "https://www.youtube.com""#));
        assert!(script.contains("drop();"));
        for forbidden in [
            "ipc",
            "postMessage",
            "getElementById",
            "querySelector",
            "fetch(",
            "XMLHttpRequest",
            "id =",
        ] {
            assert!(!script.contains(forbidden), "{forbidden}");
        }
        // Rien d'autre que l'origine courante : ni extension ni autre site.
        assert!(!script.contains("evil") && !script.contains("youtube-zen"));
    }

    #[test]
    fn clear_script_removes_only_the_managed_sheet() {
        let script = build_clear_script();
        assert!(script.contains("drop();"));
        assert!(!script.contains("createElement") && !script.contains("replaceSync"));
        assert!(!script.contains("getElementById") && !script.contains("querySelector"));
        assert!(script.contains("Symbol.for(\"imagine.extensions.hide\")"));
    }
}
