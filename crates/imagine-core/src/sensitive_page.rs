//! Détection locale des pages sensibles (paiement, banque, administration, services publics,
//! identité / connexion / validation).
//!
//! L'analyse porte uniquement sur l'URL : hôte et sous-domaines, segments de route (y compris
//! les routes SPA placées dans le fragment `#/…`), marqueurs de requête significatifs. Aucun
//! accès réseau, aucune journalisation, aucune dépendance au-delà de `url`. Les comparaisons
//! se font sur des mots entiers (jamais sur de simples sous-chaînes) pour limiter les faux
//! positifs ; en cas de doute, on préfère protéger (une page protégée reste seulement vivante).

use url::Url;

/// Au-delà, l'URL n'est pas analysée : borne de coût, pas un critère de sensibilité.
const MAX_URL_LEN: usize = 8192;
const MAX_SEGMENTS: usize = 48;
const MAX_QUERY_PAIRS: usize = 96;
/// Un segment de plus de ce nombre de mots est un slug d'article, pas une route applicative.
const MAX_SLUG_TOKENS: usize = 4;

/// Domaines (et leurs sous-domaines) dont toutes les pages sont sensibles.
const SENSITIVE_DOMAINS: &[&str] = &[
    // Paiement
    "paypal.com",
    "paypal.me",
    "stripe.com",
    "adyen.com",
    "worldpay.com",
    "mollie.com",
    "klarna.com",
    "wise.com",
    "revolut.com",
    "lydia-app.com",
    "payplug.com",
    "sumup.com",
    "checkout.com",
    "braintreegateway.com",
    "authorize.net",
    "2checkout.com",
    "gocardless.com",
    "alipay.com",
    // Banques
    "boursorama.com",
    "boursobank.com",
    "credit-agricole.fr",
    "creditagricole.fr",
    "bnpparibas",
    "bnpparibas.net",
    "societegenerale.fr",
    "labanquepostale.fr",
    "caisse-epargne.fr",
    "creditmutuel.fr",
    "cic.fr",
    "lcl.fr",
    "hellobank.fr",
    "bforbank.com",
    "fortuneo.fr",
    "ing.fr",
    "n26.com",
    "qonto.com",
    "shine.fr",
    "monabanq.com",
    "banquepopulaire.fr",
    "hsbc.fr",
    "hsbc.com",
    "chase.com",
    "bankofamerica.com",
    "wellsfargo.com",
    "citi.com",
    "capitalone.com",
    "americanexpress.com",
    "barclays.co.uk",
    "lloydsbank.com",
    "natwest.com",
    // Services publics et organismes sociaux
    "service-public.fr",
    "gouvernement.fr",
    "justice.fr",
    "ameli.fr",
    "caf.fr",
    "msa.fr",
    "urssaf.fr",
    "francetravail.fr",
    "pole-emploi.fr",
    "lassuranceretraite.fr",
    "info-retraite.fr",
    "canada.ca",
    "gc.ca",
    // Identité, SSO, coffres, signature
    "okta.com",
    "auth0.com",
    "onelogin.com",
    "duosecurity.com",
    "1password.com",
    "bitwarden.com",
    "lastpass.com",
    "dashlane.com",
    "docusign.com",
    "docusign.net",
    "yousign.com",
    "yousign.app",
    "id.me",
];

/// Libellés de sous-domaine sensibles (en plus de la liste des segments ci-dessous).
const SENSITIVE_HOST_LABELS: &[&str] = &[
    "id", "pay", "bank", "banque", "ebank", "wallet", "idp", "iam", "auth", "appleid",
];

