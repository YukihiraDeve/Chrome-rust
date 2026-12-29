//! Mesure de la mémoire et empaquetage des distributions Imagine.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use imagine_platform::{format_bytes, now_ms, sample_memory};

const USAGE: &str = "xtask — outillage Imagine

USAGE:
  cargo run -p xtask -- <commande>

COMMANDES:
  help                         affiche cet usage
  bench-ram [--csv <path>] [--duration-secs <n>] [--launch-imagine]
                               mesure la RAM (processus courant, Chrome, imagine-app)
  bundle-macos                 construit target/release/Imagine.app
  package-macos                crée le DMG macOS ARM64 et son fichier SHA-256
  package-windows              crée l’EXE, le ZIP Windows x64 et leurs fichiers SHA-256
";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, PartialEq, Eq)]
enum Cmd {
    Help,
    BenchRam(BenchOpts),
    BundleMacos,
    PackageMacos,
    PackageWindows,
}

#[derive(Debug, PartialEq, Eq)]
struct BenchOpts {
    csv: Option<PathBuf>,
    duration_secs: u64,
    launch: bool,
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Cmd, String> {
    let mut it = args.into_iter();
    match it.next().as_deref() {
        None | Some("help" | "--help" | "-h") => Ok(Cmd::Help),
        Some("bundle-macos") => no_extra_args(Cmd::BundleMacos, it.next()),
        Some("package-macos") => no_extra_args(Cmd::PackageMacos, it.next()),
        Some("package-windows") => no_extra_args(Cmd::PackageWindows, it.next()),
        Some("bench-ram") => {
            let mut o = BenchOpts {
                csv: None,
                duration_secs: 5,
                launch: false,
            };
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--csv" => {
                        o.csv = Some(PathBuf::from(it.next().ok_or("--csv attend un chemin")?));
                    }
                    "--duration-secs" => {
                        let v = it.next().ok_or("--duration-secs attend un entier")?;
                        o.duration_secs = v.parse().map_err(|_| format!("durée invalide : {v}"))?;
                    }
                    "--launch-imagine" => o.launch = true,
                    other => return Err(format!("option inconnue : {other}")),
                }
            }
            Ok(Cmd::BenchRam(o))
        }
        Some(other) => Err(format!("commande inconnue : {other}")),
    }
}

fn no_extra_args(cmd: Cmd, extra: Option<String>) -> Result<Cmd, String> {
    match extra {
        None => Ok(cmd),
        Some(x) => Err(format!("argument inattendu : {x}")),
    }
}

// ---------------------------------------------------------------- mesures

#[derive(Debug, Clone, PartialEq, Eq)]
struct Measure {
    timestamp_ms: u64,
    target: String,
    processes: usize,
    bytes: u64,
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn format_csv(rows: &[Measure]) -> String {
    let mut out = String::from("timestamp_ms,target,processes,bytes,human\n");
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{}\n",
            r.timestamp_ms,
            csv_field(&r.target),
            r.processes,
            r.bytes,
            // Format destiné aux outils : point décimal, contrairement à l'interface.
            csv_field(&format_bytes(r.bytes).replace(',', "."))
        ));
    }
    out
}

fn format_table(rows: &[Measure]) -> String {
    let w = rows
        .iter()
        .map(|r| r.target.chars().count())
        .max()
        .unwrap_or(0)
        .max(6);
    let mut out = format!("{:<w$}  {:>6}  {:>12}\n", "Cible", "Procs", "RAM");
    out.push_str(&format!("{}\n", "-".repeat(w + 22)));
    for r in rows {
        out.push_str(&format!(
            "{:<w$}  {:>6}  {:>12}\n",
            r.target,
            r.processes,
            format_bytes(r.bytes)
        ));
    }
    out
}

/// Parse la sortie de `ps -axo pid,rss,comm` : (pid, octets RSS, commande).
fn parse_ps(output: &str) -> Vec<(u32, u64, String)> {
    output
        .lines()
        .filter_map(|line| {
            let mut p = line.split_whitespace();
            let pid = p.next()?.parse().ok()?;
            let rss_kb: u64 = p.next()?.parse().ok()?;
            let comm = p.collect::<Vec<_>>().join(" ");
            (!comm.is_empty()).then_some((pid, rss_kb * 1024, comm))
        })
        .collect()
}

