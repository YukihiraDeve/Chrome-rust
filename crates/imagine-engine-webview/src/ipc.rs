//! Parsing des messages IPC envoyés par le script d'initialisation.

use imagine_core::{PipDragMode, TabId};
use imagine_engine::{EngineEvent, PipAction};

#[derive(Debug, Clone, PartialEq)]
pub enum IpcMessage {
    PaneFocus,
    Audio {
        playing: bool,
    },
    Fullscreen {
        active: bool,
    },
    Pip(PipAction),
    VideoPresence {
        present: bool,
    },
    FormDirty {
        dirty: bool,
    },
    FindResults {
        current: usize,
        total: usize,
    },
    Scroll {
        y: f64,
    },
    ChromeScroll {
        reading: bool,
    },
    Nav {
        can_back: bool,
        can_forward: bool,
    },
    Credentials {
        origin: String,
        username: String,
        password: String,
    },
    Shortcut {
        key: String,
        meta: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    ContextMenu {
        x: f32,
        y: f32,
        link_url: Option<String>,
        selection_text: Option<String>,
        image_url: Option<String>,
        is_editable: bool,
        spell_word: Option<String>,
    },
}

pub fn parse_ipc_message(body: &str) -> Option<IpcMessage> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let flag = |k: &str| v.get(k).and_then(serde_json::Value::as_bool);
    match v.get("type")?.as_str()? {
        "pane_focus" => Some(IpcMessage::PaneFocus),
        "audio" => Some(IpcMessage::Audio {
            playing: flag("playing")?,
        }),
        "fullscreen" => Some(IpcMessage::Fullscreen {
            active: flag("active")?,
        }),
        "pip" => Some(IpcMessage::Pip(match v.get("action")?.as_str()? {
            "enter" => PipAction::Enter,
            "aspect" => {
                const MAX_VIDEO_DIMENSION: u32 = 32_768;
                let dimension = |key| {
                    let value = u32::try_from(v.get(key)?.as_u64()?).ok()?;
                    (1..=MAX_VIDEO_DIMENSION).contains(&value).then_some(value)
                };
                PipAction::AspectRatio {
                    width: dimension("width")?,
                    height: dimension("height")?,
                }
            }
            "exit" => PipAction::Exit,
            "focus-tab" => PipAction::FocusTab,
            "close" => PipAction::Close,
            "corner" => PipAction::NextCorner,
            "toggle-detach" => PipAction::ToggleDetach,
            "drag-start" => PipAction::DragStart(match v.get("mode")?.as_str()? {
                "move" => PipDragMode::Move,
                "n" => PipDragMode::North,
                "s" => PipDragMode::South,
                "e" => PipDragMode::East,
                "w" => PipDragMode::West,
                "nw" => PipDragMode::NorthWest,
                "ne" => PipDragMode::NorthEast,
                "sw" => PipDragMode::SouthWest,
                "se" => PipDragMode::SouthEast,
                _ => return None,
            }),
            "drag-move" => {
                let delta = |key| {
                    let value = v.get(key)?.as_f64()?;
                    (value.is_finite() && value.abs() <= 100_000.0).then_some(value as f32)
                };
                PipAction::DragMove {
                    dx: delta("dx")?,
                    dy: delta("dy")?,
                }
            }
            "drag-end" => PipAction::DragEnd,
            "unavailable" => PipAction::Unavailable,
            _ => return None,
        })),
        "video" => Some(IpcMessage::VideoPresence {
            present: flag("present")?,
        }),
        "form_dirty" => Some(IpcMessage::FormDirty {
            dirty: flag("dirty")?,
        }),
        "find_results" => {
            let count = |k: &str| usize::try_from(v.get(k)?.as_u64()?).ok();
            let current = count("current")?;
            let total = count("total")?;
            (current <= total && (current == 0) == (total == 0))
                .then_some(IpcMessage::FindResults { current, total })
        }
        "scroll" => {
            let y = v.get("y")?.as_f64()?;
            y.is_finite()
                .then_some(IpcMessage::Scroll { y: y.max(0.0) })
        }
        "chrome_scroll" => Some(IpcMessage::ChromeScroll {
            reading: flag("reading")?,
        }),
        "nav" => Some(IpcMessage::Nav {
            can_back: flag("canBack")?,
            can_forward: flag("canForward")?,
        }),
        "credentials" => {
            let text = |k: &str| {
                v.get(k)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            };
            let origin = text("origin")?;
            let username = text("username")?;
            let password = text("password")?;
            let http = origin.starts_with("http://") || origin.starts_with("https://");
            (http && !username.is_empty() && !password.is_empty()).then_some(
                IpcMessage::Credentials {
                    origin,
                    username,
                    password,
                },
            )
        }
        "shortcut" => {
            let key = v.get("key")?.as_str()?.to_owned();
            let f = |k: &str| flag(k).unwrap_or(false);
            (!key.is_empty()).then_some(IpcMessage::Shortcut {
                key,
                meta: f("meta"),
                ctrl: f("ctrl"),
                shift: f("shift"),
                alt: f("alt"),
            })
        }
        "contextmenu" => {
            let text = |k: &str| {
                v.get(k)
                    .and_then(serde_json::Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            };
            let coord = |k: &str| {
                let n = v.get(k).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
                if n.is_finite() {
                    n as f32
                } else {
                    0.0
                }
            };
            let is_editable = flag("editable").unwrap_or(false);
            Some(IpcMessage::ContextMenu {
                x: coord("x"),
                y: coord("y"),
                link_url: text("link"),
                selection_text: text("selection"),
                image_url: text("image"),
                is_editable,
                spell_word: text("spellWord")
                    .filter(|word| is_editable && word.chars().count() <= 64),
            })
        }
        _ => None,
    }
}

/// Origine exacte `schéma://hôte[:port]` d'une URL http(s) fournie par le moteur natif
/// (port par défaut omis, hôte ASCII en minuscules). Tout autre schéma, origine opaque
/// ou URL invalide donne `None`, ce qui refuse les messages sensibles.
pub(crate) fn native_http_origin(raw: &str) -> Option<String> {
    let url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// URL d'un document `file:` sans fragment (le fragment ne change pas de document).
/// Tout autre schéma ou URL invalide donne `None`.
pub(crate) fn native_file_document(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if url.scheme() != "file" {
        return None;
    }
    url.set_fragment(None);
    Some(url.into())
}

/// `about:blank` au sens WHATWG (requête et fragment ignorés). `about:srcdoc` et les autres
/// pages `about:` ne sont pas concernés.
fn is_about_blank(raw: &str) -> bool {
    url::Url::parse(raw.trim()).is_ok_and(|url| url.scheme() == "about" && url.path() == "blank")
}

/// Document principal relevé à sa validation native (`PageLoadEvent` de wry, qui ne
/// concerne que le cadre principal). C'est la référence des messages sensibles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MainDocument {
    /// Origine exacte `schéma://hôte[:port]` d'un document http(s).
    Http(String),
    /// URL complète (sans fragment) d'un document local : l'origine `file:` est opaque.
    File(String),
    /// `about:blank` : origine nulle, seule l'identité native du cadre principal compte.
    Blank,
}

impl MainDocument {
    /// Tout autre schéma (data:, blob:, about:srcdoc, schéma interne…) : aucun privilège.
    pub(crate) fn from_native_url(raw: &str) -> Option<Self> {
        if let Some(origin) = native_http_origin(raw) {
            Some(Self::Http(origin))
        } else if let Some(file) = native_file_document(raw) {
            Some(Self::File(file))
        } else {
            is_about_blank(raw).then_some(Self::Blank)
        }
    }
}

/// Émetteur d'un message tel que le moteur natif le décrit, jamais tel que le script le déclare.
#[derive(Clone, Copy, Debug)]
pub(crate) struct IpcSource<'a> {
    /// URL du document émetteur fournie par le moteur.
    pub url: &'a str,
    /// Vrai seulement si le moteur prouve que l'émetteur est le cadre principal de *cette* vue
    /// (WKWebView : `WKFrameInfo.isMainFrame` et `webView` ; WebView2 : `WebMessageReceived`
    /// du `CoreWebView2`, réservé au document principal). Faux si l'information manque.
    pub main_frame: bool,
}

