//! Outillage de développement : `bench-ram` et `bundle-macos`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use imagine_platform::{format_bytes, now_ms, sample_memory};

const USAGE: &str = "xtask — outillage Imagine

USAGE:
  cargo run -p xtask -- <commande>

COMMANDES:
  help                         affiche cet usage
  bench-ram [--csv <path>] [--duration-secs <n>] [--launch-imagine]
                               mesure la RAM (processus courant, Chrome, imagine-app)
  bundle-macos                 construit target/release/Imagine.app
";

#[derive(Debug, PartialEq, Eq)]
enum Cmd {
    Help,
    BenchRam(BenchOpts),
    BundleMacos,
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
        Some("bundle-macos") => match it.next() {
            None => Ok(Cmd::BundleMacos),
            Some(x) => Err(format!("argument inattendu : {x}")),
        },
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
                        o.duration_secs = v
                            .parse()
                            .map_err(|_| format!("durée invalide : {v}"))?;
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
            csv_field(&format_bytes(r.bytes))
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
    let m: Vec<_> = procs.iter().filter(|(_, _, c)| c.contains(needle)).collect();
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

// ---------------------------------------------------------------- bundle

fn info_plist() -> String {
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
    <key>CFBundleExecutable</key>
    <string>imagine-app</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleVersion</key>
    <string>0.1.0</string>
    <key>CFBundleShortVersionString</key>
    <string>0.1.0</string>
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
    .to_string()
}

fn bundle_macos() -> Result<(), String> {
    let root = workspace_root();
    let bin = root.join("target/release/imagine-app");
    if !bin.is_file() {
        println!("imagine-app absent : cargo build --release -p imagine-app");
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let st = Command::new(cargo)
            .args(["build", "--release", "-p", "imagine-app"])
            .current_dir(&root)
            .status()
            .map_err(|e| format!("cargo build impossible : {e}"))?;
        if !st.success() {
            return Err("cargo build --release -p imagine-app a échoué".into());
        }
    }
    let app = root.join("target/release/Imagine.app");
    let macos = app.join("Contents/MacOS");
    fs::create_dir_all(&macos).map_err(|e| e.to_string())?;
    fs::copy(&bin, macos.join("imagine-app")).map_err(|e| format!("copie du binaire : {e}"))?;
    fs::write(app.join("Contents/Info.plist"), info_plist()).map_err(|e| e.to_string())?;
    println!("Bundle créé : {}", app.display());
    Ok(())
}

fn main() {
    let result = match parse_args(std::env::args().skip(1)) {
        Ok(Cmd::Help) => {
            print!("{USAGE}");
            Ok(())
        }
        Ok(Cmd::BenchRam(o)) => bench_ram(&o),
        Ok(Cmd::BundleMacos) => bundle_macos(),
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
    fn plist_contents() {
        let p = info_plist();
        for needle in [
            "dev.imagine.browser",
            "<key>NSHighResolutionCapable</key>\n    <true/>",
            "<key>NSSupportsAutomaticGraphicsSwitching</key>\n    <true/>",
            "<key>LSMinimumSystemVersion</key>\n    <string>13.0</string>",
            "NSAppTransportSecurity",
            "<string>imagine-app</string>",
        ] {
            assert!(p.contains(needle), "manquant : {needle}");
        }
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