/// Agrège les processus dont la commande contient `needle`.
fn aggregate(procs: &[(u32, u64, String)], needle: &str, target: &str) -> Option<Measure> {
    let m: Vec<_> = procs
        .iter()
        .filter(|(_, _, c)| c.contains(needle))
        .collect();
    if m.is_empty() {
        return None;
    }
    Some(Measure {
        timestamp_ms: now_ms(),
        target: target.to_string(),
        processes: m.len(),
        bytes: m.iter().map(|(_, b, _)| *b).sum(),
    })
}

fn ps_all() -> Vec<(u32, u64, String)> {
    Command::new("ps")
        .args(["-axo", "pid,rss,comm"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_ps(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

fn rss_of(pid: u32) -> Option<u64> {
    let o = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let kb: u64 = String::from_utf8_lossy(&o.stdout).trim().parse().ok()?;
    Some(kb * 1024)
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

fn find_app_binary(root: &Path) -> Option<PathBuf> {
    ["release", "debug"]
        .iter()
        .map(|p| root.join("target").join(p).join("imagine-app"))
        .find(|p| p.is_file())
}

fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &child.id().to_string()])
            .status();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn bench_launch(root: &Path, secs: u64) -> Result<Vec<Measure>, String> {
    let bin = find_app_binary(root)
        .ok_or("imagine-app introuvable (cargo build --release -p imagine-app)")?;
    let mut child = Command::new(&bin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("lancement de {} impossible : {e}", bin.display()))?;
    let deadline = Instant::now() + Duration::from_secs(secs);
    let (mut peak, mut last, mut n) = (0u64, 0u64, 0u32);
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(250));
        if matches!(child.try_wait(), Ok(Some(_))) {
            break;
        }
        if let Some(b) = rss_of(child.id()) {
            peak = peak.max(b);
            last = b;
            n += 1;
        }
    }
    stop_child(&mut child);
    if n == 0 {
        return Err("aucun échantillon : imagine-app s'est arrêté trop tôt".into());
    }
    let t = now_ms();
    println!("{n} échantillons sur {secs} s (métrique : RSS via ps)");
    Ok(vec![
        Measure {
            timestamp_ms: t,
            target: "imagine-app (dernier)".into(),
            processes: 1,
            bytes: last,
        },
        Measure {
            timestamp_ms: t,
            target: "imagine-app (pic)".into(),
            processes: 1,
            bytes: peak,
        },
    ])
}

fn bench_compare() -> Vec<Measure> {
    let snap = sample_memory();
    let mut rows = vec![Measure {
        timestamp_ms: now_ms(),
        target: format!("xtask ({})", snap.metric_name),
        processes: 1 + snap.subprocess_count,
        bytes: snap.total_bytes,
    }];
    let procs = ps_all();
    rows.extend(aggregate(&procs, "Google Chrome", "Google Chrome"));
    rows.extend(aggregate(&procs, "imagine-app", "imagine-app"));
    rows
}

fn bench_ram(o: &BenchOpts) -> Result<(), String> {
    let rows = if o.launch {
        bench_launch(&workspace_root(), o.duration_secs)?
    } else {
        bench_compare()
    };
    print!("{}", format_table(&rows));
    if let Some(path) = &o.csv {
        fs::write(path, format_csv(&rows))
            .map_err(|e| format!("écriture de {} impossible : {e}", path.display()))?;
        println!("CSV écrit : {}", path.display());
    }
    Ok(())
}

// ---------------------------------------------------------------- empaquetage

fn info_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>dev.imagine.browser</string>
    <key>CFBundleName</key>
    <string>Imagine</string>
    <key>CFBundleDisplayName</key>
    <string>Imagine</string>
    <key>CFBundleIconFile</key>
    <string>Imagine</string>
    <key>CFBundleExecutable</key>
    <string>imagine-app</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>{VERSION}</string>
    <key>CFBundleShortVersionString</key>
    <string>{VERSION}</string>
    <key>CFBundleURLTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>CFBundleURLName</key>
            <string>Web site URL</string>
            <key>CFBundleURLSchemes</key>
            <array>
                <string>http</string>
                <string>https</string>
            </array>
        </dict>
    </array>
    <key>CFBundleDocumentTypes</key>
    <array>
        <dict>
            <key>CFBundleTypeName</key>
            <string>HTML document</string>
            <key>CFBundleTypeRole</key>
            <string>Viewer</string>
            <key>LSItemContentTypes</key>
            <array>
                <string>public.html</string>
                <string>public.xhtml</string>
            </array>
        </dict>
    </array>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
    <key>NSAppTransportSecurity</key>
    <dict>
        <key>NSAllowsArbitraryLoads</key>
        <false/>
    </dict>
</dict>
</plist>
"#
    )
}