/// Segments entiers (mots joints par `-`, sans accents ni casse) qui désignent une route
/// sensible. Servent aussi aux libellés de sous-domaine et aux valeurs de paramètres de route.
const SENSITIVE_SEGMENTS: &[&str] = &[
    // Paiement, facturation, banque
    "checkout",
    "pay",
    "payer",
    "billing",
    "facturation",
    "invoice",
    "invoices",
    "facture",
    "factures",
    "wallet",
    "cashier",
    "cart",
    "panier",
    "basket",
    "order",
    "orders",
    "commande",
    "commandes",
    "purchase",
    "transfer",
    "virement",
    "virements",
    "iban",
    "rib",
    "bank",
    "banque",
    "mabanque",
    "comptes",
    "3ds",
    "3dsecure",
    "3d-secure",
    "acs",
    "bank-transfer",
    // Administration technique
    "administration",
    "administrator",
    "administrateur",
    "backoffice",
    "back-office",
    "cpanel",
    "phpmyadmin",
    "adminer",
    "superadmin",
    "sysadmin",
    // Gouvernance, démarches, services publics
    "governance",
    "gouvernance",
    "impots",
    "impot",
    "tax",
    "taxes",
    "tva",
    "douane",
    "douanes",
    "customs",
    "immigration",
    "visa",
    "visas",
    "passport",
    "passeport",
    "demarche",
    "demarches",
    "teleservice",
    "teleservices",
    "eservices",
    "e-services",
    "declaration",
    "declarations",
    "etat-civil",
    "prefecture",
    "securite-sociale",
    "social-security",
    "cpam",
    "caf",
    "chomage",
    "unemployment",
    "allocations",
    "carte-identite",
    "identity-card",
    // Identité, connexion, validation
    "log-in",
    "logon",
    "sign-on",
    "inscription",
    "register",
    "registration",
    "connexion",
    "identification",
    "identify",
    "authenticate",
    "auth",
    "authn",
    "authorize",
    "authorise",
    "authorization",
    "openid",
    "oidc",
    "saml",
    "idp",
    "identity",
    "identite",
    "verify",
    "verification",
    "verif",
    "validate",
    "validation",
    "valider",
    "confirm",
    "confirmation",
    "totp",
    "two-factor",
    "two-step",
    "2-step",
    "passwords",
    "mot-de-passe",
    "mot-de-passe-oublie",
    "mot-de-passe-perdu",
    "motdepasse",
    "mdp",
    "account",
    "accounts",
    "compte",
    "mon-compte",
    "my-account",
    "mon-espace",
    "espace-client",
    "espace-personnel",
    "espace-perso",
    "mes-demarches",
    "mes-comptes",
    "franceconnect",
];

/// Mots forts : suffisent à eux seuls dans un segment court (`/sign-in`, `/ServiceLogin`,
/// `/wp-admin`, `/reset-password`). Les formes soudées (`signin`) sont aussi testées sur deux
/// mots consécutifs (`sign` + `in`).
const STRONG_TOKENS: &[&str] = &[
    "checkout",
    "payment",
    "payments",
    "paiement",
    "paiements",
    "login",
    "logon",
    "signin",
    "signup",
    "signon",
    "password",
    "passwd",
    "otp",
    "mfa",
    "2fa",
    "kyc",
    "admin",
    "authentication",
    "authentification",
    "banking",
    "ebanking",
    "oauth",
    "oauth2",
    "sso",
    "moncompte",
    "myaccount",
    "monespace",
    "espaceclient",
];

/// Premiers segments de contenu éditorial : un article « Login » ou « Checkout » n'est pas une
/// route applicative.
const CONTENT_SECTIONS: &[&str] = &[
    "wiki",
    "blog",
    "blogs",
    "news",
    "actualites",
    "actualite",
    "article",
    "articles",
    "docs",
    "doc",
    "documentation",
    "help",
    "aide",
    "faq",
    "tutorial",
    "tutorials",
    "guide",
    "guides",
    "learn",
    "press",
    "presse",
    "forum",
    "forums",
    "questions",
    "reference",
    "man",
];

/// Clés de requête qui, à elles seules, désignent un flux sensible.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "otp",
    "totp",
    "2fa",
    "mfa",
    "sso",
    "saml",
    "samlrequest",
    "samlresponse",
    "saml_request",
    "saml_response",
    "client_secret",
    "id_token",
    "access_token",
    "refresh_token",
    "payment_intent",
    "payment_intent_client_secret",
    "setup_intent",
    "payment_method",
    "checkout_session",
    "checkout_session_id",
    "checkout_id",
    "checkoutid",
    "payment_id",
    "paymentid",
    "login_hint",
    "login_challenge",
    "login",
    "signin",
    "logon",
    "checkout",
    "payment",
    "paiement",
    "reset_token",
    "verification_code",
    "confirmation_token",
];

/// Clés de requête dont la valeur désigne une route (`?route=checkout/checkout`, `?view=login`).
const ROUTE_QUERY_KEYS: &[&str] = &[
    "action",
    "do",
    "step",
    "view",
    "page",
    "p",
    "route",
    "mode",
    "task",
    "controller",
    "module",
    "m",
    "a",
    "act",
    "section",
    "tab",
    "screen",
    "op",
    "cmd",
    "fc",
    "stage",
];

/// Vrai si l'URL commence par un schéma `http:` / `https:` (insensible à la casse), sans analyse
/// complète : sert à rester prudent pour les URL trop longues pour être examinées.
fn has_http_scheme(url: &str) -> bool {
    let head = url.as_bytes().get(..6).unwrap_or(url.as_bytes());
    head.iter()
        .position(|&b| b == b':')
        .is_some_and(|i| matches!(&head[..i], s if s.eq_ignore_ascii_case(b"http") || s.eq_ignore_ascii_case(b"https")))
}

