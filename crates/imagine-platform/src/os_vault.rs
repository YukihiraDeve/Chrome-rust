//! Coffre d'identifiants du système (Trousseau macOS / Gestionnaire d'identifiants Windows)
//! et sélecteur de fichiers natif. Aucune dépendance supplémentaire : `security`,
//! `osascript` et `powershell` sont lancés en sous-processus, Windows utilise `windows-sys`.
//! Les mots de passe ne sont jamais journalisés.

use std::{collections::HashSet, path::PathBuf};

use imagine_core::password_site::PasswordSite;

/// Nom lisible du coffre du système.
pub fn os_vault_name() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "Trousseau macOS"
    }
    #[cfg(target_os = "windows")]
    {
        "Gestionnaire d'identifiants Windows"
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        "Trousseau système"
    }
}

/// Extrait l'hôte propre d'une origine/URL : `https://GitHub.com:443/login` → `github.com`.
pub fn extract_host(origin: &str) -> String {
    PasswordSite::parse(origin).map_or_else(String::new, |site| site.host().to_owned())
}

/// Décode une chaîne hexadécimale (sans préfixe) en octets.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    let h = hex.as_bytes();
    if h.is_empty() || !h.len().is_multiple_of(2) {
        return None;
    }
    h.chunks(2)
        .map(|p| {
            let s = std::str::from_utf8(p).ok()?;
            u8::from_str_radix(s, 16).ok()
        })
        .collect()
}

/// Valeur d'un attribut `security` : `"texte"` ou `0xHEX  "texte"`.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn parse_security_value(v: &str) -> Option<String> {
    let v = v.trim();
    if let Some(hex) = v.strip_prefix("0x") {
        let hex: String = hex.chars().take_while(char::is_ascii_hexdigit).collect();
        let bytes = decode_hex(&hex)?;
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    let inner = v.strip_prefix('"')?;
    let end = inner.rfind('"')?;
    Some(inner[..end].to_string())
}

/// Parse la sortie de `security find-internet-password -g` :
/// `stdout` contient `"acct"<blob>="user"`, `stderr` contient `password: "secret"`
/// ou `password: 0x<hex>`. Renvoie `(username, password)`.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
pub fn parse_security_output(stdout: &str, stderr: &str) -> Option<(String, String)> {
    let user = stdout.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("\"acct\"<blob>=")?;
        if rest.starts_with("<NULL>") {
            return None;
        }
        parse_security_value(rest)
    })?;
    let pass = stderr
        .lines()
        .find_map(|l| parse_security_value(l.trim().strip_prefix("password:")?))?;
    Some((user, pass))
}

/// Enregistre un identifiant dans le coffre du système.
pub fn os_vault_save(origin: &str, username: &str, password: &str) -> Result<(), String> {
    let host = extract_host(origin);
    if host.is_empty() {
        return Err("Origine invalide".into());
    }
    save_impl(&host, username, password)
}

/// Identifiants `(utilisateur, mot de passe)` enregistrés pour l'hôte exact et les hôtes liés.
pub fn os_vault_lookup(origin: &str) -> Result<Vec<(String, String)>, String> {
    let Some(site) = PasswordSite::parse(origin) else {
        return Ok(Vec::new());
    };
    lookup_related(&site, lookup_impl, saved_hosts)
}

fn lookup_related(
    site: &PasswordSite,
    mut lookup: impl FnMut(&str) -> Result<Vec<(String, String)>, String>,
    saved_hosts: impl FnOnce() -> Vec<String>,
) -> Result<Vec<(String, String)>, String> {
    let mut queried_hosts = HashSet::new();
    let mut credentials = Vec::new();
    let mut query = |host: String| -> Result<(), String> {
        if queried_hosts.insert(host.clone()) {
            for entry in lookup(&host)? {
                if !credentials.contains(&entry) {
                    credentials.push(entry);
                }
            }
        }
        Ok(())
    };

    for host in site.related_hosts() {
        query(host)?;
    }
    if matches!(site.domain(), Some("google.com" | "gmail.com")) {
        for host in ["accounts.google.com", "mail.google.com", "www.google.com"] {
            query(host.to_owned())?;
        }
    }
    if site.domain().is_some() {
        for host in saved_hosts() {
            if !host.contains(['/', '?', '#', '@', ':'])
                && PasswordSite::parse(&host).is_some_and(|candidate| site.matches(&candidate))
            {
                query(host)?;
            }
        }
    }
    Ok(credentials)
}

