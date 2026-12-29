#![cfg_attr(
    all(target_os = "windows", not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]
//! Imagine : navigateur léger (assemblage GPU + WebView + Reader + Omnibox).

mod app;
mod compact;
mod ctxmenu;
mod extensions;
mod motion;
mod shortcuts;
mod split_anim;
mod tabs;
mod updater;

use imagine_core::InternalPage;
use winit::event_loop::EventLoop;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub smoke_test: bool,
    pub onboarding: bool,
    pub restore_session: bool,
    pub url: Option<String>,
}

impl Args {
    pub fn opens_onboarding(&self, has_settings: bool, onboarding_completed: bool) -> bool {
        self.onboarding
            || (!self.restore_session
                && (self.url.as_deref().and_then(InternalPage::from_url)
                    == Some(InternalPage::Welcome)
                    || (!self.smoke_test
                        && self.url.is_none()
                        && (!has_settings || !onboarding_completed))))
    }
}

pub fn parse_args<I: IntoIterator<Item = String>>(it: I) -> Args {
    let mut args = Args::default();
    let mut it = it.into_iter().peekable();
    while let Some(a) = it.next() {
        if a == "--smoke-test" {
            args.smoke_test = true;
        } else if a == "--onboarding" {
            args.onboarding = true;
        } else if a == "--restore-session" {
            args.restore_session = true;
        } else if a == "--url" {
            args.url = it
                .next_if(|u| !u.starts_with("--"))
                .filter(|u| !u.trim().is_empty());
        } else if let Some(u) = a.strip_prefix("--url=") {
            args.url = Some(u.to_string()).filter(|u| !u.trim().is_empty());
        } else if InternalPage::from_url(&a) == Some(InternalPage::Welcome) {
            args.url = Some(a);
        }
    }
    #[cfg(target_os = "windows")]
    if let Some(value) = &mut args.url {
        // Windows passe un chemin local comme %1 pour les associations .htm et .html.
        let path = std::path::Path::new(value);
        let is_html = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("htm") || ext.eq_ignore_ascii_case("html"));
        if is_html {
            if let Ok(url) = url::Url::from_file_path(path) {
                *value = url.into();
            }
        }
    }
    args
}

/// Silencieux sans `RUST_LOG` (erreurs seulement) ; sinon le niveau demandé (défaut `info`).
fn init_tracing() {
    let level = match std::env::var("RUST_LOG") {
        Err(_) => tracing::Level::ERROR,
        Ok(v) => {
            let last = v
                .rsplit(',')
                .next()
                .unwrap_or("")
                .rsplit('=')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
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
    if !args.smoke_test {
        updater::cleanup_stale_staging_dirs();
    }
    let event_loop = match EventLoop::<app::UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("impossible de créer la boucle d'événements : {e}");
            std::process::exit(1);
        }
    };
    let proxy = event_loop.create_proxy();
    let mut app = app::App::new(args, proxy);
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
    fn parses_onboarding_and_welcome_url() {
        assert!(p(&["--onboarding"]).onboarding);
        assert!(p(&["--url", "--onboarding"]).onboarding);
        let args = p(&["--onboarding", "--smoke-test", "--url", "imagine://welcome"]);
        assert!(args.onboarding && args.smoke_test);
        assert_eq!(args.url.as_deref(), Some("imagine://welcome"));
        assert_eq!(
            p(&["imagine://welcome"]).url.as_deref(),
            Some("imagine://welcome")
        );
    }

    #[test]
    fn onboarding_startup_respects_saved_settings_and_explicit_requests() {
        assert!(p(&[]).opens_onboarding(false, false));
        assert!(p(&[]).opens_onboarding(true, false));
        assert!(!p(&[]).opens_onboarding(true, true));
        assert!(!p(&["--smoke-test"]).opens_onboarding(false, false));
        assert!(!p(&["--url=https://example.org"]).opens_onboarding(false, false));
        assert!(p(&["--onboarding"]).opens_onboarding(true, true));
        assert!(p(&["--url=IMAGINE://WELCOME/"]).opens_onboarding(true, true));
    }

    #[test]
    fn restore_session_only_opens_onboarding_when_explicitly_requested() {
        let args = p(&["--url", "--restore-session"]);
        assert!(args.restore_session);
        assert_eq!(args.url, None);
        assert!(!args.opens_onboarding(false, false));
        assert!(!p(&["--restore-session", "imagine://welcome"]).opens_onboarding(true, true));
        assert!(p(&["--restore-session", "--onboarding"]).opens_onboarding(true, true));
    }

    #[test]
    fn parses_flags() {
        assert_eq!(p(&[]), Args::default());
        assert!(p(&["--smoke-test"]).smoke_test);
        assert_eq!(
            p(&["--url", "https://a.com"]).url.as_deref(),
            Some("https://a.com")
        );
        assert_eq!(
            p(&["--url=b.com", "--smoke-test"]),
            Args {
                smoke_test: true,
                onboarding: false,
                restore_session: false,
                url: Some("b.com".into())
            }
        );
        assert_eq!(p(&["--url"]).url, None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn opens_registered_html_files_as_local_urls() {
        let args = p(&["--url", r"C:\Documents Imagine\page.HTML"]);
        assert_eq!(
            args.url.as_deref(),
            Some("file:///C:/Documents%20Imagine/page.HTML")
        );
        assert!(!args.opens_onboarding(false, false));
    }
}
