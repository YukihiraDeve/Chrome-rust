//! Moteur Reader (Option B) : rendu lisible en Rust pur, sans WebView.

mod extract;

use std::io::Read;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use imagine_core::{EngineKind, TabId};
use imagine_engine::{
    Composition, EngineError, EngineEvent, EngineResult, NavRequest, ReaderBlock, ReaderDocument,
    Rect, TabRenderer, ThrottleOutcome,
};

pub use extract::extract_reader_document;

const MAX_BODY: u64 = 4 * 1024 * 1024;
const USER_AGENT: &str = "Imagine/0.1 (Reader)";

struct Fetched {
    generation: u64,
    url: String,
    result: Result<ReaderDocument, String>,
}

pub struct ReaderTabRenderer {
    tab: TabId,
    event_tx: Sender<EngineEvent>,
    back_stack: Vec<String>,
    forward_stack: Vec<String>,
    current_url: String,
    document: Option<ReaderDocument>,
    scroll_y: f64,
    loading: bool,
    visible: bool,
    bounds: Rect,
    generation: u64,
    fetch_tx: Sender<Fetched>,
    fetch_rx: Receiver<Fetched>,
}

fn fetch(url: &str) -> Result<ReaderDocument, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .user_agent(USER_AGENT)
        .build()
        .into();
    let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut html = String::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_BODY)
        .read_to_string(&mut html)
        .map_err(|e| e.to_string())?;
    Ok(extract_reader_document(url, &html))
}

impl ReaderTabRenderer {
    pub fn new(tab: TabId, event_tx: Sender<EngineEvent>) -> Self {
        let (fetch_tx, fetch_rx) = unbounded();
        Self {
            tab,
            event_tx,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            current_url: String::new(),
            document: None,
            scroll_y: 0.0,
            loading: false,
            visible: true,
            bounds: Rect::default(),
            generation: 0,
            fetch_tx,
            fetch_rx,
        }
    }

    fn emit(&self, e: EngineEvent) {
        let _ = self.event_tx.send(e);
    }

    fn emit_nav_state(&self) {
        self.emit(EngineEvent::NavigationState {
            tab: self.tab,
            can_go_back: !self.back_stack.is_empty(),
            can_go_forward: !self.forward_stack.is_empty(),
        });
    }

    fn emit_loading(&mut self, loading: bool) {
        self.loading = loading;
        self.emit(EngineEvent::LoadStateChanged {
            tab: self.tab,
            loading,
        });
    }

    /// Lance le téléchargement de `current_url` sur un thread worker.
    fn start_load(&mut self) -> EngineResult<()> {
        let parsed = url::Url::parse(&self.current_url)
            .map_err(|_| EngineError::InvalidUrl(self.current_url.clone()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EngineError::InvalidUrl(self.current_url.clone()));
        }
        self.generation += 1;
        let generation = self.generation;
        let url = self.current_url.clone();
        let tx = self.fetch_tx.clone();
        self.scroll_y = 0.0;
        self.emit(EngineEvent::UrlChanged {
            tab: self.tab,
            url: url.clone(),
        });
        self.emit_loading(true);
        self.emit_nav_state();
        thread::Builder::new()
            .name("imagine-reader-fetch".into())
            .spawn(move || {
                let result = fetch(&url);
                let _ = tx.send(Fetched {
                    generation,
                    url,
                    result,
                });
            })
            .map_err(|e| EngineError::Other(e.to_string()))?;
        Ok(())
    }

    /// Intègre les pages arrivées du worker ; `true` si un redessin est nécessaire.
    pub fn poll_updates(&mut self) -> bool {
        let mut redraw = false;
        while let Ok(f) = self.fetch_rx.try_recv() {
            if f.generation != self.generation {
                continue; // résultat périmé (navigation annulée ou remplacée)
            }
            let doc = match f.result {
                Ok(d) => d,
                Err(msg) => {
                    tracing::warn!("Reader : échec du chargement de {} : {msg}", f.url);
                    ReaderDocument {
                        url: f.url.clone(),
                        title: "Chargement impossible".into(),
                        byline: None,
                        blocks: vec![ReaderBlock::Paragraph(format!(
                            "Impossible de charger {} : {msg}",
                            f.url
                        ))],
                        word_count: 0,
                        estimated_bytes: 0,
                    }
                }
            };
            self.apply_document(doc);
            redraw = true;
        }
        redraw
    }

    fn apply_document(&mut self, doc: ReaderDocument) {
        let title = if doc.title.is_empty() {
            doc.url.clone()
        } else {
            doc.title.clone()
        };
        self.document = Some(doc);
        self.emit(EngineEvent::TitleChanged {
            tab: self.tab,
            title,
        });
        self.emit_loading(false);
        self.emit_nav_state();
    }

    /// Charge un document déjà connu (tests, HTML local).
    pub fn set_document_direct(&mut self, doc: ReaderDocument) {
        self.generation += 1; // invalide tout téléchargement en cours
        self.current_url = doc.url.clone();
        self.apply_document(doc);
    }

    pub fn scroll_y(&self) -> f64 {
        self.scroll_y
    }

    pub fn scroll_by(&mut self, delta: f64) {
        self.scroll_y = (self.scroll_y + delta).max(0.0);
        self.emit(EngineEvent::ScrollChanged {
            tab: self.tab,
            scroll_y: self.scroll_y,
        });
    }

    pub fn current_url(&self) -> &str {
        &self.current_url
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }
}

impl TabRenderer for ReaderTabRenderer {
    fn kind(&self) -> EngineKind {
        EngineKind::Reader
    }