/// Tous les identifiants Imagine `(origine, utilisateur, mot de passe)`.
/// Vide sur macOS (recherche à la demande via [`os_vault_lookup`]).
pub fn os_vault_list_all() -> Result<Vec<(String, String, String)>, String> {
    list_all_impl()
}

// ───────────────────────── macOS ─────────────────────────

#[cfg(target_os = "macos")]
const SECURITY: &str = "/usr/bin/security";

#[cfg(target_os = "macos")]
fn save_impl(host: &str, username: &str, password: &str) -> Result<(), String> {
    let out = std::process::Command::new(SECURITY)
        .args([
            "add-internet-password",
            "-a",
            username,
            "-s",
            host,
            "-r",
            "htps",
            "-l",
            &format!("Imagine ({host})"),
            "-w",
            password,
            "-U",
        ])
        .output()
        .map_err(|e| format!("security: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(target_os = "macos")]
fn lookup_impl(host: &str) -> Result<Vec<(String, String)>, String> {
    let out = std::process::Command::new(SECURITY)
        .args(["find-internet-password", "-s", host, "-g"])
        .output()
        .map_err(|e| format!("security: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() || stderr.contains("could not be found") {
        return Ok(Vec::new());
    }
    Ok(parse_security_output(&stdout, &stderr)
        .into_iter()
        .collect())
}

#[cfg(target_os = "macos")]
fn saved_hosts() -> Vec<String> {
    // Sans -d, security liste les métadonnées sans demander les mots de passe.
    std::process::Command::new(SECURITY)
        .arg("dump-keychain")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or_else(Vec::new, |out| {
            keychain_hosts(&String::from_utf8_lossy(&out.stdout))
        })
}

#[cfg(any(test, target_os = "macos"))]
fn keychain_hosts(dump: &str) -> Vec<String> {
    let mut is_internet_password = false;
    dump.lines()
        .filter_map(|line| {
            let line = line.trim();
            if let Some(class) = line.strip_prefix("class: ") {
                is_internet_password = class == "\"inet\"";
            }
            if is_internet_password {
                parse_security_value(line.strip_prefix("\"srvr\"<blob>=")?)
            } else {
                None
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn list_all_impl() -> Result<Vec<(String, String, String)>, String> {
    Ok(Vec::new())
}

// ───────────────────────── Windows ─────────────────────────

#[cfg(target_os = "windows")]
mod win {
    use windows_sys::Win32::Security::Credentials::{
        CredEnumerateW, CredFree, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
        CRED_TYPE_GENERIC,
    };

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Lit une chaîne UTF-16 nul-terminée.
    ///
    /// # Safety
    /// `p` doit être nul ou pointer vers une chaîne UTF-16 nul-terminée valide.
    unsafe fn read_wstr(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0;
        while *p.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }

    pub fn save(host: &str, username: &str, password: &str) -> Result<(), String> {
        let mut target = wide(&format!("Imagine:{host}|{username}"));
        let mut user = wide(username);
        let mut blob: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let blob_size = u32::try_from(blob.len()).map_err(|_| "Mot de passe trop long")?;
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: target.as_mut_ptr(),
            CredentialBlobSize: blob_size,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: user.as_mut_ptr(),
            ..Default::default()
        };
        // SAFETY: `cred` référence des tampons vivants jusqu'à la fin de l'appel.
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(format!(
                "CredWriteW a échoué ({})",
                std::io::Error::last_os_error()
            ))
        }
    }

    fn for_each_credential(filter: &str, mut visit: impl FnMut(&CREDENTIALW)) {
        let filter = wide(filter);
        let mut count: u32 = 0;
        let mut creds: *mut *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: pointeurs de sortie valides ; `filter` est nul-terminé.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut creds) };
        if ok == 0 || creds.is_null() {
            return;
        }
        for i in 0..count as usize {
            // SAFETY: `creds` contient `count` pointeurs valides jusqu'à `CredFree`.
            if let Some(credential) = unsafe { (*creds.add(i)).as_ref() } {
                visit(credential);
            }
        }
        // SAFETY: `creds` vient de `CredEnumerateW`.
        unsafe { CredFree(creds.cast()) };
    }

    /// Énumère `(TargetName, UserName, mot de passe)` pour un filtre donné.
    pub fn enumerate(filter: &str) -> Vec<(String, String, String)> {
        let mut result = Vec::new();
        for_each_credential(filter, |c| {
            // SAFETY: les champs référencent des données détenues par `CredEnumerateW`.
            let (target, user, pass) = unsafe {
                let target = read_wstr(c.TargetName);
                let user = read_wstr(c.UserName);
                let pass = if c.CredentialBlob.is_null() || c.CredentialBlobSize < 2 {
                    String::new()
                } else {
                    let bytes =
                        std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                    let units: Vec<u16> = bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&b| u16::from_le_bytes(b))
                        .collect();
                    String::from_utf16_lossy(&units)
                };
                (target, user, pass)
            };
            result.push((target, user, pass));
        });
        result
    }

    pub fn saved_hosts() -> Vec<String> {
        let mut hosts = Vec::new();
        for_each_credential("Imagine:*", |credential| {
            // SAFETY: les champs référencent des données détenues par `CredEnumerateW`.
            let target = unsafe { read_wstr(credential.TargetName) };
            if let Some((host, _)) = target
                .strip_prefix("Imagine:")
                .and_then(|target| target.split_once('|'))
            {
                hosts.push(host.to_owned());
            }
        });
        hosts
    }
}

#[cfg(target_os = "windows")]
use win::saved_hosts;

#[cfg(target_os = "windows")]
fn save_impl(host: &str, username: &str, password: &str) -> Result<(), String> {
    win::save(host, username, password)
}

#[cfg(target_os = "windows")]
fn lookup_impl(host: &str) -> Result<Vec<(String, String)>, String> {
    Ok(win::enumerate(&format!("Imagine:{host}|*"))
        .into_iter()
        .map(|(_, u, p)| (u, p))
        .collect())
}

#[cfg(target_os = "windows")]
fn list_all_impl() -> Result<Vec<(String, String, String)>, String> {
    Ok(win::enumerate("Imagine:*")
        .into_iter()
        .filter_map(|(target, user, pass)| {
            let rest = target.strip_prefix("Imagine:")?;
            let host = rest.split('|').next()?;
            Some((format!("https://{host}"), user, pass))
        })
        .collect())
}

// ───────────────────────── Autres OS ─────────────────────────

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn save_impl(_host: &str, _username: &str, _password: &str) -> Result<(), String> {
    Err("Non supporté sur cet OS".into())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn lookup_impl(_host: &str) -> Result<Vec<(String, String)>, String> {
    Ok(Vec::new())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn saved_hosts() -> Vec<String> {
    Vec::new()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn list_all_impl() -> Result<Vec<(String, String, String)>, String> {
    Ok(Vec::new())
}

// ───────────────────────── Sélecteur de fichiers ─────────────────────────

/// Extensions nettoyées (alphanumériques uniquement, sans point).
#[cfg_attr(
    not(any(test, target_os = "macos", target_os = "windows")),
    allow(dead_code)
)]
fn clean_extensions(extensions: &[&str]) -> Vec<String> {
    extensions
        .iter()
        .map(|e| {
            e.trim_start_matches(['*', '.'])
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect::<String>()
        })
        .filter(|e| !e.is_empty())
        .collect()
}

/// Script AppleScript du sélecteur de fichiers.
#[cfg_attr(not(any(test, target_os = "macos")), allow(dead_code))]
fn applescript_for(title: &str, extensions: &[&str]) -> String {
    let title = title.replace('\\', "\\\\").replace('"', "\\\"");
    let exts = clean_extensions(extensions);
    let of_type = if exts.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = exts.iter().map(|e| format!("\"{e}\"")).collect();
        format!(" of type {{{}}}", list.join(", "))
    };
    format!("POSIX path of (choose file with prompt \"{title}\"{of_type})")
}

/// Script PowerShell du sélecteur de fichiers.
#[cfg_attr(not(any(test, target_os = "windows")), allow(dead_code))]
fn powershell_for(title: &str, extensions: &[&str]) -> String {
    let title = title.replace('\'', "''");
    let exts = clean_extensions(extensions);
    let filter = if exts.is_empty() {
        "Tous les fichiers|*.*".to_string()
    } else {
        let pats: Vec<String> = exts.iter().map(|e| format!("*.{e}")).collect();
        format!("Fichiers|{}|Tous les fichiers|*.*", pats.join(";"))
    };
    format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         $d = New-Object System.Windows.Forms.OpenFileDialog; \
         $d.Title = '{title}'; $d.Filter = '{filter}'; \
         if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
         [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
         [Console]::Out.Write($d.FileName) }}"
    )
}

/// Ouvre le sélecteur de fichiers natif ; `None` si annulé ou non supporté.
/// Bloque le thread appelant : à lancer hors de la boucle d'événements.
pub fn pick_file_dialog(title: &str, extensions: &[&str]) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", &applescript_for(title, extensions)])
            .output()
            .ok()?;
        path_from_output(&out)
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let out = std::process::Command::new("powershell")
            .args([
                "-NoProfile",
                "-Sta",
                "-Command",
                &powershell_for(title, extensions),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        path_from_output(&out)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (title, extensions);
        None
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn path_from_output(out: &std::process::Output) -> Option<PathBuf> {
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let s = s.trim();
    (!s.is_empty()).then(|| PathBuf::from(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_host() {
        assert_eq!(extract_host("https://github.com/login"), "github.com");
        assert_eq!(
            extract_host("HTTP://Example.COM:8080/a?b=c#d"),
            "example.com"
        );
        assert_eq!(extract_host("example.org"), "example.org");
        assert_eq!(
            extract_host("https://user:pw@sub.Site.io:443"),
            "sub.site.io"
        );
        assert_eq!(extract_host("http://[::1]:3000/x"), "::1");
        assert_eq!(extract_host("https://Gmail.com./"), "gmail.com");
        assert_eq!(extract_host("https://evil-google.com\\@google.com"), "");
        assert_eq!(extract_host(""), "");
    }

    #[test]
    fn resolves_google_aliases_and_deduplicates_credentials() {
        let site = PasswordSite::parse("https://mail.google.com/inbox").unwrap();
        let mut queries = Vec::new();
        let credentials = lookup_related(
            &site,
            |host| {
                queries.push(host.to_owned());
                let entry = match host {
                    "mail.google.com" | "gmail.com" => Some(("alice", "mail-pw")),
                    "accounts.google.com" => Some(("alice", "account-pw")),
                    "workspace.google.com" => Some(("bob", "workspace-pw")),
                    _ => None,
                };
                Ok(entry
                    .into_iter()
                    .map(|(user, pass)| (user.into(), pass.into()))
                    .collect())
            },
            || {
                [
                    "workspace.google.com",
                    "mail.google.com",
                    "evil-google.com",
                    "google.com.evil-google.com",
                ]
                .map(str::to_owned)
                .to_vec()
            },
        )
        .unwrap();
        assert_eq!(
            queries,
            [
                "mail.google.com",
                "google.com",
                "gmail.com",
                "accounts.google.com",
                "www.google.com",
                "workspace.google.com"
            ]
        );
        assert_eq!(
            credentials,
            [
                ("alice".into(), "mail-pw".into()),
                ("alice".into(), "account-pw".into()),
                ("bob".into(), "workspace-pw".into())
            ]
        );
    }

    #[test]
    fn unrelated_vault_hosts_never_trigger_google_lookups() {
        let site = PasswordSite::parse("https://evil-google.com").unwrap();
        let credentials = lookup_related(
            &site,
            |host| {
                assert_eq!(host, "evil-google.com");
                Ok(Vec::new())
            },
            || {
                ["gmail.com", "mail.google.com", "accounts.google.com"]
                    .map(str::to_owned)
                    .to_vec()
            },
        )
        .unwrap();
        assert!(credentials.is_empty());
    }

    #[test]
    fn parses_only_internet_password_server_attributes() {
        let dump = "keychain: \"/tmp/example.keychain-db\"\nclass: \"inet\"\nattributes:\n    \"acct\"<blob>=\"alice\"\n    \"srvr\"<blob>=\"accounts.example.com\"\nclass: \"genp\"\nattributes:\n    \"srvr\"<blob>=\"ignored.example.com\"\nclass: \"inet\"\nattributes:\n    \"srvr\"<blob>=0x746573742e6f7267  \"test.org\"\n";
        assert_eq!(keychain_hosts(dump), ["accounts.example.com", "test.org"]);
    }

    #[test]
    fn parses_quoted_output() {
        let out = "keychain: \"/x/login.keychain-db\"\n    \"acct\"<blob>=\"alice@x.com\"\n    \"srvr\"<blob>=\"github.com\"\n";
        let err = "password: \"s3cr\"et\"\n";
        assert_eq!(
            parse_security_output(out, err),
            Some(("alice@x.com".into(), "s3cr\"et".into()))
        );
    }

    #[test]
    fn parses_hex_output() {
        let out = "    \"acct\"<blob>=\"bob\"\n";
        let err = "password: 0x68C3A9  \"h\\303\\251\"\n";
        assert_eq!(
            parse_security_output(out, err),
            Some(("bob".into(), "hé".into()))
        );
    }

    #[test]
    fn parses_empty_or_not_found() {
        assert_eq!(parse_security_output("", ""), None);
        assert_eq!(
            parse_security_output(
                "",
                "security: SecKeychainSearchCopyNext: The specified item could not be found in the keychain.\n"
            ),
            None
        );
        assert_eq!(
            parse_security_output("\"acct\"<blob>=<NULL>\n", "password: \"x\"\n"),
            None
        );
    }

    #[test]
    fn vault_name_and_stubs() {
        assert!(!os_vault_name().is_empty());
        assert!(os_vault_save("", "u", "p").is_err());
        assert_eq!(os_vault_lookup("").unwrap(), Vec::new());
    }

    #[test]
    fn dialog_scripts() {
        assert!(applescript_for("T", &["imagine-ext"]).contains(r#"of type {"imagine-ext"}"#));
        assert!(powershell_for("T", &["imagine-ext"]).contains("Fichiers|*.imagine-ext|"));
        let filters = &["imagine-ext", "json"];
        assert!(applescript_for("T", filters).contains(r#"of type {"imagine-ext", "json"}"#));
        let picker = powershell_for("T", filters);
        assert!(picker.contains("Fichiers|*.imagine-ext;*.json|"));
        assert!(picker.contains("UTF8Encoding"));
        assert_eq!(
            applescript_for("Choisir \"x\"\\", &["png", ".jpg", "*.t$t"]),
            "POSIX path of (choose file with prompt \"Choisir \\\"x\\\"\\\\\" of type {\"png\", \"jpg\", \"tt\"})"
        );
        assert_eq!(
            applescript_for("T", &[]),
            "POSIX path of (choose file with prompt \"T\")"
        );
        let ps = powershell_for("l'a", &["png", "jpg"]);
        assert!(ps.contains("'l''a'"));
        assert!(ps.contains("Fichiers|*.png;*.jpg|Tous les fichiers|*.*"));
    }
}
