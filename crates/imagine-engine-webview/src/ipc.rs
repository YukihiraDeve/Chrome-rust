//! Parsing des messages IPC envoyés par le script d'initialisation.

use imagine_core::{PipDragMode, TabId};
use imagine_engine::{EngineEvent, PipAction};

/// Dimensions d'un pictogramme d'onglet transmis en RGBA8 droit (non prémultiplié).
pub const FAVICON_SIZE: usize = 32;
/// Taille exacte en octets d'un pictogramme RGBA8 32×32 (4096 octets).
pub const FAVICON_RGBA_BYTES: usize = FAVICON_SIZE * FAVICON_SIZE * 4;
/// Longueur exacte en Base64 standard de `FAVICON_RGBA_BYTES` octets (`ceil(4096 / 3) * 4`).
pub(crate) const FAVICON_BASE64_LEN: usize = FAVICON_RGBA_BYTES.div_ceil(3) * 4;
/// Borne stricte sur la taille d'un message IPC `favicon` (`{"type":"favicon","rgba":"..."}`).
pub(crate) const MAX_FAVICON_IPC_BYTES: usize = 6 * 1024;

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
    Favicon {
        url: String,
        rgba: Option<Vec<u8>>,
    },
}

fn has_favicon_type_prefix(body: &str) -> bool {
    let s = body.trim_start();
    let Some(s) = s.strip_prefix('{') else {
        return false;
    };
    let Some(s) = s.trim_start().strip_prefix("\"type\"") else {
        return false;
    };
    let Some(s) = s.trim_start().strip_prefix(':') else {
        return false;
    };
    s.trim_start().starts_with("\"favicon\"")
}

fn b64_val(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Décode strictement 4096 octets RGBA8 depuis leur encodage Base64 standard canonique
/// (exactement 5464 caractères ASCII sans espace, terminés par `==` et bits bas nuls).
pub(crate) fn decode_favicon_rgba_base64(encoded: &str) -> Option<Vec<u8>> {
    let bytes = encoded.as_bytes();
    if bytes.len() != FAVICON_BASE64_LEN {
        return None;
    }
    let (full_chunks, tail) = bytes.split_at(FAVICON_BASE64_LEN - 4);
    if tail[2] != b'=' || tail[3] != b'=' {
        return None;
    }
    let mut out = Vec::with_capacity(FAVICON_RGBA_BYTES);
    let (chunks, rem) = full_chunks.as_chunks::<4>();
    debug_assert!(rem.is_empty());
    for &[c0, c1, c2, c3] in chunks {
        let a = b64_val(c0)?;
        let b = b64_val(c1)?;
        let c = b64_val(c2)?;
        let d = b64_val(c3)?;
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (c >> 2));
        out.push((c << 6) | d);
    }
    let a = b64_val(tail[0])?;
    let b = b64_val(tail[1])?;
    if (b & 0x0f) != 0 {
        return None;
    }
    out.push((a << 2) | (b >> 4));
    debug_assert_eq!(out.len(), FAVICON_RGBA_BYTES);
    Some(out)
}