    fn composition(&self) -> Composition {
        Composition::NativeScene
    }

    fn navigate(&mut self, req: NavRequest) -> EngineResult<()> {
        let parsed =
            url::Url::parse(&req.url).map_err(|_| EngineError::InvalidUrl(req.url.clone()))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(EngineError::InvalidUrl(req.url));
        }
        if !self.current_url.is_empty() {
            self.back_stack.push(std::mem::take(&mut self.current_url));
        }
        self.forward_stack.clear();
        self.current_url = req.url;
        self.start_load()
    }

    fn go_back(&mut self) -> EngineResult<()> {
        let prev = self
            .back_stack
            .pop()
            .ok_or(EngineError::Unsupported("go_back"))?;
        let cur = std::mem::replace(&mut self.current_url, prev);
        self.forward_stack.push(cur);
        self.start_load()
    }

    fn go_forward(&mut self) -> EngineResult<()> {
        let next = self
            .forward_stack
            .pop()
            .ok_or(EngineError::Unsupported("go_forward"))?;
        let cur = std::mem::replace(&mut self.current_url, next);
        self.back_stack.push(cur);
        self.start_load()
    }

    fn reload(&mut self) -> EngineResult<()> {
        if self.current_url.is_empty() {
            return Err(EngineError::Unsupported("reload"));
        }
        self.start_load()
    }

    fn stop(&mut self) -> EngineResult<()> {
        if self.loading {
            self.generation += 1;
            self.emit_loading(false);
        }
        Ok(())
    }

    fn set_bounds(&mut self, bounds: Rect) -> EngineResult<()> {
        self.bounds = bounds;
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> EngineResult<()> {
        self.visible = visible;
        Ok(())
    }

    fn throttle(&mut self) -> EngineResult<ThrottleOutcome> {
        Ok(ThrottleOutcome::NoOp)
    }

    fn resume(&mut self) -> EngineResult<()> {
        Ok(())
    }

    fn restore_scroll(&mut self, scroll_y: f64) -> EngineResult<()> {
        self.scroll_y = scroll_y.max(0.0);
        Ok(())
    }

    fn reader_document(&self) -> Option<&ReaderDocument> {
        self.document.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;
    use std::time::Instant;

    fn serve(body: &'static str) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        thread::spawn(move || {
            for s in l.incoming().take(8) {
                let Ok(mut s) = s else { break };
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    fn wait(r: &mut ReaderTabRenderer) {
        let t = Instant::now();
        while !r.poll_updates() {
            assert!(t.elapsed() < Duration::from_secs(10), "timeout");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn contract_basics() {
        let (tx, rx) = unbounded();
        let mut r = ReaderTabRenderer::new(TabId(1), tx);
        assert_eq!(r.kind(), EngineKind::Reader);
        assert_eq!(r.composition(), Composition::NativeScene);
        assert_eq!(r.throttle().unwrap(), ThrottleOutcome::NoOp);
        assert!(matches!(
            r.navigate(NavRequest { url: "nope".into() }),
            Err(EngineError::InvalidUrl(_))
        ));
        assert!(r.go_back().is_err());
        r.scroll_by(50.0);
        r.scroll_by(-80.0);
        assert_eq!(r.scroll_y(), 0.0);
        r.restore_scroll(120.0).unwrap();
        assert_eq!(r.scroll_y(), 120.0);
        let doc = extract_reader_document(
            "https://e.com/",
            "<title>T</title><body><p>Salut le monde</p></body>",
        );
        r.set_document_direct(doc);
        assert_eq!(r.reader_document().unwrap().word_count, 3);
        let evs: Vec<_> = rx.try_iter().collect();
        assert!(evs.contains(&EngineEvent::TitleChanged {
            tab: TabId(1),
            title: "T".into()
        }));
    }

    #[test]
    fn navigates_with_history() {
        let a = serve("<title>A</title><body><article><p>page a</p></article></body>");
        let b = serve("<title>B</title><body><p>page b</p></body>");
        let (tx, rx) = unbounded();
        let mut r = ReaderTabRenderer::new(TabId(2), tx);
        r.navigate(NavRequest { url: a.clone() }).unwrap();
        assert!(r.is_loading());
        wait(&mut r);
        assert_eq!(r.reader_document().unwrap().title, "A");
        r.navigate(NavRequest { url: b.clone() }).unwrap();
        wait(&mut r);
        assert_eq!(r.reader_document().unwrap().title, "B");
        r.go_back().unwrap();
        wait(&mut r);
        assert_eq!(r.current_url(), a);
        assert_eq!(r.reader_document().unwrap().title, "A");
        r.go_forward().unwrap();
        wait(&mut r);
        assert_eq!(r.current_url(), b);
        let evs: Vec<_> = rx.try_iter().collect();
        assert!(evs.contains(&EngineEvent::NavigationState {
            tab: TabId(2),
            can_go_back: true,
            can_go_forward: false
        }));
        assert!(evs.iter().any(|e| matches!(
            e,
            EngineEvent::NavigationState {
                can_go_forward: true,
                ..
            }
        )));
        assert!(!r.is_loading());
    }

    #[test]
    fn network_error_yields_error_document() {
        let (tx, _rx) = unbounded();
        let mut r = ReaderTabRenderer::new(TabId(3), tx);
        r.navigate(NavRequest {
            url: "http://127.0.0.1:1/".into(),
        })
        .unwrap();
        wait(&mut r);
        assert_eq!(r.reader_document().unwrap().title, "Chargement impossible");
    }
}
