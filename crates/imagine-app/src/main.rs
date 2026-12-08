//! Imagine : navigateur léger (assemblage GPU + WebView + Reader + Omnibox).

mod app;
mod ctxmenu;
mod shortcuts;
mod tabs;

use winit::event_loop::EventLoop;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub smoke_test: bool,
    pub url: Option<String>,
}

pub fn parse_args<I: IntoIterator<Item = String>>(it: I) -> Args {
    let mut args = Args::default();
    let mut it = it.into_iter();
    while let Some(a) = it.next() {
        if a == "--smoke-test" {
            args.smoke_test = true;
        } else if a == "--url" {
            args.url = it.next().filter(|u| !u.trim().is_empty());
        } else if let Some(u) = a.strip_prefix("--url=") {
            args.url = Some(u.to_string()).filter(|u| !u.trim().is_empty());
        }
    }
    args
}

/// Silencieux sans `RUST_LOG` (erreurs seulement) ; sinon le niveau demandé (défaut `info`).
fn init_tracing() {
    let level = match std::env::var("RUST_LOG") {
        Err(_) => tracing::Level::ERROR,
        Ok(v) => {
            let last = v.rsplit(',').next().unwrap_or("").rsplit('=').next().unwrap_or("").trim().to_ascii_lowercase();
            match last.as_str() {
                "trace" => tracing::Level::TRACE,
                "debug" => tracing::Level::DEBUG,
                "warn" => tracing::Level::WARN,
                "error" => tracing::Level::ERROR,
                _ => tracing::Level::INFO,
            }
        }
    };
    tracing_subscriber::fmt().with_max_level(level).init();
}

fn main() {
    std::panic::set_hook(Box::new(|info| eprintln!("Imagine : {info}")));
    init_tracing();
    let args = parse_args(std::env::args().skip(1));
    let event_loop = match EventLoop::new() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("impossible de créer la boucle d'événements : {e}");
            std::process::exit(1);
        }
    };
    let mut app = app::App::new(args);
    if let Err(e) = event_loop.run_app(&mut app) {
        eprintln!("erreur de la boucle d'événements : {e}");
        std::process::exit(1);
    }
    if app.failed() {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(v: &[&str]) -> Args {
        parse_args(v.iter().map(|s| s.to_string()))
    }

    #[test]
    fn parses_flags() {
        assert_eq!(p(&[]), Args::default());
        assert!(p(&["--smoke-test"]).smoke_test);
        assert_eq!(p(&["--url", "https://a.com"]).url.as_deref(), Some("https://a.com"));
        assert_eq!(p(&["--url=b.com", "--smoke-test"]), Args { smoke_test: true, url: Some("b.com".into()) });
        assert_eq!(p(&["--url"]).url, None);
    }
}