pub fn parse_ipc_message(body: &str) -> Option<IpcMessage> {
    // Rejet O(1) avant analyse JSON si un message favicon dépasse sa borne stricte.
    if body.len() > MAX_FAVICON_IPC_BYTES && has_favicon_type_prefix(body) {
        return None;
    }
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
        "favicon" => {
            if body.len() > MAX_FAVICON_IPC_BYTES {
                return None;
            }
            let obj = v.as_object()?;
            if obj.len() != 2 {
                return None;
            }
            let rgba = match obj.get("rgba")? {
                serde_json::Value::Null => None,
                serde_json::Value::String(encoded) => Some(decode_favicon_rgba_base64(encoded)?),
                _ => return None,
            };
            // L'URL du document principal est toujours fournie par le moteur natif dans
            // `authorize_ipc_message`, jamais acceptée depuis le corps du message JS.
            Some(IpcMessage::Favicon {
                url: String::new(),
                rgba,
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

/// URL canonique d'un document principal `http(s):` fournie par le moteur natif
/// (sans identifiants intégrés). Tout autre schéma, origine opaque ou URL invalide donne `None`.
pub(crate) fn native_http_document_url(raw: &str) -> Option<String> {
    let mut url = url::Url::parse(raw.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.origin().is_tuple() {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    Some(url.into())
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
            | IpcMessage::Favicon { .. }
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
    let MainDocument::Http(origin) = main else {
        // Documents locaux et about:blank : commandes de l'interface, jamais d'identifiants
        // ni de pictogramme HTTP(S).
        return (!matches!(
            message,
            IpcMessage::Credentials { .. } | IpcMessage::Favicon { .. }
        ))
        .then_some(message);
    };
    let origin = origin.clone();
    match message {
        IpcMessage::Credentials {
            origin: declared,
            username,
            password,
        } => (declared == origin).then_some(IpcMessage::Credentials {
            origin,
            username,
            password,
        }),
        IpcMessage::Favicon { rgba, .. } => {
            // Exige la preuve native du cadre principal (WKWebView `imagineMain` / WebView2
            // `CoreWebView2`) pour empêcher toute sous-trame de même origine de remplacer l'icône.
            if !source.main_frame {
                return None;
            }
            let url = native_http_document_url(source.url)?;
            Some(IpcMessage::Favicon { url, rgba })
        }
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
            IpcMessage::Favicon { url, rgba } => EngineEvent::FaviconChanged { tab, url, rgba },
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

    pub(crate) fn encode_test_base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        let (chunks, remainder) = bytes.as_chunks::<3>();
        for &[c0, c1, c2] in chunks {
            out.push(TABLE[(c0 >> 2) as usize] as char);
            out.push(TABLE[(((c0 & 0x03) << 4) | (c1 >> 4)) as usize] as char);
            out.push(TABLE[(((c1 & 0x0f) << 2) | (c2 >> 6)) as usize] as char);
            out.push(TABLE[(c2 & 0x3f) as usize] as char);
        }
        match remainder {
            [a] => {
                out.push(TABLE[(a >> 2) as usize] as char);
                out.push(TABLE[((a & 0x03) << 4) as usize] as char);
                out.push('=');
                out.push('=');
            }
            [a, b] => {
                out.push(TABLE[(a >> 2) as usize] as char);
                out.push(TABLE[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
                out.push(TABLE[((b & 0x0f) << 2) as usize] as char);
                out.push('=');
            }
            _ => {}
        }
        out
    }

    #[test]
    fn parses_favicon_rgba_and_null_strictly() {
        let pixels: Vec<u8> = (0..FAVICON_RGBA_BYTES).map(|i| (i * 31) as u8).collect();
        let encoded = encode_test_base64(&pixels);
        assert_eq!(encoded.len(), FAVICON_BASE64_LEN);
        let body = format!(r#"{{"type":"favicon","rgba":"{encoded}"}}"#);
        assert_eq!(
            parse_ipc_message(&body),
            Some(IpcMessage::Favicon {
                url: String::new(),
                rgba: Some(pixels.clone()),
            })
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"favicon","rgba":null}"#),
            Some(IpcMessage::Favicon {
                url: String::new(),
                rgba: None,
            })
        );

        // Vérifie aussi les valeurs extrêmes du dernier octet (0x00 et 0xff).
        for last in [0x00u8, 0x01, 0x7f, 0xff] {
            let mut buf = vec![0x5au8; FAVICON_RGBA_BYTES];
            buf[FAVICON_RGBA_BYTES - 1] = last;
            let b64 = encode_test_base64(&buf);
            assert_eq!(decode_favicon_rgba_base64(&b64), Some(buf), "last={last}");
        }

        // Rejets : champ manquant, champs supplémentaires (ex. URL injectée), mauvais types.
        for bad in [
            r#"{"type":"favicon"}"#,
            r#"{"type":"favicon","rgba":null,"url":"https://evil.example/a.ico"}"#,
            r#"{"type":"favicon","rgba":[]}"#,
            r#"{"type":"favicon","rgba":42}"#,
            r#"{"type":"favicon","rgba":""}"#,
            r#"{"type":"favicon","rgba":"AAAA"}"#,
        ] {
            assert_eq!(parse_ipc_message(bad), None, "{bad}");
        }

        // Longueur invalide, padding absent, bits bas non nuls, caractères interdits, taille excessive.
        let mut non_canonical = encoded.clone().into_bytes();
        // Force le bit bas du caractère avant `==` à 1 (encodage non canonique).
        non_canonical[FAVICON_BASE64_LEN - 3] = b'B';
        let non_canonical = String::from_utf8(non_canonical).unwrap();
        assert_eq!(decode_favicon_rgba_base64(&non_canonical), None);

        let mut no_padding = encoded.clone();
        no_padding.truncate(FAVICON_BASE64_LEN - 2);
        no_padding.push_str("AA");
        assert_eq!(decode_favicon_rgba_base64(&no_padding), None);

        let mut bad_char = encoded.clone().into_bytes();
        bad_char[12] = b'_';
        assert_eq!(
            decode_favicon_rgba_base64(&String::from_utf8(bad_char).unwrap()),
            None
        );

        let too_short = &encoded[..FAVICON_BASE64_LEN - 4];
        let too_long = format!("{encoded}AAAA");
        for bad_b64 in [too_short, too_long.as_str()] {
            let body = format!(r#"{{"type":"favicon","rgba":"{bad_b64}"}}"#);
            assert_eq!(parse_ipc_message(&body), None);
        }

        // Message surdimensionné (dans les deux ordres de clés) : refus strict.
        let pad = " ".repeat(MAX_FAVICON_IPC_BYTES);
        assert_eq!(
            parse_ipc_message(&format!(r#"{{"type":"favicon","rgba":null{pad}}}"#)),
            None
        );
        assert_eq!(
            parse_ipc_message(&format!(r#"{{"rgba":null,{pad}"type":"favicon"}}"#)),
            None
        );

        // Les autres messages IPC ne sont pas altérés même s'ils dépassent MAX_FAVICON_IPC_BYTES.
        let large_image = format!(
            "data:image/png;base64,{}",
            "A".repeat(MAX_FAVICON_IPC_BYTES)
        );
        let menu = format!(
            r#"{{"type":"contextmenu","x":1,"y":2,"selection":"favicon","image":"{large_image}"}}"#
        );
        assert!(matches!(
            parse_ipc_message(&menu),
            Some(IpcMessage::ContextMenu {
                selection_text: Some(ref s),
                ..
            }) if s == "favicon"
        ));
    }

    #[test]
    fn favicon_requires_native_http_main_frame_and_uses_native_document_url() {
        let pixels = vec![0x80u8; FAVICON_RGBA_BYTES];
        let body = format!(
            r#"{{"type":"favicon","rgba":"{}"}}"#,
            encode_test_base64(&pixels)
        );
        let null_body = r#"{"type":"favicon","rgba":null}"#;

        // Cadre principal HTTP(S) validé : accepté avec l'URL native du document (identifiants retirés).
        let ok = auth_frame(
            "https://u:p@Bank.example/app/page?k=1#sec",
            true,
            "https://bank.example/home",
            &body,
        );
        assert_eq!(
            ok,
            Some(IpcMessage::Favicon {
                url: "https://bank.example/app/page?k=1#sec".into(),
                rgba: Some(pixels.clone()),
            })
        );
        assert_eq!(
            ok.unwrap().into_event(TabId(11)),
            EngineEvent::FaviconChanged {
                tab: TabId(11),
                url: "https://bank.example/app/page?k=1#sec".into(),
                rgba: Some(pixels),
            }
        );

        // Absence d'icône (`rgba: null`) acceptée sur le cadre principal HTTP(S).
        let cleared = auth_frame(
            "http://localhost:8080/a",
            true,
            "http://localhost:8080/",
            null_body,
        );
        assert_eq!(
            cleared.unwrap().into_event(TabId(5)),
            EngineEvent::FaviconChanged {
                tab: TabId(5),
                url: "http://localhost:8080/a".into(),
                rgba: None,
            }
        );

        // Sans preuve native du cadre principal (ex. sous-trame de même origine / canal wry macOS) : refus.
        assert_eq!(
            auth_frame("https://bank.example/iframe", false, BANK, &body),
            None
        );
        assert_eq!(auth(Some("https://bank.example/"), Some(BANK), &body), None);

        // Origine différente, schéma différent, port différent, même avec main_frame = true : refus.
        for source in [
            "https://ads.example/",
            "http://bank.example/",
            "https://bank.example:8443/",
            "about:blank",
            LOCAL,
            "data:text/html,x",
            "garbage",
        ] {
            assert_eq!(auth_frame(source, true, BANK, &body), None, "{source}");
        }

        // Documents non HTTP(S) (`file:`, `about:blank`, opaques) ou document principal absent : refus.
        for (source, main) in [
            (LOCAL, LOCAL),
            ("about:blank", "about:blank"),
            ("data:text/html,x", "data:text/html,x"),
            ("blob:https://bank.example/1", "blob:https://bank.example/1"),
            ("about:srcdoc", "about:srcdoc"),
        ] {
            assert_eq!(auth_frame(source, true, main, &body), None, "{main}");
            assert_eq!(auth_frame(source, true, main, null_body), None, "{main}");
        }
        assert_eq!(
            authorize_ipc_message(
                Some(IpcSource {
                    url: "https://bank.example/",
                    main_frame: true,
                }),
                None,
                &body
            ),
            None
        );
        assert_eq!(auth(None, Some(BANK), &body), None);
    }
}