/// Vrai si l'URL (http/https) désigne une page à ne jamais décharger automatiquement.
///
/// Au-delà de `MAX_URL_LEN` octets, l'analyse est abandonnée (coût borné) et toute URL HTTP(S)
/// est protégée par prudence : un long jeton peut accompagner un paiement ou une administration.
pub fn is_sensitive_url(url: &str) -> bool {
    let url = url.trim();
    if url.len() > MAX_URL_LEN {
        return has_http_scheme(url);
    }
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if parsed.host_str().is_some_and(host_is_sensitive) {
        return true;
    }
    if path_is_sensitive(parsed.path()) {
        return true;
    }
    let pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .take(MAX_QUERY_PAIRS)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query_is_sensitive(&pairs) || parsed.fragment().is_some_and(fragment_is_sensitive)
}

fn fragment_is_sensitive(fragment: &str) -> bool {
    let route = fragment.strip_prefix('!').unwrap_or(fragment);
    if route.starts_with('/') || route.starts_with('?') {
        // Route SPA (`#/checkout`, `#!/login?x=1`).
        let (path, query) = route.split_once('?').unwrap_or((route, ""));
        return path_is_sensitive(path) || query_is_sensitive(&parse_pairs(query));
    }
    if route.contains('=') {
        // Réponse OAuth implicite (`#access_token=…&state=…`).
        return query_is_sensitive(&parse_pairs(route));
    }
    false
}

