//! Vérification, téléchargement et remplacement de l’installation depuis les releases Imagine.

use std::{
    fmt::Write as _,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crossbeam_channel::{unbounded, Receiver, Sender};
use imagine_core::AvailableUpdate;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::http::{header, Response, StatusCode};
use url::Url;

pub const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/YukihiraDeve/Chrome-rust/releases/latest";
pub const MAX_DOWNLOAD_BYTES: u64 = 200 * 1024 * 1024;
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const RELEASE_TAG_URL: &str = "https://github.com/YukihiraDeve/Chrome-rust/releases/tag/";
const RELEASE_DOWNLOAD_PATH: &str = "/YukihiraDeve/Chrome-rust/releases/download/";
const API_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const BLOCK_SIZE: usize = 64 * 1024;
const STAGING_PREFIX: &str = "imagine-update-";
const STAGING_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    fn number(component: &str) -> Option<u64> {
        if component.is_empty()
            || (component.len() > 1 && component.starts_with('0'))
            || !component.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        component.parse().ok()
    }

    let mut components = raw.strip_prefix('v').unwrap_or(raw).split('.');
    let version = (
        number(components.next()?)?,
        number(components.next()?)?,
        number(components.next()?)?,
    );
    components.next().is_none().then_some(version)
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    parse_semver(current)
        .zip(parse_semver(candidate))
        .is_some_and(|(current, candidate)| candidate > current)
}

pub fn is_trusted_download_url(url: &str) -> bool {
    trusted_https_url(url, false).is_some_and(|url| {
        url.host_str() != Some("github.com") || url.path().starts_with(RELEASE_DOWNLOAD_PATH)
    })
}

fn trusted_https_url(url: &str, allow_api: bool) -> Option<Url> {
    let rest = url.strip_prefix("https://")?;
    if url
        .bytes()
        .any(|byte| byte.is_ascii_control() || matches!(byte, b' ' | b'@' | b'\\' | b'#'))
    {
        return None;
    }
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = authority.strip_suffix(":443").unwrap_or(authority);
    if !host
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
    {
        return None;
    }
    let host = host.to_ascii_lowercase();
    if !(matches!(
        host.as_str(),
        "github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
            | "github-releases.githubusercontent.com"
    ) || allow_api && host == "api.github.com")
    {
        return None;
    }

    // Contrôler le chemin brut avant toute normalisation des segments de l’URL.
    let path = rest[authority_end..].split('?').next().unwrap_or_default();
    let path = path.to_ascii_lowercase();
    if ["%2f", "%5c", "%25", "%00", "%40"]
        .iter()
        .any(|encoded| path.contains(encoded))
        || path
            .replace("%2e", ".")
            .split('/')
            .any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    Url::parse(url).ok()
}

pub fn parse_sha256_file(contents: &str, expected_filename: &str) -> Option<String> {
    fn is_digest(value: &str) -> bool {
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    let contents = contents.trim();
    if is_digest(contents) {
        return Some(contents.to_ascii_lowercase());
    }
    let mut matches = contents.lines().filter_map(|line| {
        let (hash, filename) = line.trim().split_once(char::is_whitespace)?;
        let filename = filename.trim_start();
        let filename = filename.strip_prefix('*').unwrap_or(filename);
        (is_digest(hash) && filename == expected_filename).then_some(hash)
    });
    let hash = matches.next()?;
    matches.next().is_none().then(|| hash.to_ascii_lowercase())
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    size: Option<u64>,
}

fn platform_asset(version: &str, os: &str, arch: &str) -> Result<String, String> {
    let suffix = match (os, arch) {
        ("macos", "aarch64") => "macos-arm64.dmg",
        ("windows", "x86_64") => "windows-x64.exe",
        _ => {
            return Err(format!(
                "Mise à jour automatique indisponible sur {os}/{arch}."
            ))
        }
    };
    Ok(format!("Imagine-{version}-{suffix}"))
}

pub fn parse_latest_release_for_platform(
    json: &str,
    current_version: &str,
    os: &str,
    arch: &str,
) -> Result<Option<AvailableUpdate>, String> {
    let release: GitHubRelease =
        serde_json::from_str(json).map_err(|e| format!("Publication GitHub invalide : {e}"))?;
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = release.tag_name;
    let candidate =
        parse_semver(&tag).ok_or_else(|| format!("Version publiée invalide : {tag}"))?;
    let current = parse_semver(current_version)
        .ok_or_else(|| format!("Version installée invalide : {current_version}"))?;
    if candidate <= current {
        return Ok(None);
    }

    let version = tag.strip_prefix('v').unwrap_or(&tag).to_owned();
    let asset_name = platform_asset(&version, os, arch)?;
    let checksum_name = format!("{asset_name}.sha256");
    let find_asset = |name| release.assets.iter().find(|asset| asset.name == name);
    let asset = find_asset(asset_name.as_str())
        .ok_or_else(|| format!("Fichier de mise à jour absent : {asset_name}"))?;
    let checksum = find_asset(checksum_name.as_str())
        .or_else(|| find_asset("SHA256SUMS.txt"))
        .ok_or_else(|| format!("Empreinte SHA-256 absente pour {asset_name}"))?;
    if ![asset, checksum]
        .iter()
        .all(|asset| is_trusted_download_url(&asset.browser_download_url))
    {
        return Err("URL de téléchargement GitHub non fiable.".into());
    }
    Ok(Some(AvailableUpdate {
        version,
        release_url: format!("{RELEASE_TAG_URL}{tag}"),
        tag,
        asset_name,
        download_url: asset.browser_download_url.clone(),
        checksum_url: checksum.browser_download_url.clone(),
        asset_size: asset.size,
    }))
}

#[cfg(any(target_os = "macos", test))]
pub fn macos_app_bundle_from_exe(exe: &Path) -> Option<PathBuf> {
    exe.file_name()?;
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && bundle.extension()? == "app")
        .then(|| bundle.to_path_buf())
}

