use crate::types::{InternalPage, SearchEngineId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputIntent {
    Internal(InternalPage),
    DirectUrl(String),
    Search { query: String, url: String },
}

fn is_local_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || parse_ipv4(host).is_some()
}

fn parse_ipv4(s: &str) -> Option<[u8; 4]> {
    let mut out = [0u8; 4];
    let mut n = 0;
    for part in s.split('.') {
        if n >= 4 || part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out[n] = part.parse().ok()?;
        n += 1;
    }
    (n == 4).then_some(out)
}

/// Sépare `host[:port]` du reste (chemin, requête, fragment).
fn split_authority(s: &str) -> (&str, &str) {
    let end = s.find(['/', '?', '#']).unwrap_or(s.len());
    s.split_at(end)
}

fn looks_like_host(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    if is_local_host(host) {
        return true;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && labels
            .iter()
            .all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-') && l.chars().all(|c| c.is_alphanumeric() || c == '-'))
}

pub fn classify_input(raw: &str) -> InputIntent {
    classify_input_with_engine(raw, SearchEngineId::Google)
}

pub fn classify_input_with_engine(raw: &str, engine: SearchEngineId) -> InputIntent {
    let s = raw.trim();
    if let Some(p) = InternalPage::from_url(s) {
        return InputIntent::Internal(p);
    }
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("file://") || lower.starts_with("about:") {
        return InputIntent::DirectUrl(s.to_string());
    }
    if !s.is_empty() && !s.contains(char::is_whitespace) {
        let (authority, _) = split_authority(s);
        let host = match authority.rsplit_once(':') {
            Some((h, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => h,
            Some(_) => "",
            None => authority,
        };
        if looks_like_host(host) {
            let scheme = if is_local_host(host) { "http" } else { "https" };
            return InputIntent::DirectUrl(format!("{scheme}://{s}"));
        }
    }
    InputIntent::Search {
        query: s.to_string(),
        url: engine.search_url(s),
    }
}

/// Monogramme (1–2 lettres) pour un onglet.
pub fn extract_monogram(url: &str, title: &str) -> String {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("imagine://") {
        return "Im".to_string();
    }
    let rest = lower.split_once("://").map(|(_, r)| r).unwrap_or(&lower);
    let (authority, _) = split_authority(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    let host = host.strip_prefix("www.").unwrap_or(host);
    let from_host = host.chars().find(|c| c.is_alphanumeric());
    let c = from_host.or_else(|| title.chars().find(|c| c.is_alphanumeric()));
    match c {
        Some(c) => c.to_uppercase().collect(),
        None => "?".to_string(),
    }
}

/// Origine (`scheme://host[:port]`) d'une URL http(s) ; `None` sinon.
pub fn extract_origin(url: &str) -> Option<String> {
    let s = url.trim();
    let (scheme, rest) = s.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let (authority, _) = split_authority(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let bare = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    if bare.is_empty() || bare.contains(char::is_whitespace) {
        return None;
    }
    Some(format!("{scheme}://{}", host.to_ascii_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn direct(s: &str) -> InputIntent {
        InputIntent::DirectUrl(s.to_string())
    }

    #[test]
    fn internal_pages() {
        assert_eq!(classify_input("imagine://newtab"), InputIntent::Internal(InternalPage::NewTab));
        assert_eq!(classify_input(" imagine://memory "), InputIntent::Internal(InternalPage::Memory));
        assert_eq!(classify_input("imagine://settings"), InputIntent::Internal(InternalPage::Settings));
    }

    #[test]
    fn explicit_schemes() {
        assert_eq!(classify_input("https://a.com/x"), direct("https://a.com/x"));
        assert_eq!(classify_input("http://a.com"), direct("http://a.com"));
        assert_eq!(classify_input("file:///tmp/a.html"), direct("file:///tmp/a.html"));
        assert_eq!(classify_input("about:blank"), direct("about:blank"));
    }

    #[test]
    fn bare_domains() {
        assert_eq!(classify_input("google.com"), direct("https://google.com"));
        assert_eq!(classify_input("doc.rust-lang.org/book"), direct("https://doc.rust-lang.org/book"));
        assert_eq!(classify_input("x.com"), direct("https://x.com"));
        assert_eq!(classify_input("threejs.org/examples"), direct("https://threejs.org/examples"));
    }

    #[test]
    fn local_hosts() {
        assert_eq!(classify_input("localhost"), direct("http://localhost"));
        assert_eq!(classify_input("localhost:3000"), direct("http://localhost:3000"));
        assert_eq!(classify_input("127.0.0.1:8080"), direct("http://127.0.0.1:8080"));
    }

    #[test]
    fn searches() {
        assert_eq!(
            classify_input("rust lang"),
            InputIntent::Search { query: "rust lang".into(), url: "https://www.google.com/search?q=rust+lang".into() }
        );
        match classify_input("café & thé") {
            InputIntent::Search { url, .. } => assert_eq!(url, "https://www.google.com/search?q=caf%C3%A9+%26+th%C3%A9"),
            _ => panic!(),
        }
        assert!(matches!(classify_input("rust"), InputIntent::Search { .. }));
        assert!(matches!(classify_input("bonjour.le monde"), InputIntent::Search { .. }));
        assert!(matches!(classify_input(""), InputIntent::Search { .. }));
    }

    #[test]
    fn searches_use_the_selected_engine() {
        for (engine, base) in SearchEngineId::ALL.into_iter().zip([
            "https://www.google.com/search?q=",
            "https://www.bing.com/search?q=",
            "https://duckduckgo.com/?q=",
            "https://www.qwant.com/?q=",
            "https://www.ecosia.org/search?q=",
        ]) {
            assert_eq!(
                classify_input_with_engine(" café & thé+ ", engine),
                InputIntent::Search {
                    query: "café & thé+".into(),
                    url: format!("{base}caf%C3%A9+%26+th%C3%A9%2B"),
                },
            );
            assert_eq!(
                classify_input_with_engine("rust-lang.org", engine),
                direct("https://rust-lang.org"),
            );
            assert_eq!(
                classify_input_with_engine("imagine://favoris", engine),
                InputIntent::Internal(InternalPage::Bookmarks),
            );
        }
    }

    #[test]
    fn origins() {
        assert_eq!(extract_origin("https://github.com/login?next=/"), Some("https://github.com".into()));
        assert_eq!(extract_origin("http://Localhost:3000/a"), Some("http://localhost:3000".into()));
        assert_eq!(extract_origin("https://user@a.com/x"), Some("https://a.com".into()));
        assert_eq!(extract_origin("imagine://newtab"), None);
        assert_eq!(extract_origin("about:blank"), None);
        assert_eq!(extract_origin("https://"), None);
        assert_eq!(extract_origin("nope"), None);
    }

    #[test]
    fn monograms() {
        assert_eq!(extract_monogram("https://www.google.com", ""), "G");
        assert_eq!(extract_monogram("https://github.com", ""), "G");
        assert_eq!(extract_monogram("https://www.youtube.com/watch", ""), "Y");
        assert_eq!(extract_monogram("imagine://newtab", ""), "Im");
        assert_eq!(extract_monogram("about:blank", "Titre"), "A");
        assert_eq!(extract_monogram("", "zèbre"), "Z");
    }
}