fn with_packaging_lock(
    task: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<(), String> {
    let root = workspace_root();
    let release = root.join("target/release");
    fs::create_dir_all(&release).map_err(|e| format!("création de {} : {e}", release.display()))?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(release.join(".imagine-packaging.lock"))
        .map_err(|e| format!("ouverture du verrou d’empaquetage : {e}"))?;
    lock.try_lock()
        .map_err(|e| format!("verrouillage de l’empaquetage Imagine : {e}"))?;
    task(&root, &release)
}

fn run_command(command: &mut Command) -> Result<(), String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let status = command
        .status()
        .map_err(|e| format!("lancement de {program} impossible : {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} a échoué ({status})"))
    }
}

fn release_binary(root: &Path, release: &Path, name: &str) -> Result<PathBuf, String> {
    let bin = release.join(name);
    if !bin.is_file() {
        println!("{name} absent : cargo build --release -p imagine-app");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        run_command(
            Command::new(cargo)
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "-p",
                    "imagine-app",
                    "--target-dir",
                ])
                .arg(root.join("target"))
                .current_dir(root),
        )?;
        if !bin.is_file() {
            return Err(format!("binaire introuvable : {}", bin.display()));
        }
    }
    Ok(bin)
}

fn bundle_macos(root: &Path, release: &Path) -> Result<PathBuf, String> {
    if !cfg!(target_os = "macos") {
        return Err("bundle-macos requiert macOS et codesign".into());
    }

    let bin = release_binary(root, release, "imagine-app")?;
    let app = release.join("Imagine.app");
    let macos = app.join("Contents/MacOS");
    let resources = app.join("Contents/Resources");
    fs::create_dir_all(&macos).map_err(|e| format!("création de Contents/MacOS : {e}"))?;
    fs::create_dir_all(&resources).map_err(|e| format!("création de Contents/Resources : {e}"))?;
    fs::copy(bin, macos.join("imagine-app")).map_err(|e| format!("copie du binaire : {e}"))?;
    fs::copy(
        root.join("assets/Imagine.icns"),
        resources.join("Imagine.icns"),
    )
    .map_err(|e| format!("copie de Imagine.icns : {e}"))?;
    fs::write(app.join("Contents/Info.plist"), info_plist())
        .map_err(|e| format!("écriture de Info.plist : {e}"))?;
    run_command(
        Command::new("codesign")
            .args(["--force", "--deep", "--sign", "-"])
            .arg(&app),
    )?;
    println!("Bundle créé : {}", app.display());
    Ok(app)
}

struct Staging(PathBuf);

impl Staging {
    fn new(parent: &Path) -> Result<Self, String> {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("horloge système : {e}"))?
            .as_nanos();
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = parent.join(format!(".imagine-{}-{timestamp}-{seq}", std::process::id()));
        fs::create_dir(&path).map_err(|e| format!("création de {} : {e}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_dir_all(&self.0) {
            eprintln!("nettoyage de {} impossible : {e}", self.0.display());
        }
    }
}

// Compression d’un bloc SHA-256 selon FIPS 180-4, sections 4.2.2 et 6.2.2.
fn sha256_compress(state: &mut [u32; 8], block: &[u8; 64]) {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut words = [0u32; 64];
    for (word, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*bytes);
    }
    for i in 16..words.len() {
        let x = words[i - 15];
        let y = words[i - 2];
        let sigma0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
        let sigma1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
        words[i] = words[i - 16]
            .wrapping_add(sigma0)
            .wrapping_add(words[i - 7])
            .wrapping_add(sigma1);
    }

    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (constant, word) in K.into_iter().zip(words) {
        let sum1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choose = (e & f) ^ (!e & g);
        let t1 = h
            .wrapping_add(sum1)
            .wrapping_add(choose)
            .wrapping_add(constant)
            .wrapping_add(word);
        let sum0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let t2 = sum0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (word, compressed) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *word = word.wrapping_add(compressed);
    }
}