pub struct StagedUpdate {
    pub version: String,
    pub staging_dir: PathBuf,
    pub payload_path: PathBuf,
}

pub enum UpdateEvent {
    CheckFinished {
        manual: bool,
        result: Result<Option<AvailableUpdate>, String>,
    },
    DownloadProgress {
        version: String,
        progress_pct: Option<u8>,
    },
    ReadyToApply(StagedUpdate),
    InstallFailed(String),
}

pub struct UpdateWorker {
    tx: Sender<UpdateEvent>,
    rx: Receiver<UpdateEvent>,
    busy: Arc<Mutex<bool>>,
}

impl UpdateWorker {
    pub fn new() -> Self {
        let (tx, rx) = unbounded();
        Self {
            tx,
            rx,
            busy: Arc::new(Mutex::new(false)),
        }
    }

    pub fn check_async(&mut self, manual: bool) {
        self.run_async(
            move |_| UpdateEvent::CheckFinished {
                manual,
                result: check_latest_release(),
            },
            move |error| UpdateEvent::CheckFinished {
                manual,
                result: Err(error),
            },
        );
    }

    pub fn download_and_stage_async(&mut self, update: AvailableUpdate) {
        self.run_async(
            move |tx| match download_and_stage(update, tx) {
                Ok(staged) => UpdateEvent::ReadyToApply(staged),
                Err(error) => UpdateEvent::InstallFailed(error),
            },
            UpdateEvent::InstallFailed,
        );
    }

    pub fn try_recv(&self) -> Option<UpdateEvent> {
        self.rx.try_recv().ok()
    }

    fn run_async(
        &mut self,
        run: impl FnOnce(&Sender<UpdateEvent>) -> UpdateEvent + Send + 'static,
        on_spawn_error: impl FnOnce(String) -> UpdateEvent,
    ) {
        {
            let mut busy = self.busy.lock().expect("état du worker de mise à jour");
            if *busy {
                return;
            }
            *busy = true;
        }

        let tx = self.tx.clone();
        let busy = Arc::clone(&self.busy);
        let spawn = thread::Builder::new()
            .name("imagine-updater".into())
            .spawn(move || {
                let event = run(&tx);
                // Publier la fin du travail et libérer le worker sous le même verrou.
                let mut busy = busy.lock().expect("état du worker de mise à jour");
                *busy = false;
                if let Err(error) = tx.send(event) {
                    if let UpdateEvent::ReadyToApply(staged) = error.0 {
                        drop(busy);
                        clean_staging(&staged.staging_dir);
                    }
                }
            });
        if let Err(error) = spawn {
            *self.busy.lock().expect("état du worker de mise à jour") = false;
            let _ = self.tx.send(on_spawn_error(format!(
                "Démarrage de la mise à jour impossible : {error}"
            )));
        }
    }
}

fn update_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .https_only(true)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .user_agent(concat!("Imagine/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn get_trusted(
    agent: &ureq::Agent,
    initial_url: &str,
    timeout: Option<Duration>,
    allow_api: bool,
) -> Result<Response<ureq::Body>, String> {
    let deadline = timeout.map(|timeout| Instant::now() + timeout);
    let mut url = initial_url.to_owned();
    for _ in 0..=5 {
        if trusted_https_url(&url, allow_api).is_none() {
            return Err("URL GitHub non fiable lors de la mise à jour.".into());
        }
        let remaining = deadline
            .map(|deadline| {
                deadline
                    .checked_duration_since(Instant::now())
                    .ok_or("Délai de téléchargement dépassé.")
            })
            .transpose()?;
        let response = agent
            .get(url.as_str())
            .header(header::ACCEPT_ENCODING, "identity")
            .config()
            .timeout_global(remaining)
            .build()
            .call()
            .map_err(|e| format!("Requête de mise à jour GitHub : {e}"))?;
        match response.status() {
            StatusCode::OK => return Ok(response),
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or_else(|| "Redirection GitHub invalide.".to_string())?;
                url = redirect_url(&url, location)
                    .ok_or_else(|| "Redirection GitHub non fiable.".to_string())?;
            }
            status => return Err(format!("Réponse GitHub inattendue : {status}")),
        }
    }
    Err("Trop de redirections GitHub.".into())
}

fn redirect_url(source: &str, location: &str) -> Option<String> {
    if location.starts_with("https://") {
        return Some(location.to_owned());
    }
    if location.starts_with('/') && !location.starts_with("//") {
        let origin = source.strip_prefix("https://")?.split(['/', '?']).next()?;
        return Some(format!("https://{origin}{location}"));
    }
    None
}

fn read_text(mut response: Response<ureq::Body>, limit: u64) -> Result<String, String> {
    let mut text = String::new();
    let count = response
        .body_mut()
        .as_reader()
        .take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| format!("Lecture de la réponse GitHub : {e}"))?;
    if count as u64 > limit {
        return Err("Réponse GitHub trop volumineuse.".into());
    }
    Ok(text)
}