/// Messages qui déclenchent une action du navigateur ou transportent des identifiants :
/// on vérifie l’origine native, sans pouvoir distinguer deux scripts de même origine.
fn requires_main_origin(message: &IpcMessage) -> bool {
    matches!(
        message,
        IpcMessage::Credentials { .. }
            | IpcMessage::Shortcut { .. }
            | IpcMessage::ContextMenu { .. }
            | IpcMessage::Pip(_)
    )
}

/// La source correspond-elle au document principal validé ?
/// - http(s) : même origine exacte (règle historique, indépendante du cadre) ;
/// - `file:` : cadre principal prouvé nativement et même URL hors fragment ;
/// - `about:blank` : cadre principal prouvé nativement et source `about:blank`.
///
/// Une origine nulle ou une URL sentinelle ne suffit jamais sans la preuve native du cadre.
fn source_matches_main_document(source: IpcSource<'_>, main: &MainDocument) -> bool {
    match main {
        MainDocument::Http(origin) => native_http_origin(source.url).as_ref() == Some(origin),
        MainDocument::File(document) => {
            source.main_frame && native_file_document(source.url).as_ref() == Some(document)
        }
        MainDocument::Blank => source.main_frame && is_about_blank(source.url),
    }
}

/// Point d'entrée du gestionnaire IPC. `source` décrit le document émetteur selon le moteur
/// (WKWebView : requête du cadre émetteur ; WebView2 : `Source` du document principal),
/// `main_document` le document principal relevé à sa validation native (`PageLoadEvent`).
/// Le contenu du message n'est jamais la preuve d'autorisation : pour un message sensible,
/// la source doit correspondre au document principal (voir `source_matches_main_document`),
/// et l'origine déclarée d'identifiants doit être identique à l'origine http(s) du document.
/// Source absente ou incohérente, document principal inconnu ou opaque : refus.
pub(crate) fn authorize_ipc_message(
    source: Option<IpcSource<'_>>,
    main_document: Option<&MainDocument>,
    body: &str,
) -> Option<IpcMessage> {
    let message = parse_ipc_message(body)?;
    if !requires_main_origin(&message) {
        return Some(message);
    }
    let (source, main) = (source?, main_document?);
    if !source_matches_main_document(source, main) {
        return None;
    }
    let MainDocument::Http(source) = main else {
        // Documents locaux et about:blank : commandes de l'interface, jamais d'identifiants.
        return (!matches!(message, IpcMessage::Credentials { .. })).then_some(message);
    };
    let source = source.clone();
    match message {
        IpcMessage::Credentials {
            origin,
            username,
            password,
        } => (origin == source).then_some(IpcMessage::Credentials {
            origin: source,
            username,
            password,
        }),
        other => Some(other),
    }
}