fn sha256(path: &Path) -> Result<String, String> {
    let read_error = |e| format!("lecture de {} : {e}", path.display());
    let mut file = fs::File::open(path).map_err(read_error)?;
    let mut state = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut buffer = [0; 64 * 1024];
    let mut remaining = 0;
    let mut bit_length = 0u64;
    loop {
        let read = match file.read(&mut buffer[remaining..]) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(read_error(e)),
        };
        bit_length = bit_length
            .checked_add(read as u64 * 8)
            .ok_or_else(|| format!("fichier trop grand pour SHA-256 : {}", path.display()))?;
        let available = remaining + read;
        let (blocks, tail) = buffer[..available].as_chunks::<64>();
        for block in blocks {
            sha256_compress(&mut state, block);
        }
        remaining = tail.len();
        buffer.copy_within(available - remaining..available, 0);
    }

    // FIPS 180-4, section 5.1.1 : un bit à 1, des zéros et la longueur sur 64 bits.
    let mut padding = [0; 128];
    padding[..remaining].copy_from_slice(&buffer[..remaining]);
    padding[remaining] = 0x80;
    let padded_len = if remaining < 56 { 64 } else { 128 };
    padding[padded_len - 8..padded_len].copy_from_slice(&bit_length.to_be_bytes());
    for block in padding[..padded_len].as_chunks::<64>().0 {
        sha256_compress(&mut state, block);
    }

    let mut hash = String::with_capacity(64);
    for word in state {
        write!(&mut hash, "{word:08x}").expect("écriture dans une chaîne");
    }
    Ok(hash)
}