fn check_latest_release() -> Result<Option<AvailableUpdate>, String> {
    let response = get_trusted(&update_agent(), LATEST_RELEASE_API, Some(API_TIMEOUT), true)?;
    let json = read_text(response, 2 * 1024 * 1024)?;
    parse_latest_release_for_platform(
        &json,
        CURRENT_VERSION,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

fn download_and_stage(
    update: AvailableUpdate,
    tx: &Sender<UpdateEvent>,
) -> Result<StagedUpdate, String> {
    let expected_asset = platform_asset(
        &update.version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    if update.version.starts_with('v')
        || !is_newer_version(CURRENT_VERSION, &update.version)
        || update.asset_name != expected_asset
    {
        return Err("Nom ou version du fichier de mise à jour invalide.".into());
    }
    if update
        .asset_size
        .is_some_and(|size| size > MAX_DOWNLOAD_BYTES)
    {
        return Err("Le fichier de mise à jour dépasse 200 Mio.".into());
    }

    #[cfg(target_os = "macos")]
    check_macos_installation(&installed_macos_bundle()?)?;
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().map_err(|e| format!("Localisation d’Imagine : {e}"))?;
        check_install_dir_writable(&exe)?;
    }

    let agent = update_agent();
    let checksums = read_text(
        get_trusted(&agent, &update.checksum_url, Some(API_TIMEOUT), false)?,
        64 * 1024,
    )?;
    let expected_hash = parse_sha256_file(&checksums, &update.asset_name)
        .ok_or_else(|| format!("Empreinte SHA-256 invalide pour {}.", update.asset_name))?;
    let staging_dir = make_staging_dir()?;
    let payload_path = staging_dir.join(&update.asset_name);
    let progress = |progress_pct| {
        let _ = tx.send(UpdateEvent::DownloadProgress {
            version: update.version.clone(),
            progress_pct,
        });
    };
    if let Err(error) = download_payload(&agent, &update, &payload_path, &expected_hash, progress) {
        clean_staging(&staging_dir);
        return Err(error);
    }

    Ok(StagedUpdate {
        version: update.version,
        staging_dir,
        payload_path,
    })
}

fn download_payload(
    agent: &ureq::Agent,
    update: &AvailableUpdate,
    path: &Path,
    expected_hash: &str,
    mut progress: impl FnMut(Option<u8>),
) -> Result<(), String> {
    let mut response = get_trusted(agent, &update.download_url, None, false)?;
    let total = response.body().content_length().or(update.asset_size);
    if total.is_some_and(|size| size > MAX_DOWNLOAD_BYTES) {
        return Err("Le fichier de mise à jour dépasse 200 Mio.".into());
    }
    if let (Some(api_size), Some(content_length)) =
        (update.asset_size, response.body().content_length())
    {
        if api_size != content_length {
            return Err("La taille du téléchargement diffère de celle publiée.".into());
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("Création du fichier de mise à jour : {e}"))?;
    let total_known = total.filter(|size| *size > 0);
    progress(total_known.map(|_| 0));
    let mut last_pct = 0;
    let (bytes, hash) = copy_and_hash(
        response.body_mut().as_reader(),
        &mut file,
        MAX_DOWNLOAD_BYTES,
        |bytes| {
            if let Some(size) = total_known {
                // Le dernier pourcentage est réservé au fichier vérifié.
                let pct = ((bytes * 100 / size).min(98) / 2 * 2) as u8;
                if pct > last_pct {
                    last_pct = pct;
                    progress(Some(pct));
                }
            }
        },
    )
    .map_err(|e| format!("Téléchargement de la mise à jour : {e}"))?;
    if bytes == 0 || total.is_some_and(|size| size != bytes) {
        return Err("Le fichier de mise à jour est vide ou incomplet.".into());
    }
    if hash != expected_hash {
        return Err("L’empreinte SHA-256 du téléchargement est incorrecte.".into());
    }
    file.sync_all()
        .map_err(|e| format!("Enregistrement du fichier de mise à jour : {e}"))?;
    progress(Some(100));
    Ok(())
}

fn copy_and_hash(
    mut source: impl Read,
    mut destination: impl Write,
    limit: u64,
    mut progress: impl FnMut(u64),
) -> io::Result<(u64, String)> {
    let mut buffer = [0; BLOCK_SIZE];
    let mut hasher = Sha256::new();
    let mut bytes = 0;
    loop {
        let read = match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        bytes += read as u64;
        if bytes > limit {
            return Err(io::Error::other(format!(
                "le fichier dépasse la limite de {limit} octets"
            )));
        }
        let block = &buffer[..read];
        destination.write_all(block)?;
        hasher.update(block);
        progress(bytes);
    }
    let mut hash = String::with_capacity(64);
    for byte in hasher.finalize() {
        write!(&mut hash, "{byte:02x}").expect("écriture dans une chaîne");
    }
    Ok((bytes, hash))
}

fn make_staging_dir() -> Result<PathBuf, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let base = std::env::temp_dir();
    for _ in 0..16 {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = base.join(format!(
            "{STAGING_PREFIX}{}-{}-{sequence}",
            std::process::id(),
            now.as_nanos()
        ));
        match create_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(format!("Création du dossier de mise à jour : {error}")),
        }
    }
    Err("Impossible de réserver un dossier temporaire pour la mise à jour.".into())
}

pub fn clean_staging(dir: &Path) {
    if let Err(error) = fs::remove_dir_all(dir) {
        tracing::warn!(%error, path = %dir.display(), "Nettoyage du dossier de mise à jour");
    }
}

pub fn cleanup_stale_staging_dirs() {
    let _ = thread::Builder::new()
        .name("imagine-updater-cleanup".into())
        .spawn(|| cleanup_staging_in(&std::env::temp_dir(), SystemTime::now()));
}

fn cleanup_staging_in(base: &Path, now: SystemTime) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(STAGING_PREFIX))
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            continue;
        }
        let modified = entry.metadata().and_then(|metadata| metadata.modified());
        if modified
            .ok()
            .and_then(|time| now.duration_since(time).ok())
            .is_some_and(|age| age > STAGING_MAX_AGE)
        {
            clean_staging(&entry.path());
        }
    }
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    fs::DirBuilder::new().mode(0o700).create(dir)
}

#[cfg(windows)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            SECURITY_ATTRIBUTES,
        },
        Storage::FileSystem::CreateDirectoryW,
    };

    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // DACL protégée, accès réservé au propriétaire et à SYSTEM, fichiers descendants inclus.
    let sddl: Vec<u16> = "D:P(A;OICI;FA;;;OW)(A;OICI;FA;;;SY)"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = null_mut();
    // Les chaînes UTF-16 sont terminées par NUL et le descripteur est libéré après CreateDirectoryW.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        };
        let result = if CreateDirectoryW(path.as_ptr(), &attributes) == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        LocalFree(descriptor);
        result
    }
}

