//! Parsing des messages IPC envoyés par le script d'initialisation.

use imagine_core::TabId;
use imagine_engine::EngineEvent;

#[derive(Debug, Clone, PartialEq)]
pub enum IpcMessage {
    Audio { playing: bool },
    FormDirty { dirty: bool },
    Scroll { y: f64 },
    Nav { can_back: bool, can_forward: bool },
    Credentials { origin: String, username: String, password: String },
    Shortcut { key: String, meta: bool, ctrl: bool, shift: bool, alt: bool },
}

pub fn parse_ipc_message(body: &str) -> Option<IpcMessage> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    let flag = |k: &str| v.get(k).and_then(serde_json::Value::as_bool);
    match v.get("type")?.as_str()? {
        "audio" => Some(IpcMessage::Audio {
            playing: flag("playing")?,
        }),
        "form_dirty" => Some(IpcMessage::FormDirty {
            dirty: flag("dirty")?,
        }),
        "scroll" => {
            let y = v.get("y")?.as_f64()?;
            y.is_finite()
                .then_some(IpcMessage::Scroll { y: y.max(0.0) })
        }
        "nav" => Some(IpcMessage::Nav {
            can_back: flag("canBack")?,
            can_forward: flag("canForward")?,
        }),
        "credentials" => {
            let text = |k: &str| v.get(k).and_then(serde_json::Value::as_str).map(str::to_owned);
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
        _ => None,
    }
}

impl IpcMessage {
    pub fn into_event(self, tab: TabId) -> EngineEvent {
        match self {
            IpcMessage::Audio { playing } => EngineEvent::AudioPlaying { tab, playing },
            IpcMessage::FormDirty { dirty } => EngineEvent::FormDirty { tab, dirty },
            IpcMessage::Scroll { y } => EngineEvent::ScrollChanged { tab, scroll_y: y },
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn parses_credentials() {
        let ok = r#"{"type":"credentials","origin":"https://a.com","username":"bob","password":"pw"}"#;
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
        assert!(matches!(e, EngineEvent::ShortcutPressed { tab: TabId(2), .. }));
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