fn finish_package(staging: &Staging, release: &Path, name: &str) -> Result<(), String> {
    let checksum_name = format!("{name}.sha256");
    let hash = sha256(&staging.0.join(name))?;
    fs::write(staging.0.join(&checksum_name), format!("{hash}  {name}\n"))
        .map_err(|e| format!("écriture de {checksum_name} : {e}"))?;
    for file in [name, &checksum_name] {
        let output = release.join(file);
        fs::rename(staging.0.join(file), &output)
            .map_err(|e| format!("création de {} : {e}", output.display()))?;
        println!("Fichier créé : {}", output.display());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn package_macos(root: &Path, release: &Path) -> Result<(), String> {
    if !cfg!(target_arch = "aarch64") {
        return Err("package-macos requiert macOS ARM64".into());
    }

    let app = bundle_macos(root, release)?;
    let staging = Staging::new(release)?;
    let volume = staging.0.join("volume");
    fs::create_dir(&volume).map_err(|e| format!("création du dossier du DMG : {e}"))?;
    run_command(
        Command::new("ditto")
            .arg(app)
            .arg(volume.join("Imagine.app")),
    )?;
    std::os::unix::fs::symlink("/Applications", volume.join("Applications"))
        .map_err(|e| format!("création du lien Applications : {e}"))?;
    let name = format!("Imagine-{VERSION}-macos-arm64.dmg");
    let dmg = staging.0.join(&name);
    if let Err(e) = run_command(
        Command::new("hdiutil")
            .args(["create", "-volname", "Imagine", "-srcfolder"])
            .arg(&volume)
            .args(["-ov", "-format", "UDZO"])
            .arg(&dmg),
    ) {
        // La création depuis un dossier peut nécessiter un périphérique disque intermédiaire.
        eprintln!("{e}. Création d’une image HFS+ sans montage intermédiaire.");
        let raw = staging.0.join("intermediate.dmg");
        run_command(
            Command::new("hdiutil")
                .args(["makehybrid", "-hfs", "-hfs-volume-name", "Imagine", "-o"])
                .arg(&raw)
                .arg(&volume),
        )?;
        run_command(
            Command::new("hdiutil")
                .arg("convert")
                .arg(raw)
                .args(["-ov", "-format", "UDZO", "-o"])
                .arg(dmg),
        )?;
    }
    finish_package(&staging, release, &name)
}

#[cfg(not(target_os = "macos"))]
fn package_macos(_: &Path, _: &Path) -> Result<(), String> {
    Err("package-macos requiert macOS ARM64".into())
}

fn package_windows(root: &Path, release: &Path) -> Result<(), String> {
    if cfg!(windows) && !cfg!(target_arch = "x86_64") {
        return Err("package-windows requiert Windows x64".into());
    }
    let bin = if cfg!(windows) {
        release_binary(root, release, "imagine-app.exe")?
    } else {
        let bin = release.join("imagine-app.exe");
        if !bin.is_file() {
            return Err(
                "package-windows requiert un binaire imagine-app.exe compilé pour Windows x64"
                    .into(),
            );
        }
        bin
    };
    let staging = Staging::new(release)?;
    let stem = format!("Imagine-{VERSION}-windows-x64");
    let folder = staging.0.join(&stem);
    fs::create_dir(&folder).map_err(|e| format!("création de {stem} : {e}"))?;
    let exe = format!("{stem}.exe");
    let standalone = staging.0.join(&exe);
    fs::copy(bin, &standalone).map_err(|e| format!("copie de {exe} : {e}"))?;
    fs::copy(standalone, folder.join("Imagine.exe"))
        .map_err(|e| format!("copie de Imagine.exe : {e}"))?;

    let zip = format!("{stem}.zip");
    if cfg!(windows) {
        run_command(
            Command::new("tar.exe")
                .args(["-a", "-c", "-f"])
                .arg(staging.0.join(&zip))
                .arg("-C")
                .arg(&staging.0)
                .arg(&stem),
        )?;
    } else {
        run_command(
            Command::new("zip")
                .args(["-r", &zip, &stem])
                .current_dir(&staging.0),
        )?;
    }
    finish_package(&staging, release, &exe)?;
    finish_package(&staging, release, &zip)
}

fn main() {
    let result = match parse_args(std::env::args().skip(1)) {
        Ok(Cmd::Help) => {
            print!("{USAGE}");
            Ok(())
        }
        Ok(Cmd::BenchRam(o)) => bench_ram(&o),
        Ok(Cmd::BundleMacos) => {
            with_packaging_lock(|root, release| bundle_macos(root, release).map(drop))
        }
        Ok(Cmd::PackageMacos) => with_packaging_lock(package_macos),
        Ok(Cmd::PackageWindows) => with_packaging_lock(package_windows),
        Err(e) => Err(format!("{e}\n\n{USAGE}")),
    };
    if let Err(e) = result {
        eprintln!("erreur : {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parse_help_and_default() {
        assert_eq!(parse_args(args(&[])), Ok(Cmd::Help));
        assert_eq!(parse_args(args(&["help"])), Ok(Cmd::Help));
    }

    #[test]
    fn parse_bench_ram() {
        assert_eq!(
            parse_args(args(&["bench-ram"])),
            Ok(Cmd::BenchRam(BenchOpts {
                csv: None,
                duration_secs: 5,
                launch: false
            }))
        );
        assert_eq!(
            parse_args(args(&[
                "bench-ram",
                "--csv",
                "a.csv",
                "--duration-secs",
                "9",
                "--launch-imagine"
            ])),
            Ok(Cmd::BenchRam(BenchOpts {
                csv: Some(PathBuf::from("a.csv")),
                duration_secs: 9,
                launch: true
            }))
        );
    }

    #[test]
    fn parse_errors() {
        assert!(parse_args(args(&["bench-ram", "--csv"])).is_err());
        assert!(parse_args(args(&["bench-ram", "--duration-secs", "x"])).is_err());
        assert!(parse_args(args(&["bench-ram", "--nope"])).is_err());
        assert!(parse_args(args(&["zzz"])).is_err());
        assert_eq!(parse_args(args(&["bundle-macos"])), Ok(Cmd::BundleMacos));
        assert!(parse_args(args(&["bundle-macos", "x"])).is_err());
    }

    #[test]
    fn parse_package_commands() {
        for (name, command) in [
            ("package-macos", Cmd::PackageMacos),
            ("package-windows", Cmd::PackageWindows),
        ] {
            assert_eq!(parse_args(args(&[name])), Ok(command));
            assert!(parse_args(args(&[name, "x"])).is_err());
        }
    }

    #[test]
    fn plist_contents() {
        let p = info_plist();
        for needle in [
            "dev.imagine.browser",
            "<key>NSHighResolutionCapable</key>\n    <true/>",
            "<key>NSSupportsAutomaticGraphicsSwitching</key>\n    <true/>",
            "<key>LSMinimumSystemVersion</key>\n    <string>13.0</string>",
            "<key>NSAppTransportSecurity</key>\n    <dict>\n        <key>NSAllowsArbitraryLoads</key>\n        <false/>",
            "<key>CFBundleName</key>\n    <string>Imagine</string>",
            "<key>CFBundleDisplayName</key>\n    <string>Imagine</string>",
            "<key>CFBundleExecutable</key>\n    <string>imagine-app</string>",
            "<key>CFBundlePackageType</key>\n    <string>APPL</string>",
            "<key>CFBundleIconFile</key>\n    <string>Imagine</string>",
            &format!("<key>CFBundleVersion</key>\n    <string>{VERSION}</string>"),
            &format!("<key>CFBundleShortVersionString</key>\n    <string>{VERSION}</string>"),
            "<key>CFBundleURLTypes</key>\n    <array>",
            "<key>CFBundleURLName</key>\n            <string>Web site URL</string>",
            "<key>CFBundleURLSchemes</key>\n            <array>\n                <string>http</string>\n                <string>https</string>",
            "<key>CFBundleDocumentTypes</key>\n    <array>\n        <dict>\n            <key>CFBundleTypeName</key>\n            <string>HTML document</string>\n            <key>CFBundleTypeRole</key>\n            <string>Viewer</string>",
            "<key>LSItemContentTypes</key>\n            <array>\n                <string>public.html</string>\n                <string>public.xhtml</string>",
        ] {
            assert!(p.contains(needle), "manquant : {needle}");
        }
    }

    #[test]
    fn sha256_known_vectors() {
        let staging = Staging::new(&std::env::temp_dir()).unwrap();
        let artifact = staging.0.join("vecteur-sha256");
        for (input, expected) in [
            (
                b"".as_slice(),
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                &vec![b'a'; 1_000_000],
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
            ),
        ] {
            fs::write(&artifact, input).unwrap();
            assert_eq!(
                sha256(&artifact).unwrap(),
                expected,
                "{} octets",
                input.len()
            );
        }
    }

    #[test]
    fn sha256_and_checksum_file() {
        let output = Staging::new(&std::env::temp_dir()).unwrap();
        let staging = Staging::new(&output.0).unwrap();
        let name = "Imagine (exemple).zip";
        let artifact = staging.0.join(name);
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        fs::write(&artifact, b"abc").unwrap();
        assert_eq!(sha256(&artifact).unwrap(), expected);

        finish_package(&staging, &output.0, name).unwrap();
        assert_eq!(fs::read(output.0.join(name)).unwrap(), b"abc");
        assert_eq!(
            fs::read_to_string(output.0.join(format!("{name}.sha256"))).unwrap(),
            format!("{expected}  {name}\n")
        );
    }

    #[test]
    fn csv_format() {
        let rows = vec![
            Measure {
                timestamp_ms: 42,
                target: "a,b".into(),
                processes: 2,
                bytes: 1024 * 1024,
            },
            Measure {
                timestamp_ms: 43,
                target: "x".into(),
                processes: 1,
                bytes: 10,
            },
        ];
        let csv = format_csv(&rows);
        let lines: Vec<_> = csv.lines().collect();
        assert_eq!(lines[0], "timestamp_ms,target,processes,bytes,human");
        assert_eq!(lines[1], "42,\"a,b\",2,1048576,1.0 Mo");
        assert_eq!(lines[2], "43,x,1,10,10 o");
    }

    #[test]
    fn ps_parsing_and_aggregate() {
        let out = "  PID   RSS COMM\n 1 100 /sbin/launchd\n 2 200 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome\n 3 50 /Applications/Google Chrome.app/x/Google Chrome Helper\n";
        let procs = parse_ps(out);
        assert_eq!(procs.len(), 3);
        let m = aggregate(&procs, "Google Chrome", "Chrome").unwrap();
        assert_eq!((m.processes, m.bytes), (2, 250 * 1024));
        assert!(aggregate(&procs, "imagine-app", "x").is_none());
    }

    #[test]
    fn table_renders() {
        let t = format_table(&[Measure {
            timestamp_ms: 0,
            target: "imagine-app".into(),
            processes: 1,
            bytes: 2048,
        }]);
        assert!(t.contains("Cible") && t.contains("imagine-app") && t.contains("2 Ko"));
    }
}
