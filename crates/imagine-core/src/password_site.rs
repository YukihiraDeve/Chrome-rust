//! Règles de rapprochement des sites pour les coffres de mots de passe.

use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::LazyLock;

use url::{Host, Url};

const GOOGLE: &[&str] = &["google.com", "gmail.com"];
const MICROSOFT: &[&str] = &["live.com", "outlook.com", "microsoftonline.com"];
const APPLE: &[&str] = &["apple.com", "icloud.com"];

pub struct PasswordSite {
    host: String,
    domain: Option<String>,
}

impl PasswordSite {
    /// Accepte une URL HTTP(S) ou un hôte, éventuellement suivi d'un port et d'un chemin.
    pub fn parse(origin_or_url: &str) -> Option<Self> {
        let input = origin_or_url.trim();
        if input.contains('\\') || input.contains(char::is_control) {
            return None;
        }
        if let Ok(ip) = input.parse::<IpAddr>() {
            return Some(Self {
                host: ip.to_string(),
                domain: None,
            });
        }
        let (scheme, rest) = input
            .split_once("://")
            .filter(|(scheme, _)| !scheme.contains(['/', '?', '#']))
            .unwrap_or(("https", input));
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        let authority = rest.split(['/', '?', '#']).next()?;
        if authority.is_empty() || authority.contains(char::is_whitespace) {
            return None;
        }
        let url = Url::parse(&format!("{scheme}://{rest}")).ok()?;
        let host = match url.host()? {
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
            Host::Domain(domain) => {
                let host = domain.strip_suffix('.').unwrap_or(domain);
                if host.split('.').any(|label| {
                    label.is_empty()
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                }) {
                    return None;
                }
                host.to_owned()
            }
        };
        let domain = registrable_domain(&host).map(str::to_owned);
        Some(Self { host, domain })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn domain(&self) -> Option<&str> {
        self.domain.as_deref()
    }

    pub fn related_hosts(&self) -> Vec<String> {
        let mut hosts = vec![self.host.clone()];
        if let Some(domain) = self.domain() {
            hosts.extend(
                std::iter::once(domain)
                    .chain(
                        domain_aliases(domain)
                            .iter()
                            .copied()
                            .filter(|alias| *alias != domain),
                    )
                    .filter(|host| *host != self.host)
                    .map(str::to_owned),
            );
        }
        hosts
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.host == other.host
            || self
                .domain()
                .zip(other.domain())
                .is_some_and(|(a, b)| a == b || domain_aliases(a).contains(&b))
    }
}

fn domain_aliases(domain: &str) -> &'static [&'static str] {
    match domain {
        "google.com" | "gmail.com" => GOOGLE,
        "live.com" | "outlook.com" | "microsoftonline.com" => MICROSOFT,
        "apple.com" | "icloud.com" => APPLE,
        _ => &[],
    }
}

#[derive(Default)]
struct SuffixRules {
    exact: HashSet<String>,
    wildcard: HashSet<String>,
    exception: HashSet<String>,
}

// La section PRIVATE protège aussi les domaines de locataires, par exemple sous github.io.
static SUFFIX_RULES: LazyLock<SuffixRules> = LazyLock::new(|| {
    let mut rules = SuffixRules::default();
    for rule in include_str!("public_suffix_list.dat")
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|rule| !rule.starts_with("//"))
    {
        let (name, set) = if let Some(name) = rule.strip_prefix('!') {
            (name, &mut rules.exception)
        } else if let Some(name) = rule.strip_prefix("*.") {
            (name, &mut rules.wildcard)
        } else {
            (rule, &mut rules.exact)
        };
        if let Ok(Host::Domain(domain)) = Host::parse(name) {
            set.insert(domain);
        }
    }
    rules
});

fn registrable_domain(host: &str) -> Option<&str> {
    if host == "localhost" || host.ends_with(".localhost") || host.parse::<IpAddr>().is_ok() {
        return None;
    }

    // On visite les suffixes du plus long au plus court. Une exception prime sur les autres règles.
    let mut suffix = host;
    let mut parent = None;
    let mut grandparent = None;
    let mut best = None;
    loop {
        if SUFFIX_RULES.exception.contains(suffix) {
            return Some(suffix);
        }
        if parent.is_some() && SUFFIX_RULES.wildcard.contains(suffix) {
            best.get_or_insert(grandparent);
        }
        if SUFFIX_RULES.exact.contains(suffix) {
            best.get_or_insert(parent);
        }
        let Some((_, rest)) = suffix.split_once('.') else {
            return best.unwrap_or(parent);
        };
        grandparent = parent;
        parent = Some(suffix);
        suffix = rest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domains_follow_public_and_private_suffix_rules() {
        for (host, expected) in [
            ("a.example.com.au", Some("example.com.au")),
            ("a.example.co.jp", Some("example.co.jp")),
            ("a.example.org.uk", Some("example.org.uk")),
            ("a.project.github.io", Some("project.github.io")),
            ("github.io", None),
            ("a.b.ck", Some("a.b.ck")),
            ("child.www.ck", Some("www.ck")),
            ("a.食狮.公司.cn", Some("xn--85x722f.xn--55qx5d.cn")),
            ("127.0.0.1", None),
            ("::1", None),
            ("dev.localhost", None),
        ] {
            assert_eq!(
                PasswordSite::parse(host).unwrap().domain(),
                expected,
                "{host}"
            );
        }
    }
}