#[cfg(target_os = "macos")]
fn installed_macos_bundle() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Localisation d’Imagine : {e}"))?;
    macos_app_bundle_from_exe(&exe).ok_or_else(|| {
        "Lancez Imagine depuis Imagine.app, ou téléchargez la nouvelle version manuellement depuis GitHub."
            .into()
    })
}

#[cfg(any(target_os = "macos", test))]
fn check_macos_installation(app: &Path) -> Result<(), String> {
    if app.starts_with("/Volumes")
        || app
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return Err("Déplacez Imagine.app dans Applications avant de mettre à jour.".into());
    }
    check_install_dir_writable(app)
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn check_install_dir_writable(install_path: &Path) -> Result<(), String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    let dir = install_path
        .parent()
        .ok_or("Dossier d’installation d’Imagine introuvable.")?;
    let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(
        ".imagine-update-probe-{}-{sequence}",
        std::process::id()
    ));
    let probe_write = || -> io::Result<()> {
        drop(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&probe)?,
        );
        fs::remove_file(probe)
    };
    probe_write().map_err(|error| {
        tracing::debug!(%error, path = %dir.display(), "Vérification du dossier d’installation");
        "Le dossier d'installation est en lecture seule.".into()
    })
}

/// Arguments positionnels de `/bin/sh`. Les chemins restent hors du code shell.
#[cfg(any(target_os = "macos", test))]
pub fn macos_apply_args(
    pid: u32,
    dmg: &Path,
    app: &Path,
    staging: &Path,
) -> [std::ffi::OsString; 7] {
    [
        "-c".into(),
        macos_apply_script().into(),
        "_".into(),
        pid.to_string().into(),
        dmg.into(),
        app.into(),
        staging.into(),
    ]
}

#[cfg(any(target_os = "macos", test))]
pub fn macos_apply_script() -> &'static str {
    r#"
pid=$1
dmg=$2
app=$3
staging=$4
mount="$staging/mount"
backup="$app.update-bak"
lock="$app.update-lock"
next=
locked=
mounted=
backed_up=
replaced=
committed=
relaunch=

cleanup() {
    if [ -n "$backed_up" ]; then
        if [ -n "$committed" ]; then
            /bin/rm -rf "$backup"
        else
            if [ -n "$replaced" ]; then
                /bin/mv "$app" "$next/Imagine.app" || relaunch=
            fi
            if [ ! -e "$app" ] && [ ! -L "$app" ]; then
                /bin/mv "$backup" "$app" || relaunch=
            fi
        fi
    fi
    if [ -n "$relaunch" ] && [ -z "$committed" ]; then
        /usr/bin/open -n "$app" --args --restore-session
    fi
    if [ -n "$next" ]; then /bin/rm -rf "$next"; fi
    if [ -n "$locked" ]; then /bin/rmdir "$lock"; fi
    if [ -n "$mounted" ]; then
        /usr/bin/hdiutil detach "$mount" || /usr/bin/hdiutil detach -force "$mount" || return
    fi
    /bin/rm -rf "$staging"
}

trap cleanup 0
trap 'exit 1' HUP INT TERM
count=0
while kill -0 "$pid" 2>/dev/null; do
    [ "$count" -lt 150 ] || exit 1
    /bin/sleep 0.2
    count=$((count + 1))
done

relaunch=yes
/bin/mkdir "$lock" || exit 1
locked=yes
[ -d "$app" ] && [ ! -L "$app" ] || exit 1
[ ! -e "$backup" ] && [ ! -L "$backup" ] || exit 1

/bin/mkdir "$mount" || exit 1
/usr/bin/hdiutil attach -nobrowse -noautoopen -readonly -mountpoint "$mount" "$dmg" || exit 1
mounted=yes
[ -d "$mount/Imagine.app" ] && [ ! -L "$mount/Imagine.app" ] || exit 1

# La copie est préparée sur le volume d’installation, avant les renommages.
next=$(/usr/bin/mktemp -d "$app.update-new.XXXXXXXX") || exit 1
/usr/bin/ditto "$mount/Imagine.app" "$next/Imagine.app" || exit 1
/usr/bin/xattr -cr "$next/Imagine.app" 2>/dev/null || true
/bin/mv "$app" "$backup" || exit 1
backed_up=yes
/bin/mv "$next/Imagine.app" "$app" || exit 1
replaced=yes
/usr/bin/open -n "$app" --args --restore-session || exit 1
committed=yes
"#
}