impl IpcMessage {
    pub fn into_event(self, tab: TabId) -> EngineEvent {
        match self {
            IpcMessage::PaneFocus => EngineEvent::PaneActivated { tab },
            IpcMessage::Audio { playing } => EngineEvent::AudioPlaying { tab, playing },
            IpcMessage::Fullscreen { active } => EngineEvent::FullscreenChanged { tab, active },
            IpcMessage::Pip(action) => EngineEvent::Pip(action),
            IpcMessage::VideoPresence { present } => EngineEvent::VideoPresenceChanged(present),
            IpcMessage::FormDirty { dirty } => EngineEvent::FormDirty { tab, dirty },
            IpcMessage::FindResults { current, total } => EngineEvent::FindResults {
                tab,
                current,
                total,
            },
            IpcMessage::Scroll { y } => EngineEvent::ScrollChanged { tab, scroll_y: y },
            IpcMessage::ChromeScroll { reading } => EngineEvent::ChromeScrollState { tab, reading },
            IpcMessage::Nav {
                can_back,
                can_forward,
            } => EngineEvent::NavigationState {
                tab,
                can_go_back: can_back,
                can_go_forward: can_forward,
            },
            IpcMessage::Credentials {
                origin,
                username,
                password,
            } => EngineEvent::CredentialsSubmitted {
                tab,
                origin,
                username,
                password,
            },
            IpcMessage::Shortcut {
                key,
                meta,
                ctrl,
                shift,
                alt,
            } => EngineEvent::ShortcutPressed {
                tab,
                key,
                meta,
                ctrl,
                shift,
                alt,
            },
            IpcMessage::ContextMenu {
                x,
                y,
                link_url,
                selection_text,
                image_url,
                is_editable,
                spell_word,
            } => EngineEvent::ContextMenuRequested {
                tab,
                x,
                y,
                link_url,
                selection_text,
                image_url,
                is_editable,
                spell_word,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BANK: &str = "https://bank.example";
    const CREDS: &str = r#"{"type":"credentials","origin":"https://bank.example","username":"alice","password":"pw"}"#;
    const SHORTCUT: &str = r#"{"type":"shortcut","key":"w","meta":true}"#;
    const PIP: &str = r#"{"type":"pip","action":"close"}"#;
    const MENU: &str = r#"{"type":"contextmenu","x":1,"y":2,"link":"https://evil.example/"}"#;
    const LOCAL: &str = "file:///tmp/a.html";

    /// Source sans preuve native de cadre principal (cas WKWebView via wry) et document
    /// principal relevé comme le fait le gestionnaire de chargement.
    fn auth(source: Option<&str>, main: Option<&str>, body: &str) -> Option<IpcMessage> {
        let main = main.and_then(MainDocument::from_native_url);
        let source = source.map(|url| IpcSource {
            url,
            main_frame: false,
        });
        authorize_ipc_message(source, main.as_ref(), body)
    }

    /// Source dont le moteur a prouvé (ou non) qu'elle est le cadre principal de la vue.
    fn auth_frame(source: &str, main_frame: bool, main: &str, body: &str) -> Option<IpcMessage> {
        let main = MainDocument::from_native_url(main);
        authorize_ipc_message(
            Some(IpcSource {
                url: source,
                main_frame,
            }),
            main.as_ref(),
            body,
        )
    }

    #[test]
    fn main_document_classifies_native_urls_and_grants_nothing_to_opaque_schemes() {
        assert_eq!(
            MainDocument::from_native_url("https://Bank.example/x"),
            Some(MainDocument::Http(BANK.into()))
        );
        assert_eq!(
            MainDocument::from_native_url("file:///Users/x/My%20Doc.html?v=1#top"),
            Some(MainDocument::File(
                "file:///Users/x/My%20Doc.html?v=1".into()
            ))
        );
        assert_eq!(
            MainDocument::from_native_url("file:///C:/x/a.html"),
            Some(MainDocument::File("file:///C:/x/a.html".into()))
        );
        for blank in [
            "about:blank",
            " about:blank ",
            "about:blank#x",
            "about:blank?q",
        ] {
            assert_eq!(
                MainDocument::from_native_url(blank),
                Some(MainDocument::Blank),
                "{blank}"
            );
        }
        for raw in [
            "",
            "null",
            "about:srcdoc",
            "about:blankx",
            "about:",
            "data:text/html,x",
            "blob:https://bank.example/0f1e",
            "javascript:alert(1)",
            "imagine://settings",
            "garbage",
        ] {
            assert_eq!(MainDocument::from_native_url(raw), None, "{raw}");
        }
    }

    #[test]
    fn local_main_document_accepts_ui_commands_only_from_its_native_main_frame() {
        for body in [SHORTCUT, PIP, MENU] {
            assert!(auth_frame(LOCAL, true, LOCAL, body).is_some(), "{body}");
            // Le fragment ne change pas de document.
            assert!(
                auth_frame("file:///tmp/a.html#s2", true, "file:///tmp/a.html#s1", body).is_some()
            );
            // Même URL sans preuve native du cadre principal (sous-cadre, canal wry WKWebView).
            assert_eq!(auth_frame(LOCAL, false, LOCAL, body), None, "{body}");
            // Autre document local, même dans le cadre principal (message d'un document précédent).
            assert_eq!(auth_frame("file:///tmp/b.html", true, LOCAL, body), None);
            assert_eq!(auth_frame("file:///tmp/a.html?x", true, LOCAL, body), None);
            // Cadre principal d'une autre nature que le document validé.
            for source in [
                "about:blank",
                "https://bank.example/",
                "data:text/html,x",
                "null",
                "",
            ] {
                assert_eq!(auth_frame(source, true, LOCAL, body), None, "{source}");
            }
            // Une page http(s) n'accepte pas de source locale, même déclarée principale.
            assert_eq!(auth_frame(LOCAL, true, BANK, body), None);
            // Source absente ou document principal non validé : refus.
            assert_eq!(auth(None, Some(LOCAL), body), None);
            assert_eq!(
                authorize_ipc_message(
                    Some(IpcSource {
                        url: LOCAL,
                        main_frame: true
                    }),
                    None,
                    body
                ),
                None
            );
        }
        // Jamais d'identifiants pour une origine opaque, même déclarée « file:// » ou « null ».
        for declared in ["file://", "null", LOCAL, BANK] {
            let body = format!(
                r#"{{"type":"credentials","origin":"{declared}","username":"a","password":"b"}}"#
            );
            assert_eq!(auth_frame(LOCAL, true, LOCAL, &body), None, "{declared}");
        }
    }

    #[test]
    fn about_blank_requires_native_main_frame_identity_not_a_null_origin() {
        for body in [SHORTCUT, PIP, MENU] {
            assert!(
                auth_frame("about:blank", true, "about:blank", body).is_some(),
                "{body}"
            );
            // Sentinelle sans identité native : un sous-cadre about:blank l'enverrait aussi.
            assert_eq!(auth_frame("about:blank", false, "about:blank", body), None);
            for source in [
                "null",
                "about:srcdoc",
                "about:blankx",
                "",
                LOCAL,
                "https://bank.example/",
            ] {
                assert_eq!(
                    auth_frame(source, true, "about:blank", body),
                    None,
                    "{source}"
                );
            }
            // Cadre about:blank (même principal) dans une page http(s) ou locale : refus.
            assert_eq!(auth_frame("about:blank", true, BANK, body), None);
            assert_eq!(auth_frame("about:blank", true, LOCAL, body), None);
            // Document principal opaque non autorisé : aucun privilège, quelle que soit la source.
            for main in [
                "data:text/html,x",
                "about:srcdoc",
                "blob:https://bank.example/1",
            ] {
                assert_eq!(auth_frame(main, true, main, body), None, "{main}");
            }
        }
        let creds = r#"{"type":"credentials","origin":"null","username":"a","password":"b"}"#;
        assert_eq!(auth_frame("about:blank", true, "about:blank", creds), None);
    }

    #[test]
    fn https_rule_is_unchanged_by_the_native_main_frame_flag() {
        // La preuve de cadre principal n'élargit pas la règle d'origine http(s).
        assert_eq!(
            auth_frame("https://ads.example/", true, BANK, SHORTCUT),
            None
        );
        assert!(auth_frame("https://bank.example/x", true, BANK, CREDS).is_some());
        assert!(auth_frame("https://bank.example/x", false, BANK, CREDS).is_some());
        assert_eq!(
            auth_frame(
                "https://bank.example/x",
                true,
                BANK,
                &CREDS.replace(BANK, "null")
            ),
            None
        );
    }

    #[test]
    fn native_origin_normalizes_scheme_host_and_default_port_exactly() {
        assert_eq!(
            native_http_origin("https://Bank.EXAMPLE:443/a?b#c").as_deref(),
            Some(BANK)
        );
        assert_eq!(
            native_http_origin("https://u:p@bank.example/").as_deref(),
            Some(BANK)
        );
        assert_eq!(
            native_http_origin("http://bank.example:80/").as_deref(),
            Some("http://bank.example")
        );
        assert_eq!(
            native_http_origin("https://bank.example:8443/").as_deref(),
            Some("https://bank.example:8443")
        );
        for raw in [
            "",
            "  ",
            "not a url",
            "about:blank",
            "about:srcdoc",
            "data:text/html,x",
            "file:///tmp/a.html",
            "blob:https://bank.example/0f1e",
            "javascript:alert(1)",
        ] {
            assert_eq!(native_http_origin(raw), None, "{raw}");
        }
    }

    #[test]
    fn credentials_require_native_source_equal_to_main_frame_and_declared_origin() {
        let ok = auth(Some("https://bank.example/login?next=1"), Some(BANK), CREDS);
        assert_eq!(
            ok,
            Some(IpcMessage::Credentials {
                origin: BANK.into(),
                username: "alice".into(),
                password: "pw".into(),
            })
        );
        // Cadre tiers qui se déclare comme la banque : la source native le trahit.
        assert_eq!(
            auth(Some("https://ads.example/frame"), Some(BANK), CREDS),
            None
        );
        // Cadre tiers qui déclare sa propre origine dans une page de la banque.
        let ads = r#"{"type":"credentials","origin":"https://ads.example","username":"a","password":"b"}"#;
        assert_eq!(auth(Some("https://ads.example/"), Some(BANK), ads), None);
        // Document principal qui déclare une autre origine que la sienne.
        assert_eq!(
            auth(
                Some("https://ads.example/"),
                Some("https://ads.example"),
                CREDS
            ),
            None
        );
        // Port et schéma font partie de l'origine.
        assert_eq!(
            auth(Some("https://bank.example:8443/"), Some(BANK), CREDS),
            None
        );
        assert_eq!(auth(Some("http://bank.example/"), Some(BANK), CREDS), None);
        assert_eq!(
            auth(
                Some("http://bank.example/"),
                Some("http://bank.example"),
                CREDS
            ),
            None
        );
        // L'origine déclarée doit être la sérialisation exacte, pas une URL ou une variante.
        for declared in [
            "https://bank.example/",
            "https://BANK.example",
            "https://bank.example:443",
        ] {
            let body = format!(
                r#"{{"type":"credentials","origin":"{declared}","username":"a","password":"b"}}"#
            );
            assert_eq!(auth(Some(BANK), Some(BANK), &body), None, "{declared}");
        }
    }

    #[test]
    fn sensitive_messages_are_refused_without_a_coherent_native_source() {
        let pip = r#"{"type":"pip","action":"close"}"#;
        let menu = r#"{"type":"contextmenu","x":1,"y":2,"link":"https://evil.example/"}"#;
        for body in [CREDS, SHORTCUT, pip, menu] {
            assert_eq!(auth(None, Some(BANK), body), None, "{body}");
            assert_eq!(auth(Some(BANK), None, body), None, "{body}");
            assert_eq!(auth(Some("about:blank"), Some(BANK), body), None, "{body}");
            assert_eq!(auth(Some("garbage"), Some(BANK), body), None, "{body}");
            assert_eq!(auth(Some("https://ads.example/x"), Some(BANK), body), None);
        }
        for body in [SHORTCUT, pip, menu] {
            assert!(auth(Some("https://bank.example/x#y"), Some(BANK), body).is_some());
        }
    }

    #[test]
    fn signals_keep_flowing_and_malformed_messages_stay_refused() {
        let audio = r#"{"type":"audio","playing":true}"#;
        assert_eq!(
            auth(None, None, audio),
            Some(IpcMessage::Audio { playing: true })
        );
        assert_eq!(
            auth(
                Some("https://ads.example/"),
                Some(BANK),
                r#"{"type":"pane_focus"}"#
            ),
            Some(IpcMessage::PaneFocus)
        );
        let empty_pw = r#"{"type":"credentials","origin":"https://bank.example","username":"a","password":""}"#;
        for body in [
            "",
            "{",
            "null",
            r#"{"type":"shortcut","key":""}"#,
            r#"{"type":"unknown"}"#,
            empty_pw,
        ] {
            assert_eq!(auth(Some(BANK), Some(BANK), body), None, "{body}");
        }
    }

    #[test]
    fn parses_pane_focus_and_uses_the_sending_webview_tab() {
        let message = parse_ipc_message(r#"{"type":"pane_focus","tab":99}"#);
        assert_eq!(message, Some(IpcMessage::PaneFocus));
        assert_eq!(
            message.unwrap().into_event(TabId(7)),
            EngineEvent::PaneActivated { tab: TabId(7) }
        );
    }

    #[test]
    fn parses_and_converts_pip_actions() {
        for (name, action) in [
            ("enter", PipAction::Enter),
            ("exit", PipAction::Exit),
            ("focus-tab", PipAction::FocusTab),
            ("close", PipAction::Close),
            ("corner", PipAction::NextCorner),
            ("toggle-detach", PipAction::ToggleDetach),
            ("drag-end", PipAction::DragEnd),
            ("unavailable", PipAction::Unavailable),
        ] {
            let message = parse_ipc_message(&format!(r#"{{"type":"pip","action":"{name}"}}"#));
            assert_eq!(message, Some(IpcMessage::Pip(action)));
            assert_eq!(
                message.unwrap().into_event(TabId(7)),
                EngineEvent::Pip(action)
            );
        }
        for invalid in [
            r#"{"type":"pip"}"#,
            r#"{"type":"pip","action":true}"#,
            r#"{"type":"pip","action":"unknown"}"#,
        ] {
            assert_eq!(parse_ipc_message(invalid), None);
        }
    }

    #[test]
    fn parses_pip_toggle_detach_action() {
        assert_eq!(
            parse_ipc_message(r#"{"type":"pip","action":"toggle-detach"}"#),
            Some(IpcMessage::Pip(PipAction::ToggleDetach))
        );
    }

    #[test]
    fn parses_pip_aspect_and_rejects_invalid_dimensions() {
        let body = r#"{"type":"pip","action":"aspect","width":2560,"height":1080}"#;
        let action = PipAction::AspectRatio {
            width: 2560,
            height: 1080,
        };
        assert_eq!(parse_ipc_message(body), Some(IpcMessage::Pip(action)));
        assert_eq!(
            parse_ipc_message(body).unwrap().into_event(TabId(7)),
            EngineEvent::Pip(action)
        );
        for invalid in ["0", "-1", "1.5", "32769", "4294967296", "null", r#""1080""#] {
            for (width, height) in [(invalid, "1080"), ("2560", invalid)] {
                let body = format!(
                    r#"{{"type":"pip","action":"aspect","width":{width},"height":{height}}}"#
                );
                assert_eq!(parse_ipc_message(&body), None, "{body}");
            }
        }
        assert_eq!(
            parse_ipc_message(r#"{"type":"pip","action":"aspect","width":2560}"#),
            None
        );
    }

    #[test]
    fn parses_pip_drag_modes() {
        for (name, mode) in [
            ("move", PipDragMode::Move),
            ("n", PipDragMode::North),
            ("s", PipDragMode::South),
            ("e", PipDragMode::East),
            ("w", PipDragMode::West),
            ("nw", PipDragMode::NorthWest),
            ("ne", PipDragMode::NorthEast),
            ("sw", PipDragMode::SouthWest),
            ("se", PipDragMode::SouthEast),
        ] {
            let body = format!(r#"{{"type":"pip","action":"drag-start","mode":"{name}"}}"#);
            assert_eq!(
                parse_ipc_message(&body),
                Some(IpcMessage::Pip(PipAction::DragStart(mode)))
            );
        }
        for mode in ["null", "true", r#""center""#] {
            let body = format!(r#"{{"type":"pip","action":"drag-start","mode":{mode}}}"#);
            assert_eq!(parse_ipc_message(&body), None);
        }
        assert_eq!(
            parse_ipc_message(r#"{"type":"pip","action":"drag-start"}"#),
            None
        );
    }

    #[test]
    fn pip_drag_deltas_must_be_finite_numbers_in_range() {
        let body = r#"{"type":"pip","action":"drag-move","dx":-38.5,"dy":12.25}"#;
        let action = PipAction::DragMove {
            dx: -38.5,
            dy: 12.25,
        };
        assert_eq!(
            parse_ipc_message(body).unwrap().into_event(TabId(7)),
            EngineEvent::Pip(action)
        );
        for invalid in [
            "NaN",
            "Infinity",
            "-Infinity",
            "1e400",
            "1e39",
            "-100001",
            "null",
            r#""25""#,
        ] {
            for (dx, dy) in [(invalid, "0"), ("0", invalid)] {
                let body = format!(r#"{{"type":"pip","action":"drag-move","dx":{dx},"dy":{dy}}}"#);
                assert_eq!(parse_ipc_message(&body), None, "{body}");
            }
        }
        assert_eq!(
            parse_ipc_message(r#"{"type":"pip","action":"drag-move","dx":1}"#),
            None
        );
    }

    #[test]
    fn parses_and_converts_video_presence() {
        for present in [true, false] {
            let message = parse_ipc_message(&format!(r#"{{"type":"video","present":{present}}}"#));
            assert_eq!(message, Some(IpcMessage::VideoPresence { present }));
            assert_eq!(
                message.unwrap().into_event(TabId(7)),
                EngineEvent::VideoPresenceChanged(present)
            );
        }
        assert_eq!(parse_ipc_message(r#"{"type":"video"}"#), None);
        assert_eq!(
            parse_ipc_message(r#"{"type":"video","present":"true"}"#),
            None
        );
    }

    #[test]
    fn pip_script_avoids_html_injection_sinks() {
        let script = crate::build_init_script(false);
        assert!(script.contains("window.__imaginePip"));
        assert!(!script.contains("innerHTML"));
        assert!(!script.contains("insertAdjacentHTML"));
    }

    #[test]
    fn pip_protection_is_omitted_from_json() {
        let default = imagine_core::TabProtection::default();
        let pip = imagine_core::TabProtection {
            pip: true,
            ..default
        };
        assert_eq!(
            serde_json::to_value(pip).unwrap(),
            serde_json::to_value(default).unwrap()
        );
        assert!(serde_json::to_value(pip).unwrap().get("pip").is_none());
    }

    #[test]
    fn parses_all_types() {
        assert_eq!(
            parse_ipc_message(r#"{"type":"audio","playing":true}"#),
            Some(IpcMessage::Audio { playing: true })
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"form_dirty","dirty":false}"#),
            Some(IpcMessage::FormDirty { dirty: false })
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"scroll","y":123.5}"#),
            Some(IpcMessage::Scroll { y: 123.5 })
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"nav","canBack":true,"canForward":false}"#),
            Some(IpcMessage::Nav {
                can_back: true,
                can_forward: false
            })
        );
    }

    #[test]
    fn parses_and_converts_fullscreen_changes() {
        let tab = TabId(7);
        for active in [true, false] {
            let message =
                parse_ipc_message(&format!(r#"{{"type":"fullscreen","active":{active}}}"#));
            assert_eq!(message, Some(IpcMessage::Fullscreen { active }));
            assert_eq!(
                message.unwrap().into_event(tab),
                EngineEvent::FullscreenChanged { tab, active }
            );
        }
        assert_eq!(parse_ipc_message(r#"{"type":"fullscreen"}"#), None);
        assert_eq!(
            parse_ipc_message(r#"{"type":"fullscreen","active":"true"}"#),
            None
        );
    }

    #[test]
    fn parses_and_converts_find_results() {
        let message = parse_ipc_message(r#"{"type":"find_results","current":2,"total":3}"#);
        assert_eq!(
            message,
            Some(IpcMessage::FindResults {
                current: 2,
                total: 3
            })
        );
        assert_eq!(
            message.unwrap().into_event(TabId(7)),
            EngineEvent::FindResults {
                tab: TabId(7),
                current: 2,
                total: 3
            }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"find_results","current":0,"total":0}"#),
            Some(IpcMessage::FindResults {
                current: 0,
                total: 0
            })
        );
        for invalid in [
            r#"{"type":"find_results","current":1}"#,
            r#"{"type":"find_results","current":-1,"total":1}"#,
            r#"{"type":"find_results","current":2,"total":1}"#,
            r#"{"type":"find_results","current":0,"total":1}"#,
            r#"{"type":"find_results","current":1,"total":1.5}"#,
        ] {
            assert_eq!(parse_ipc_message(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn parses_credentials() {
        let ok =
            r#"{"type":"credentials","origin":"https://a.com","username":"bob","password":"pw"}"#;
        assert_eq!(
            parse_ipc_message(ok),
            Some(IpcMessage::Credentials {
                origin: "https://a.com".into(),
                username: "bob".into(),
                password: "pw".into()
            })
        );
        for s in [
            r#"{"type":"credentials","origin":"https://a.com","username":"","password":"pw"}"#,
            r#"{"type":"credentials","origin":"https://a.com","username":"bob","password":""}"#,
            r#"{"type":"credentials","origin":"file:///x","username":"bob","password":"pw"}"#,
            r#"{"type":"credentials","origin":"null","username":"bob","password":"pw"}"#,
            r#"{"type":"credentials","origin":"https://a.com","username":"bob"}"#,
        ] {
            assert_eq!(parse_ipc_message(s), None, "{s}");
        }
        let e = parse_ipc_message(ok).unwrap().into_event(TabId(1));
        assert!(matches!(e, EngineEvent::CredentialsSubmitted { .. }));
    }

    #[test]
    fn parses_shortcut() {
        assert_eq!(
            parse_ipc_message(r#"{"type":"shortcut","key":"t","meta":true,"shift":true}"#),
            Some(IpcMessage::Shortcut {
                key: "t".into(),
                meta: true,
                ctrl: false,
                shift: true,
                alt: false
            })
        );
        assert_eq!(parse_ipc_message(r#"{"type":"shortcut","key":""}"#), None);
        assert_eq!(parse_ipc_message(r#"{"type":"shortcut"}"#), None);
        let e = parse_ipc_message(r#"{"type":"shortcut","key":"F5"}"#)
            .unwrap()
            .into_event(TabId(2));
        assert!(matches!(
            e,
            EngineEvent::ShortcutPressed { tab: TabId(2), .. }
        ));
    }

    #[test]
    fn parses_context_menu() {
        let m = parse_ipc_message(
            r#"{"type":"contextmenu","x":10.5,"y":20,"link":"https://a.com","selection":"hi","image":null,"editable":true,"spellWord":"bonjouur"}"#,
        );
        assert_eq!(
            m,
            Some(IpcMessage::ContextMenu {
                x: 10.5,
                y: 20.0,
                link_url: Some("https://a.com".into()),
                selection_text: Some("hi".into()),
                image_url: None,
                is_editable: true,
                spell_word: Some("bonjouur".into()),
            })
        );
        let e = m.unwrap().into_event(TabId(4));
        assert!(matches!(
            e,
            EngineEvent::ContextMenuRequested {
                tab: TabId(4),
                is_editable: true,
                spell_word: Some(word),
                ..
            } if word == "bonjouur"
        ));
        let min = parse_ipc_message(r#"{"type":"contextmenu"}"#).unwrap();
        assert!(matches!(
            min,
            IpcMessage::ContextMenu {
                is_editable: false,
                link_url: None,
                spell_word: None,
                ..
            }
        ));
    }

    #[test]
    fn parses_and_converts_chrome_scroll() {
        let tab = TabId(9);
        for reading in [true, false] {
            let body = format!(r#"{{"type":"chrome_scroll","reading":{reading}}}"#);
            let message = parse_ipc_message(&body);
            assert_eq!(message, Some(IpcMessage::ChromeScroll { reading }));
            assert_eq!(
                message.unwrap().into_event(tab),
                EngineEvent::ChromeScrollState { tab, reading }
            );
        }
        for invalid in [
            r#"{"type":"chrome_scroll"}"#,
            r#"{"type":"chrome_scroll","reading":"true"}"#,
            r#"{"type":"chrome_scroll","reading":1}"#,
            r#"{"type":"chrome_scroll","reading":null}"#,
        ] {
            assert_eq!(parse_ipc_message(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn rejects_garbage() {
        for s in [
            "",
            "nope",
            "{}",
            r#"{"type":"zzz"}"#,
            r#"{"type":"audio"}"#,
            r#"{"type":"scroll","y":"a"}"#,
        ] {
            assert_eq!(parse_ipc_message(s), None, "{s}");
        }
    }

    #[test]
    fn converts_to_events() {
        let e = IpcMessage::Scroll { y: 5.0 }.into_event(TabId(3));
        assert_eq!(
            e,
            EngineEvent::ScrollChanged {
                tab: TabId(3),
                scroll_y: 5.0
            }
        );
    }
}
