//! Contrat commun des moteurs d'onglet : WebView (Option C) et Reader/Rust (Option B).

use imagine_core::{EngineKind, PipDragMode, TabId};

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Mode de composition du moteur dans la fenêtre.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Composition {
    /// Dessiné dans la scène GPU native (Reader, pages internes).
    NativeScene,
    /// Vue enfant OS superposée (WebView).
    ChildView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavRequest {
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThrottleOutcome {
    Suspended,
    LowMemory,
    Detached,
    NoOp,
}

#[derive(Debug, Clone, Copy)]
pub enum PipAction {
    Enter,
    AspectRatio {
        width: u32,
        height: u32,
    },
    Exit,
    FocusTab,
    Close,
    NextCorner,
    ToggleDetach,
    DragStart(PipDragMode),
    DragMove {
        dx: f32,
        dy: f32,
    },
    DragEnd,
    /// La demande a été effectuée sans vidéo disponible.
    Unavailable,
}

impl PartialEq for PipAction {
    fn eq(&self, other: &Self) -> bool {
        use PipAction::*;
        match (*self, *other) {
            (Enter, Enter)
            | (Exit, Exit)
            | (FocusTab, FocusTab)
            | (Close, Close)
            | (NextCorner, NextCorner)
            | (ToggleDetach, ToggleDetach)
            | (DragEnd, DragEnd)
            | (Unavailable, Unavailable) => true,
            (
                AspectRatio { width, height },
                AspectRatio {
                    width: w,
                    height: h,
                },
            ) => width == w && height == h,
            (DragStart(mode), DragStart(other)) => mode == other,
            (DragMove { dx, dy }, DragMove { dx: x, dy: y }) => {
                // L'IPC rejette les NaN, mais les actions construites en Rust restent réflexives.
                let eq = |a: f32, b: f32| a == b || (a.is_nan() && b.is_nan());
                eq(dx, x) && eq(dy, y)
            }
            _ => false,
        }
    }
}

impl Eq for PipAction {}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineEvent {
    PaneActivated {
        tab: TabId,
    },
    UrlChanged {
        tab: TabId,
        url: String,
    },
    TitleChanged {
        tab: TabId,
        title: String,
    },
    /// Pictogramme du document principal HTTP(S) courant : pixels RGBA8 droits 32×32
    /// (exactement 4096 octets), ou `None` lorsqu'aucun pictogramme n'est disponible.
    FaviconChanged {
        tab: TabId,
        url: String,
        rgba: Option<Vec<u8>>,
    },
    LoadStateChanged {
        tab: TabId,
        loading: bool,
    },
    NavigationState {
        tab: TabId,
        can_go_back: bool,
        can_go_forward: bool,
    },
    AudioPlaying {
        tab: TabId,
        playing: bool,
    },
    FullscreenChanged {
        tab: TabId,
        active: bool,
    },
    Pip(PipAction),
    VideoPresenceChanged(bool),
    FormDirty {
        tab: TabId,
        dirty: bool,
    },
    ScrollChanged {
        tab: TabId,
        scroll_y: f64,
    },
    ChromeScrollState {
        tab: TabId,
        reading: bool,
    },
    FindResults {
        tab: TabId,
        current: usize,
        total: usize,
    },
    NewWindowRequested {
        tab: TabId,
        url: String,
    },
    SecureNavigationRequested {
        tab: TabId,
        url: String,
    },
    Crashed {
        tab: TabId,
        reason: String,
    },
    CredentialsSubmitted {
        tab: TabId,
        origin: String,
        username: String,
        password: String,
    },
    DownloadStarted {
        tab: TabId,
        url: String,
        path: String,
    },
    DownloadCompleted {
        tab: TabId,
        url: String,
        path: String,
        success: bool,
    },
    /// Raccourci navigateur intercepté dans la WebView (le chrome Imagine l'interprète).
    ShortcutPressed {
        tab: TabId,
        key: String,
        meta: bool,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    /// Menu contextuel demandé (clic droit) dans la WebView.
    ContextMenuRequested {
        tab: TabId,
        x: f32,
        y: f32,
        link_url: Option<String>,
        selection_text: Option<String>,
        image_url: Option<String>,
        is_editable: bool,
        spell_word: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReaderBlock {
    Heading { level: u8, text: String },
    Paragraph(String),
    Quote(String),
    CodeBlock(String),
    ListItem(String),
    Link { text: String, href: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReaderDocument {
    pub url: String,
    pub title: String,
    pub byline: Option<String>,
    pub blocks: Vec<ReaderBlock>,
    pub word_count: usize,
    pub estimated_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("URL invalide : {0}")]
    InvalidUrl(String),
    #[error("erreur réseau : {0}")]
    Network(String),
    #[error("erreur d'analyse : {0}")]
    Parse(String),
    #[error("opération non supportée par ce moteur : {0}")]
    Unsupported(&'static str),
    #[error("le moteur a planté : {0}")]
    Crashed(String),
    #[error("erreur du moteur : {0}")]
    Other(String),
}

pub type EngineResult<T> = Result<T, EngineError>;

/// Contrat d'un moteur d'onglet. Les événements sortants passent par `EngineEvent`
/// (canal fourni à la construction de l'implémentation).
pub trait TabRenderer {
    fn kind(&self) -> EngineKind;
    fn composition(&self) -> Composition;
    fn navigate(&mut self, req: NavRequest) -> EngineResult<()>;
    fn go_back(&mut self) -> EngineResult<()>;
    fn go_forward(&mut self) -> EngineResult<()>;
    fn reload(&mut self) -> EngineResult<()>;
    fn stop(&mut self) -> EngineResult<()>;
    fn print_page(&mut self) -> EngineResult<()> {
        Ok(())
    }
    fn open_devtools(&mut self) -> EngineResult<()> {
        Err(EngineError::Unsupported("open_devtools"))
    }
    fn toggle_devtools(&mut self) -> EngineResult<bool> {
        Err(EngineError::Unsupported("toggle_devtools"))
    }
    fn set_bounds(&mut self, bounds: Rect) -> EngineResult<()>;
    fn set_visible(&mut self, visible: bool) -> EngineResult<()>;
    fn raise_to_top(&self) {}
    fn set_pip_overlay(&mut self, _floating: bool) {}
    fn request_pip(&mut self) {}
    fn exit_pip(&mut self) {}
    fn exit_fullscreen(&mut self) -> EngineResult<()> {
        Ok(())
    }
    /// Réduit la consommation ; renvoie la stratégie réellement appliquée.
    fn throttle(&mut self) -> EngineResult<ThrottleOutcome>;
    fn resume(&mut self) -> EngineResult<()>;
    fn restore_scroll(&mut self, scroll_y: f64) -> EngineResult<()>;
    /// Document lisible (moteur Reader uniquement).
    fn reader_document(&self) -> Option<&ReaderDocument>;
    fn set_zoom(&mut self, _factor: f64) -> EngineResult<()> {
        Err(EngineError::Unsupported("set_zoom"))
    }
    fn find_in_page(&mut self, _query: &str, _forward: bool) -> EngineResult<()> {
        Err(EngineError::Unsupported("find_in_page"))
    }
    fn clear_find_in_page(&mut self) -> EngineResult<()> {
        Ok(())
    }
    fn autofill_credentials(&mut self, _username: &str, _password: &str) -> EngineResult<()> {
        Err(EngineError::Unsupported("autofill_credentials"))
    }
    fn paste_text(&mut self, _text: &str) -> EngineResult<()> {
        Err(EngineError::Unsupported("paste_text"))
    }
    fn replace_spell_word(&mut self, _replacement: &str) -> EngineResult<()> {
        Err(EngineError::Unsupported("replace_spell_word"))
    }
    fn inject_cookies(&mut self, _cookies: &[imagine_core::ImportedCookie]) -> EngineResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dummy {
        visible: bool,
    }

    impl TabRenderer for Dummy {
        fn kind(&self) -> EngineKind {
            EngineKind::Native
        }
        fn composition(&self) -> Composition {
            Composition::NativeScene
        }
        fn navigate(&mut self, req: NavRequest) -> EngineResult<()> {
            if req.url.is_empty() {
                Err(EngineError::InvalidUrl(req.url))
            } else {
                Ok(())
            }
        }
        fn go_back(&mut self) -> EngineResult<()> {
            Err(EngineError::Unsupported("go_back"))
        }
        fn go_forward(&mut self) -> EngineResult<()> {
            Ok(())
        }
        fn reload(&mut self) -> EngineResult<()> {
            Ok(())
        }
        fn stop(&mut self) -> EngineResult<()> {
            Ok(())
        }
        fn set_bounds(&mut self, _: Rect) -> EngineResult<()> {
            Ok(())
        }
        fn set_visible(&mut self, v: bool) -> EngineResult<()> {
            self.visible = v;
            Ok(())
        }
        fn throttle(&mut self) -> EngineResult<ThrottleOutcome> {
            Ok(ThrottleOutcome::NoOp)
        }
        fn resume(&mut self) -> EngineResult<()> {
            Ok(())
        }
        fn restore_scroll(&mut self, _: f64) -> EngineResult<()> {
            Ok(())
        }
        fn reader_document(&self) -> Option<&ReaderDocument> {
            None
        }
    }

    #[test]
    fn trait_is_object_safe_and_usable() {
        let mut d: Box<dyn TabRenderer> = Box::new(Dummy { visible: false });
        assert_eq!(d.kind(), EngineKind::Native);
        assert_eq!(d.composition(), Composition::NativeScene);
        assert!(d
            .navigate(NavRequest {
                url: "https://a.com".into()
            })
            .is_ok());
        assert!(matches!(
            d.navigate(NavRequest { url: String::new() }),
            Err(EngineError::InvalidUrl(_))
        ));
        assert!(d.go_back().unwrap_err().to_string().contains("go_back"));
        assert_eq!(d.throttle().unwrap(), ThrottleOutcome::NoOp);
        assert!(d.reader_document().is_none());
        assert!(d
            .set_zoom(1.5)
            .unwrap_err()
            .to_string()
            .contains("set_zoom"));
        assert!(d.find_in_page("x", true).is_err());
        assert!(d.clear_find_in_page().is_ok());
        assert!(d.autofill_credentials("u", "p").is_err());
        assert!(matches!(
            d.open_devtools(),
            Err(EngineError::Unsupported("open_devtools"))
        ));
        assert!(matches!(
            d.toggle_devtools(),
            Err(EngineError::Unsupported("toggle_devtools"))
        ));
    }

    #[test]
    fn events_and_blocks_compare() {
        let e = EngineEvent::UrlChanged {
            tab: TabId(1),
            url: "u".into(),
        };
        assert_eq!(e.clone(), e);
        assert_eq!(
            ReaderBlock::Paragraph("a".into()),
            ReaderBlock::Paragraph("a".into())
        );
        assert_eq!(Rect::default().width, 0.0);
        assert_eq!(PipAction::ToggleDetach, PipAction::ToggleDetach);
        assert_ne!(PipAction::ToggleDetach, PipAction::Close);
    }
}