/// Script ASCII. Les chemins sont transmis par l’environnement et développés entre guillemets.
#[cfg(any(target_os = "windows", test))]
pub fn windows_apply_script() -> String {
    r#"@echo off
setlocal EnableExtensions DisableDelayedExpansion
set "IMAGINE_UPDATE_ATTEMPTS=0"
:wait
"%IMAGINE_UPDATE_SYSTEM%\tasklist.exe" /FI "PID eq %IMAGINE_UPDATE_PID%" /FO CSV /NH > "%IMAGINE_UPDATE_STAGING%\pid.csv"
if errorlevel 1 goto failed
for /f "usebackq tokens=2 delims=," %%P in ("%IMAGINE_UPDATE_STAGING%\pid.csv") do if "%%~P"=="%IMAGINE_UPDATE_PID%" goto still_running
goto apply
:still_running
set /a IMAGINE_UPDATE_ATTEMPTS+=1
if %IMAGINE_UPDATE_ATTEMPTS% GEQ 30 goto failed
"%IMAGINE_UPDATE_SYSTEM%\ping.exe" -n 2 127.0.0.1 >nul
goto wait

:relaunch_only
start "" /b /d "%IMAGINE_UPDATE_INSTALL_DIR%" "%IMAGINE_UPDATE_TARGET%" --restore-session
goto failed

:apply
mkdir "%IMAGINE_UPDATE_TARGET%.update-lock" || goto relaunch_only
if not exist "%IMAGINE_UPDATE_TARGET%" goto unlock_failed
if exist "%IMAGINE_UPDATE_TARGET%.old" goto relaunch_old
rem Preparer le fichier sur le volume de l'installation avant les renommages.
copy /b /y "%IMAGINE_UPDATE_PAYLOAD%" "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe" >nul || goto relaunch_old
move /y "%IMAGINE_UPDATE_TARGET%" "%IMAGINE_UPDATE_TARGET%.old" >nul || goto relaunch_old
move /y "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe" "%IMAGINE_UPDATE_TARGET%" >nul || goto rollback
start "" /b /d "%IMAGINE_UPDATE_INSTALL_DIR%" "%IMAGINE_UPDATE_TARGET%" --restore-session || goto undo_replacement
del /q "%IMAGINE_UPDATE_TARGET%.old"
rd "%IMAGINE_UPDATE_TARGET%.update-lock"
rd /s /q "%IMAGINE_UPDATE_STAGING%" & exit /b 0

:undo_replacement
move /y "%IMAGINE_UPDATE_TARGET%" "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe" >nul || goto unlock_failed
:rollback
move /y "%IMAGINE_UPDATE_TARGET%.old" "%IMAGINE_UPDATE_TARGET%" >nul || goto unlock_failed
:relaunch_old
start "" /b /d "%IMAGINE_UPDATE_INSTALL_DIR%" "%IMAGINE_UPDATE_TARGET%" --restore-session
:unlock_failed
if exist "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe" del /q "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe"
rd "%IMAGINE_UPDATE_TARGET%.update-lock"
:failed
rd /s /q "%IMAGINE_UPDATE_STAGING%" & exit /b 1
"#
    .replace('\n', "\r\n")
}

/// Lance le processus qui appliquera la mise à jour après la sortie de l’application.
/// L’appelant enregistre la session avant le lancement et quitte normalement après un succès.
pub fn spawn_apply_and_relaunch(staged: &StagedUpdate) -> Result<(), String> {
    let asset = platform_asset(
        &staged.version,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )?;
    let dir = &staged.staging_dir;
    if staged.version.starts_with('v')
        || parse_semver(&staged.version).is_none()
        || dir.parent() != Some(std::env::temp_dir().as_path())
        || !dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(STAGING_PREFIX))
        || staged.payload_path != dir.join(asset)
        || !fs::symlink_metadata(dir).is_ok_and(|metadata| metadata.is_dir())
        || !fs::symlink_metadata(&staged.payload_path).is_ok_and(|metadata| metadata.is_file())
    {
        return Err("Le fichier de mise à jour préparé est introuvable ou invalide.".into());
    }
    let marker = dir.join("apply-started");
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
        .map_err(|e| format!("Réservation de l’installation de la mise à jour : {e}"))?;
    let result = spawn_platform_apply(staged);
    if result.is_err() {
        let _ = fs::remove_file(marker);
    }
    result
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn spawn_helper(command: &mut std::process::Command) -> Result<(), String> {
    use std::process::Stdio;

    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| format!("Démarrage du programme de mise à jour : {e}"))
}

#[cfg(target_os = "macos")]
fn spawn_platform_apply(staged: &StagedUpdate) -> Result<(), String> {
    let app = installed_macos_bundle()?;
    spawn_helper(std::process::Command::new("/bin/sh").args(macos_apply_args(
        std::process::id(),
        &staged.payload_path,
        &app,
        &staged.staging_dir,
    )))
}