fn parse_pairs(query: &str) -> Vec<(String, String)> {
    url::form_urlencoded::parse(query.as_bytes())
        .take(MAX_QUERY_PAIRS)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

fn host_is_sensitive(host: &str) -> bool {
    let host = host.trim_end_matches('.');
    if host.is_empty()
        || host.contains(':')
        || host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
    {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let n = labels.len();
    let tld = labels[n - 1];
    if matches!(tld, "gov" | "mil") {
        return true;
    }
    // Administrations : gouv.fr, gov.uk, gob.mx, gouv.qc.ca, x.go.jp…
    if labels[..n - 1]
        .iter()
        .any(|l| matches!(*l, "gov" | "gouv" | "gob" | "govt"))
    {
        return true;
    }
    if n >= 3 && tld.len() == 2 && labels[1..n - 1].iter().any(|l| matches!(*l, "gv" | "go")) {
        return true;
    }
    if SENSITIVE_DOMAINS
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    {
        return true;
    }
    // Sous-domaines : on exclut le domaine enregistrable (`login.com` n'est pas `login.x.com`).
    let reg = if n >= 3
        && matches!(
            labels[n - 2],
            "co" | "com" | "org" | "net" | "ac" | "edu" | "or" | "ne"
        ) {
        3
    } else {
        2
    };
    labels[..n.saturating_sub(reg)]
        .iter()
        .any(|l| SENSITIVE_HOST_LABELS.contains(l) || segment_is_sensitive(l))
}

fn path_is_sensitive(path: &str) -> bool {
    let segments: Vec<String> = path
        .split(['/', ';'])
        .filter(|s| !s.is_empty())
        .take(MAX_SEGMENTS)
        .map(decode_percent)
        .collect();
    let mut rest = segments.as_slice();
    if rest.first().is_some_and(|s| is_locale(s)) {
        rest = &rest[1..];
    }
    if let Some(first) = rest.first() {
        let key = fold(first).to_ascii_lowercase();
        if CONTENT_SECTIONS.contains(&key.as_str()) {
            return false;
        }
    }
    rest.iter().any(|s| segment_is_sensitive(s))
}

fn query_is_sensitive(pairs: &[(String, String)]) -> bool {
    let has = |name: &str| pairs.iter().any(|(k, _)| normalize_key(k) == name);
    if has("client_id") && has("response_type") || has("code") && has("state") {
        return true;
    }
    pairs.iter().any(|(k, v)| {
        let key = normalize_key(k);
        SENSITIVE_QUERY_KEYS.contains(&key.as_str())
            || (ROUTE_QUERY_KEYS.contains(&key.as_str()) && v.split('/').any(segment_is_sensitive))
    })
}

fn normalize_key(key: &str) -> String {
    key.trim().to_ascii_lowercase().replace('-', "_")
}

/// Vrai pour `fr`, `en`, `pt-BR`, `en_us`.
fn is_locale(s: &str) -> bool {
    let b = s.as_bytes();
    match b.len() {
        2 => b.iter().all(u8::is_ascii_alphabetic),
        5 => {
            b[..2].iter().all(u8::is_ascii_alphabetic)
                && (b[2] == b'-' || b[2] == b'_')
                && b[3..].iter().all(u8::is_ascii_alphabetic)
        }
        _ => false,
    }
}

fn segment_is_sensitive(segment: &str) -> bool {
    let tokens = tokenize(strip_extension(segment));
    if tokens.is_empty() {
        return false;
    }
    if SENSITIVE_SEGMENTS.contains(&tokens.join("-").as_str()) {
        return true;
    }
    if tokens.len() > MAX_SLUG_TOKENS {
        return false;
    }
    (0..tokens.len()).any(|i| {
        STRONG_TOKENS.contains(&tokens[i].as_str())
            || tokens.get(i + 1).is_some_and(|next| {
                STRONG_TOKENS.contains(&format!("{}{next}", tokens[i]).as_str())
            })
    })
}

fn strip_extension(segment: &str) -> &str {
    match segment.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => segment,
    }
}

/// Mots en minuscules sans accents, séparés par toute ponctuation et par les frontières
/// camelCase (`ServiceLogin` → `service`, `login`).
fn tokenize(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for c in fold(segment).chars() {
        if !c.is_ascii_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if c.is_ascii_uppercase() && prev_lower && !current.is_empty() {
            tokens.push(std::mem::take(&mut current));
        }
        prev_lower = c.is_ascii_lowercase();
        current.push(c.to_ascii_lowercase());
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Retire les accents usuels (français et européens) en conservant la casse.
fn fold(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ä' | 'ã' => 'a',
            'À' | 'Á' | 'Â' | 'Ä' | 'Ã' => 'A',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'È' | 'É' | 'Ê' | 'Ë' => 'E',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'Ì' | 'Í' | 'Î' | 'Ï' => 'I',
            'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o',
            'Ò' | 'Ó' | 'Ô' | 'Ö' | 'Õ' => 'O',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'Ù' | 'Ú' | 'Û' | 'Ü' => 'U',
            'ç' => 'c',
            'Ç' => 'C',
            'ñ' => 'n',
            'Ñ' => 'N',
            other => other,
        })
        .collect()
}

fn decode_percent(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{is_sensitive_url as s, MAX_URL_LEN};

    #[test]
    fn payment_and_banking() {
        for url in [
            "https://site.test/#/checkout",
            "https://site.test/#!/checkout?step=2",
            "https://shop.test/checkout",
            "https://shop.test/Checkout.php?cart=1",
            "https://shop.test/fr/paiement",
            "https://shop.test/cart/payment-method",
            "https://shop.test/index.php?route=checkout/checkout",
            "https://shop.test/?page=checkout",
            "https://shop.test/?controller=order&step=3",
            "https://shop.test/pay?payment_intent=pi_1",
            "https://checkout.shop.test/",
            "https://pay.shop.test/",
            "https://www.paypal.com/myaccount/summary",
            "https://monespace.banque.test/ebanking",
            "https://ebanking.bank.test/",
            "https://www.boursorama.com/",
            "https://mabanque.bnpparibas/",
            "https://client.credit-agricole.fr/",
            "https://dashboard.stripe.com/",
            "https://bank.test/virements/nouveau",
        ] {
            assert!(s(url), "{url}");
        }
    }

    #[test]
    fn administration_and_governance() {
        for url in [
            "https://site.test/admin",
            "https://site.test/en/Admin/Users",
            "https://site.test/wp-admin/options.php",
            "https://site.test/administration/",
            "https://site.test/backoffice",
            "https://admin.site.test/",
            "https://site.test/#/admin/users",
            "https://site.test/governance/votes",
            "https://site.test/fr/gouvernance",
            "https://site.test/phpmyadmin/index.php",
        ] {
            assert!(s(url), "{url}");
        }
    }

    #[test]
    fn public_services_france_and_abroad() {
        for url in [
            "https://demarches.gouv.fr",
            "https://www.service-public.fr/particuliers/vosdroits/F1",
            "https://www.ameli.fr/assure",
            "https://ants.gouv.fr/",
            "https://www.irs.gov/",
            "https://www.gov.uk/government/organisations",
            "https://www.service.gov.uk/",
            "https://www.canada.ca/en.html",
            "https://www.gouv.qc.ca/",
            "https://sede.agenciatributaria.gob.es/",
            "https://www.e-gov.go.jp/",
            "https://www.army.mil/",
            "https://site.test/impots/declaration",
            "https://site.test/#/demarches",
            "https://site.test/passport/renewal",
        ] {
            assert!(s(url), "{url}");
        }
    }

    #[test]
    fn identity_login_and_validation() {
        for url in [
            "https://github.com/login",
            "https://site.test/Account/Login",
            "https://site.test/sign-in",
            "https://site.test/signin",
            "https://site.test/log_in.html",
            "https://accounts.google.com/ServiceLogin?continue=x",
            "https://login.microsoftonline.com/common/oauth2/authorize",
            "https://site.test/connexion",
            "https://site.test/mon-compte/commandes",
            "https://site.test/espace-client",
            "https://site.test/mot-de-passe-oublie",
            "https://site.test/reset-password?x=1",
            "https://site.test/verify",
            "https://site.test/validation",
            "https://site.test/2fa",
            "https://site.test/auth/callback",
            "https://site.test/#/login",
            "https://site.test/#/fr/connexion",
            "https://site.test/app#!/signin",
            "https://site.test/?action=login",
            "https://site.test/?view=login&option=com_users",
            "https://site.test/#access_token=abc&state=xyz",
            "https://site.test/cb?code=abc&state=xyz",
            "https://idp.test/authorize?client_id=1&response_type=code",
            "https://site.test/x?otp=123456",
            "https://id.site.test/",
            "https://appleid.apple.com/",
        ] {
            assert!(s(url), "{url}");
        }
    }

    #[test]
    fn ordinary_pages_and_false_positives() {
        for url in [
            "https://example.com",
            "https://example.com/",
            "https://site.test/#/catalog",
            "https://site.test/#about",
            "https://site.test/#login",
            "https://www.google.com/search?q=checkout+login+banque",
            "https://en.wikipedia.org/wiki/Login",
            "https://fr.wikipedia.org/wiki/Paiement",
            "https://news.test/blog/how-to-reset-your-password-in-five-minutes",
            "https://site.test/blog/login",
            "https://site.test/docs/checkout/api",
            "https://stackoverflow.com/questions/1/how-do-i-login",
            "https://site.test/check-out-our-new-products",
            "https://site.test/pay-per-view-guide",
            "https://site.test/compte-rendu-reunion",
            "https://site.test/administrative-history",
            "https://site.test/idea/identity-of-a-brand-story-2024",
            "https://site.test/?page=2",
            "https://site.test/?q=admin",
            "https://github.com/rust-lang/rust/issues/1",
            "https://login.com/",
            "https://pay.com/",
            "https://idea.example.com/",
            "https://gouvernails.example.com/",
            "https://government-watch.example.com/",
            "https://example.com/en/products/signal-boost",
            "https://127.0.0.1:8080/dashboard",
            "http://192.168.1.10/",
            "about:blank",
            "imagine://home",
            "file:///tmp/login",
            "not a url",
            "",
        ] {
            assert!(!s(url), "{url}");
        }
    }

    #[test]
    fn long_urls_are_bounded() {
        let long = format!("https://site.test/{}", "a/".repeat(10_000));
        assert!(long.len() > MAX_URL_LEN);
        // Au-delà de la borne : prudence pour HTTP(S), autres schémas inchangés.
        assert!(s(&long));
        assert!(s(&format!("  HTTPS://site.test/{}", "a/".repeat(10_000))));
        assert!(s(&format!("HtTp://site.test/{}", "a".repeat(MAX_URL_LEN))));
        for other in [
            "file:///tmp/",
            "imagine://x/",
            "data:text/plain,",
            "javascript:",
        ] {
            assert!(
                !s(&format!("{other}{}", "a".repeat(MAX_URL_LEN))),
                "{other}"
            );
        }
        assert!(!s(&"a".repeat(MAX_URL_LEN + 1)));
        assert!(!s(&format!("ftp://site.test/{}", "a".repeat(MAX_URL_LEN))));
    }

    #[test]
    fn long_urls_on_sensitive_routes_stay_protected() {
        let token = "t".repeat(MAX_URL_LEN);
        assert!(s(&format!("https://shop.test/checkout?token={token}")));
        assert!(s(&format!(
            "https://www.impots.gouv.fr/accueil?jeton={token}"
        )));
        // Juste sous la borne : analyse complète toujours effective.
        let pad = "p".repeat(MAX_URL_LEN - 60);
        let under = format!("https://shop.test/checkout?x={pad}");
        assert!(under.len() <= MAX_URL_LEN && s(&under));
        let ordinary = format!("https://site.test/blog?x={pad}");
        assert!(ordinary.len() <= MAX_URL_LEN && !s(&ordinary));
    }
}
