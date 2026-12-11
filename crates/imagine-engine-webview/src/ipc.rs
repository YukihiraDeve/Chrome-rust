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
                PipAction::AspectRatio { width: dimension("width")?, height: dimension("height")? }
            }
            "exit" => PipAction::Exit,
            "focus-tab" => PipAction::FocusTab,
            "close" => PipAction::Close,
            "corner" => PipAction::NextCorner,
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
                PipAction::DragMove { dx: delta("dx")?, dy: delta("dy")? }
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
                spell_word: text("spellWord").filter(|word| is_editable && word.chars().count() <= 64),
            })
        }
        _ => None,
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
            IpcMessage::ChromeScroll { reading } => {
                EngineEvent::ChromeScrollState { tab, reading }
            }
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

    #[test]
    fn parses_pane_focus_and_uses_the_sending_webview_tab() {
        let message = parse_ipc_message(r#"{"type":"pane_focus","tab":99}"#);
        assert_eq!(message, Some(IpcMessage::PaneFocus));
        assert_eq!(message.unwrap().into_event(TabId(7)), EngineEvent::PaneActivated { tab: TabId(7) });
    }

    #[test]
    fn parses_and_converts_pip_actions() {
        for (name, action) in [
            ("enter", PipAction::Enter),
            ("exit", PipAction::Exit),
            ("focus-tab", PipAction::FocusTab),
            ("close", PipAction::Close),
            ("corner", PipAction::NextCorner),
            ("drag-end", PipAction::DragEnd),
            ("unavailable", PipAction::Unavailable),
        ] {
            let message = parse_ipc_message(&format!(r#"{{"type":"pip","action":"{name}"}}"#));
            assert_eq!(message, Some(IpcMessage::Pip(action)));
            assert_eq!(message.unwrap().into_event(TabId(7)), EngineEvent::Pip(action));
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
    fn parses_pip_aspect_and_rejects_invalid_dimensions() {
        let body = r#"{"type":"pip","action":"aspect","width":2560,"height":1080}"#;
        let action = PipAction::AspectRatio { width: 2560, height: 1080 };
        assert_eq!(parse_ipc_message(body), Some(IpcMessage::Pip(action)));
        assert_eq!(parse_ipc_message(body).unwrap().into_event(TabId(7)), EngineEvent::Pip(action));
        for invalid in ["0", "-1", "1.5", "32769", "4294967296", "null", r#""1080""#] {
            for (width, height) in [(invalid, "1080"), ("2560", invalid)] {
                let body = format!(r#"{{"type":"pip","action":"aspect","width":{width},"height":{height}}}"#);
                assert_eq!(parse_ipc_message(&body), None, "{body}");
            }
        }
        assert_eq!(parse_ipc_message(r#"{"type":"pip","action":"aspect","width":2560}"#), None);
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
            assert_eq!(parse_ipc_message(&body), Some(IpcMessage::Pip(PipAction::DragStart(mode))));
        }
        for mode in ["null", "true", r#""center""#] {
            let body = format!(r#"{{"type":"pip","action":"drag-start","mode":{mode}}}"#);
            assert_eq!(parse_ipc_message(&body), None);
        }
        assert_eq!(parse_ipc_message(r#"{"type":"pip","action":"drag-start"}"#), None);
    }

    #[test]
    fn pip_drag_deltas_must_be_finite_numbers_in_range() {
        let body = r#"{"type":"pip","action":"drag-move","dx":-38.5,"dy":12.25}"#;
        let action = PipAction::DragMove { dx: -38.5, dy: 12.25 };
        assert_eq!(parse_ipc_message(body).unwrap().into_event(TabId(7)), EngineEvent::Pip(action));
        for invalid in ["NaN", "Infinity", "-Infinity", "1e400", "1e39", "-100001", "null", r#""25""#] {
            for (dx, dy) in [(invalid, "0"), ("0", invalid)] {
                let body = format!(r#"{{"type":"pip","action":"drag-move","dx":{dx},"dy":{dy}}}"#);
                assert_eq!(parse_ipc_message(&body), None, "{body}");
            }
        }
        assert_eq!(parse_ipc_message(r#"{"type":"pip","action":"drag-move","dx":1}"#), None);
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
        assert_eq!(parse_ipc_message(r#"{"type":"video","present":"true"}"#), None);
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
        let pip = imagine_core::TabProtection { pip: true, ..default };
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
            let message = parse_ipc_message(&format!(r#"{{"type":"fullscreen","active":{active}}}"#));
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