#[cfg(target_os = "windows")]
fn spawn_platform_apply(staged: &StagedUpdate) -> Result<(), String> {
    use std::{
        ffi::OsString,
        os::windows::{ffi::OsStringExt, process::CommandExt},
        process::Command,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let target = std::env::current_exe().map_err(|e| format!("Localisation d’Imagine : {e}"))?;
    let install_dir = target
        .parent()
        .ok_or("Dossier d’installation d’Imagine introuvable.")?;
    let mut buffer = [0; 260];
    // GetSystemDirectoryW écrit au plus le nombre d’unités UTF-16 fourni.
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err("Dossier système Windows introuvable.".into());
    }
    let system = PathBuf::from(OsString::from_wide(&buffer[..len]));
    let script_path = staged.staging_dir.join("apply-update.cmd");
    fs::write(&script_path, windows_apply_script())
        .map_err(|e| format!("Écriture du script de mise à jour : {e}"))?;
    let mut command = Command::new(system.join("cmd.exe"));
    command
        .args(["/D", "/E:ON", "/V:OFF", "/S", "/C"])
        .raw_arg(r#"""%IMAGINE_UPDATE_SCRIPT%"""#)
        .current_dir(&system)
        .env("IMAGINE_UPDATE_SCRIPT", script_path)
        .env("IMAGINE_UPDATE_SYSTEM", system.as_os_str())
        .env("IMAGINE_UPDATE_PID", std::process::id().to_string())
        .env("IMAGINE_UPDATE_TARGET", &target)
        .env("IMAGINE_UPDATE_INSTALL_DIR", install_dir)
        .env("IMAGINE_UPDATE_PAYLOAD", &staged.payload_path)
        .env("IMAGINE_UPDATE_STAGING", &staged.staging_dir)
        .creation_flags(CREATE_NO_WINDOW);
    spawn_helper(&mut command)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn spawn_platform_apply(_: &StagedUpdate) -> Result<(), String> {
    Err("Mise à jour automatique indisponible sur cette plateforme.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn compares_three_component_semver() {
        assert_eq!(parse_semver("0.1.1"), Some((0, 1, 1)));
        assert_eq!(parse_semver("v20.12.3"), Some((20, 12, 3)));
        for invalid in [
            "",
            "v",
            "1.2",
            "1.2.3.4",
            "1.2.3-beta.1",
            "1.2.3+build",
            "1.02.3",
            "1..3",
            "V1.2.3",
            "1.+2.3",
            " 1.2.3",
            "18446744073709551616.0.0",
        ] {
            assert_eq!(parse_semver(invalid), None, "{invalid}");
        }
        for newer in ["2.0.0", "v1.3.0", "1.2.4"] {
            assert!(is_newer_version("v1.2.3", newer), "{newer}");
        }
        for other in ["v1.2.3", "1.2.2", "1.1.9", "0.9.9", "2.0.0-beta.1"] {
            assert!(!is_newer_version("1.2.3", other), "{other}");
        }
        assert!(!is_newer_version("invalid", "2.0.0"));
    }

    #[test]
    fn trusts_only_https_release_hosts() {
        for url in [
            "https://github.com/YukihiraDeve/Chrome-rust/releases/download/v1.2.3/Imagine.dmg",
            "https://objects.githubusercontent.com/asset?sig=a%2Fb%3D",
            "https://release-assets.githubusercontent.com/github-production-release-asset/42?sig=a%40b",
            "https://github-releases.githubusercontent.com/asset",
            "https://GitHub.com:443/YukihiraDeve/Chrome-rust/releases/download/v1/asset",
        ] {
            assert!(is_trusted_download_url(url), "{url}");
        }
        for url in [
            "http://github.com/asset",
            "https://third-party.test/asset",
            "https://api.github.com/asset",
            "https://github.com.third-party.test/asset",
            "https://github.example/asset",
            "https://github.com@evil.test/asset",
            "https://evil.test@github.com/asset",
            "https://@github.com/asset",
            "https://github.com/%40evil.test",
            "https://github.com/one/../two",
            "https://github.com/one/%2e%2E/two",
            "https://github.com/%252e%252e/asset",
            "https://github.com/one%2f..%2ftwo",
            "https://github.com\\evil.test/asset",
            "https://github.com:444/asset",
            "https:///github.com/asset",
            "https://%67ithub.com/asset",
            "https://github.com\t/asset",
        ] {
            assert!(!is_trusted_download_url(url), "{url}");
        }
    }

    #[test]
    fn redirect_keeps_raw_path_for_validation() {
        let source = "https://github.com/releases/asset?x=y";
        assert_eq!(
            redirect_url(source, "/asset").as_deref(),
            Some("https://github.com/asset")
        );
        assert!(redirect_url(source, "//untrusted.test/asset").is_none());
        assert!(redirect_url(source, "http://github.com/asset").is_none());
        let traversal = redirect_url(source, "/releases/%2e%2e/asset").unwrap();
        assert!(!is_trusted_download_url(&traversal));
        let bad_host = redirect_url(source, "https://untrusted.test/file").unwrap();
        assert!(!is_trusted_download_url(&bad_host));
    }

    #[test]
    fn parses_checksum_formats_and_requires_exact_filename() {
        let digest = "aB".repeat(32);
        let expected = Some(digest.to_ascii_lowercase());
        for body in [
            format!("{digest}\n"),
            format!("{digest}  Imagine.dmg\n"),
            format!("{digest} *Imagine.dmg\r\n"),
            format!("{digest}  Other.exe\r\n{digest} *Imagine.dmg\r\n"),
        ] {
            assert_eq!(parse_sha256_file(&body, "Imagine.dmg"), expected);
        }
        for body in [
            format!("{digest}  ./Imagine.dmg"),
            format!("{digest}  NotImagine.dmg"),
            format!("{digest}  Imagine.dmg.sha256"),
            format!("{digest}\n{digest}  Other.exe"),
            format!("{digest}  Imagine.dmg\n{digest}  Imagine.dmg"),
            format!("{}  Imagine.dmg", "Z".repeat(64)),
        ] {
            assert_eq!(parse_sha256_file(&body, "Imagine.dmg"), None);
        }
    }

    const MAC_ASSET: &str = "Imagine-1.2.3-macos-arm64.dmg";
    const WIN_ASSET: &str = "Imagine-1.2.3-windows-x64.exe";

    fn github_asset(name: &str) -> Value {
        json!({
            "name": name,
            "browser_download_url": format!("https://github.com/YukihiraDeve/Chrome-rust/releases/download/v1.2.3/{name}"),
            "size": 1536,
        })
    }

    fn release(assets: &[Value]) -> Value {
        json!({ "tag_name": "v1.2.3", "draft": false, "prerelease": false, "assets": assets })
    }

    #[test]
    fn selects_dedicated_macos_checksum_and_windows_exe_with_fallback() {
        let json = release(&[
            github_asset(MAC_ASSET),
            github_asset(&format!("{MAC_ASSET}.sha256")),
            github_asset(WIN_ASSET),
            github_asset("Imagine-1.2.3-windows-x64.zip"),
            github_asset("SHA256SUMS.txt"),
        ])
        .to_string();
        let mac = parse_latest_release_for_platform(&json, "1.2.2", "macos", "aarch64")
            .unwrap()
            .unwrap();
        assert_eq!(mac.version, "1.2.3");
        assert_eq!(mac.tag, "v1.2.3");
        assert_eq!(mac.release_url, format!("{RELEASE_TAG_URL}v1.2.3"));
        assert_eq!(mac.asset_name, MAC_ASSET);
        assert!(mac.download_url.ends_with(MAC_ASSET));
        assert!(mac.checksum_url.ends_with(&format!("{MAC_ASSET}.sha256")));
        assert_eq!(mac.asset_size, Some(1536));

        let win = parse_latest_release_for_platform(&json, "v1.2.2", "windows", "x86_64")
            .unwrap()
            .unwrap();
        assert_eq!(win.asset_name, WIN_ASSET);
        assert!(win.checksum_url.ends_with("/SHA256SUMS.txt"));
    }

    #[test]
    fn skips_drafts_prereleases_and_versions_already_installed() {
        for flag in ["draft", "prerelease"] {
            let mut draft = release(&[]);
            draft[flag] = json!(true);
            draft["tag_name"] = json!("v1.3.0-beta.1");
            assert_eq!(
                parse_latest_release_for_platform(&draft.to_string(), "1.2.3", "macos", "aarch64"),
                Ok(None)
            );
        }
        for current in ["1.2.3", "v1.2.4"] {
            assert_eq!(
                parse_latest_release_for_platform(
                    &release(&[]).to_string(),
                    current,
                    "macos",
                    "aarch64"
                ),
                Ok(None)
            );
        }
    }

    #[test]
    fn rejects_missing_or_untrusted_release_assets() {
        let parse = |assets: &[Value]| {
            parse_latest_release_for_platform(
                &release(assets).to_string(),
                "1.2.0",
                "windows",
                "x86_64",
            )
        };
        let asset = github_asset(WIN_ASSET);
        let checksum = github_asset(&format!("{WIN_ASSET}.sha256"));
        assert!(parse(&[
            github_asset("Imagine-1.2.3-windows-x64.zip"),
            checksum.clone()
        ])
        .is_err());
        assert!(parse(std::slice::from_ref(&asset)).is_err());

        let mut bad_asset = asset.clone();
        bad_asset["browser_download_url"] = json!("https://github.com.evil.test/file");
        assert!(parse(&[bad_asset, checksum.clone()]).is_err());
        let mut bad_checksum = checksum;
        bad_checksum["browser_download_url"] = json!("http://github.com/checksum");
        assert!(parse(&[asset, bad_checksum, github_asset("SHA256SUMS.txt")]).is_err());
    }

    #[test]
    fn github_release_urls_require_the_download_path_for_both_files() {
        let checksum_name = format!("{WIN_ASSET}.sha256");
        let mut assets = [github_asset(WIN_ASSET), github_asset(&checksum_name)];
        let parse = |assets: &[Value]| {
            parse_latest_release_for_platform(
                &release(assets).to_string(),
                "1.2.0",
                "windows",
                "x86_64",
            )
        };
        assert!(parse(&assets).unwrap().is_some());

        for path in [
            "/Other/Chrome-rust/releases/download/v1.2.3",
            "/YukihiraDeve/Chrome-rust/releases/tag/v1.2.3",
            "/YukihiraDeve/Chrome-rust/releases/downloaded/v1.2.3",
        ] {
            for (index, name) in [WIN_ASSET, &checksum_name].into_iter().enumerate() {
                let mut invalid = assets.clone();
                invalid[index]["browser_download_url"] =
                    json!(format!("https://github.com{path}/{name}"));
                assert!(parse(&invalid).is_err(), "{path}/{name}");
            }
        }

        assets[0]["browser_download_url"] =
            json!("https://release-assets.githubusercontent.com/asset");
        assert!(parse(&assets).unwrap().is_some());
    }

    #[test]
    fn download_agent_limits_connection_and_idle_reads_without_a_total_timeout() {
        let agent = update_agent();
        let timeouts = agent.config().timeouts();
        assert_eq!(timeouts.connect, Some(Duration::from_secs(15)));
        assert_eq!(
            agent.config().timeout_per_read(),
            Some(Duration::from_secs(30))
        );
        assert_eq!(timeouts.global, None);
        assert_eq!(timeouts.recv_body, None);
    }

    #[test]
    fn hashes_nist_vectors_across_download_blocks() {
        for (contents, expected) in [
            (
                Vec::new(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc".to_vec(),
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                vec![b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            let mut output = Vec::new();
            let mut bytes_reported = 0;
            let (bytes, hash) = copy_and_hash(
                contents.as_slice(),
                &mut output,
                MAX_DOWNLOAD_BYTES,
                |bytes| {
                    assert!(bytes > bytes_reported && bytes - bytes_reported <= BLOCK_SIZE as u64);
                    bytes_reported = bytes;
                },
            )
            .unwrap();
            assert_eq!(bytes, contents.len() as u64);
            assert_eq!(output, contents);
            assert_eq!(hash, expected);
        }
    }

    #[test]
    fn enforces_stream_limit_before_writing_overflowing_block() {
        let contents = vec![0; BLOCK_SIZE + 1];
        let mut output = Vec::new();
        assert!(
            copy_and_hash(contents.as_slice(), &mut output, BLOCK_SIZE as u64, |_| {}).is_err()
        );
        assert_eq!(output.len(), BLOCK_SIZE);
    }

    #[test]
    fn recovers_only_macos_bundle_paths() {
        assert_eq!(
            macos_app_bundle_from_exe(Path::new(
                "/Applications/Imagine.app/Contents/MacOS/imagine-app"
            )),
            Some(PathBuf::from("/Applications/Imagine.app"))
        );
        assert_eq!(
            macos_app_bundle_from_exe(Path::new(
                "/Users/Imagine Tests/Foo.app/Contents/MacOS/Other"
            )),
            Some(PathBuf::from("/Users/Imagine Tests/Foo.app"))
        );
        for invalid in [
            "target/release/imagine-app",
            "/Imagine/Contents/MacOS/Imagine",
            "/Imagine.app/Contents/Resources/Imagine",
            "/Imagine.app/Contents/MacOS",
        ] {
            assert_eq!(macos_app_bundle_from_exe(Path::new(invalid)), None);
        }
    }

    #[test]
    fn macos_preflight_rejects_mounted_and_translocated_bundles() {
        for path in [
            "/Volumes/Imagine/Imagine.app",
            "/private/var/folders/temporary/AppTranslocation/UUID/d/Imagine.app",
        ] {
            assert_eq!(
                check_macos_installation(Path::new(path)),
                Err("Déplacez Imagine.app dans Applications avant de mettre à jour.".into()),
            );
        }
    }

    #[test]
    fn installation_preflight_checks_parent_and_removes_probe() {
        let dir = make_staging_dir().unwrap();
        let app = dir.join("Imagine.app");
        assert_eq!(check_macos_installation(&app), Ok(()));
        assert_eq!(check_install_dir_writable(&dir.join("Imagine.exe")), Ok(()));
        assert!(fs::read_dir(&dir).unwrap().next().is_none());
        let file = dir.join("file");
        fs::write(&file, "").unwrap();
        assert_eq!(
            check_install_dir_writable(&file.join("Imagine.exe")),
            Err("Le dossier d'installation est en lecture seule.".into()),
        );
        clean_staging(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn installation_preflight_rejects_a_read_only_directory() {
        use std::os::unix::fs::PermissionsExt;

        let dir = make_staging_dir().unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
        let result = check_install_dir_writable(&dir.join("Imagine.app"));
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        clean_staging(&dir);
        assert_eq!(
            result,
            Err("Le dossier d'installation est en lecture seule.".into())
        );
    }

    #[test]
    fn cleanup_removes_only_expired_staging_directories() {
        let base = make_staging_dir().unwrap();
        let expired = base.join("imagine-update-expired");
        let recent = base.join("imagine-update-recent");
        let unrelated = base.join("unrelated");
        for dir in [&expired, &recent, &unrelated] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("payload"), "payload").unwrap();
        }
        for dir in [&expired, &unrelated] {
            #[cfg(unix)]
            let handle = fs::File::open(dir).unwrap();
            #[cfg(windows)]
            let handle = {
                use std::os::windows::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::{
                    FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
                };
                OpenOptions::new()
                    .access_mode(FILE_WRITE_ATTRIBUTES)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                    .open(dir)
                    .unwrap()
            };
            handle
                .set_modified(SystemTime::now() - STAGING_MAX_AGE - Duration::from_secs(60))
                .unwrap();
        }
        let matching_file = base.join("imagine-update-file");
        fs::write(&matching_file, "").unwrap();
        cleanup_staging_in(&base, SystemTime::now());
        assert!(!expired.exists());
        assert!(recent.is_dir());
        assert!(unrelated.is_dir());
        assert!(matching_file.is_file());
        clean_staging(&base);
    }

    #[test]
    fn macos_helper_passes_paths_as_individual_arguments() {
        let dmg = Path::new("/private/tmp/Imagine 'quoted' $(example)/new.dmg");
        let app = Path::new("/Applications/A & B.app");
        let staging = dmg.parent().unwrap();
        let [flag, script, placeholder, pid, dmg_arg, app_arg, staging_arg] =
            macos_apply_args(4321, dmg, app, staging);
        assert_eq!(flag, "-c");
        assert_eq!(placeholder, "_");
        assert_eq!(pid, "4321");
        assert_eq!(dmg_arg, dmg);
        assert_eq!(app_arg, app);
        assert_eq!(staging_arg, staging);
        let script = script.to_str().unwrap();
        assert!(!script.contains(&*dmg.to_string_lossy()));
        assert!(script.contains(r#"/bin/mv "$backup" "$app""#));
        assert!(script.contains(concat!(
            "done\n\nrelaunch=yes\n",
            r#"/bin/mkdir "$lock" || exit 1"#,
        )));
        assert_eq!(
            script
                .matches(r#"/usr/bin/open -n "$app" --args --restore-session"#)
                .count(),
            2,
        );
    }

    #[test]
    fn windows_helper_uses_quoted_paths_rollback_and_relaunch() {
        let script = windows_apply_script();
        for line in [
            "setlocal EnableExtensions DisableDelayedExpansion",
            r#" /FI "PID eq %IMAGINE_UPDATE_PID%" "#,
            r#"move /y "%IMAGINE_UPDATE_TARGET%" "%IMAGINE_UPDATE_TARGET%.old""#,
            r#"move /y "%IMAGINE_UPDATE_TARGET%.update-lock\Imagine.exe" "%IMAGINE_UPDATE_TARGET%" >nul || goto rollback"#,
            r#"move /y "%IMAGINE_UPDATE_TARGET%.old" "%IMAGINE_UPDATE_TARGET%""#,
            r#"mkdir "%IMAGINE_UPDATE_TARGET%.update-lock" || goto relaunch_only"#,
            ":relaunch_only\r\nstart \"\" /b /d \"%IMAGINE_UPDATE_INSTALL_DIR%\" \"%IMAGINE_UPDATE_TARGET%\" --restore-session\r\ngoto failed",
            r#"rd /s /q "%IMAGINE_UPDATE_STAGING%""#,
        ] {
            assert!(script.contains(line), "{line}");
        }
        assert_eq!(
            script.matches(r#"start "" /b /d "%IMAGINE_UPDATE_INSTALL_DIR%" "%IMAGINE_UPDATE_TARGET%" --restore-session"#).count(),
            3,
        );
        assert!(script.is_ascii());
        assert!(script
            .split_inclusive('\n')
            .all(|line| line.ends_with("\r\n")));
    }

    #[test]
    fn worker_runs_one_job_at_a_time_and_can_restart_after_its_event() {
        let mut worker = UpdateWorker::new();
        let (finish_tx, finish_rx) = crossbeam_channel::bounded(0);
        worker.run_async(
            move |_| {
                finish_rx.recv().unwrap();
                UpdateEvent::InstallFailed("first".into())
            },
            UpdateEvent::InstallFailed,
        );
        worker.run_async(
            |_| UpdateEvent::InstallFailed("duplicate".into()),
            UpdateEvent::InstallFailed,
        );
        assert!(worker.try_recv().is_none());
        finish_tx.send(()).unwrap();
        assert!(matches!(
            worker.rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            UpdateEvent::InstallFailed(error) if error == "first"
        ));
        worker.run_async(
            |_| UpdateEvent::InstallFailed("next".into()),
            UpdateEvent::InstallFailed,
        );
        assert!(matches!(
            worker.rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            UpdateEvent::InstallFailed(error) if error == "next"
        ));
    }
}
