//! Recherche de l'Omnibox : suggestions Google, historique local, worker non bloquant.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use imagine_core::{classify_input, InputIntent};
pub use imagine_storage::HistoryEntry;

const DEBOUNCE: Duration = Duration::from_millis(120);
const GOOGLE_TIMEOUT_MS: u64 = 1500;

#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    #[error("erreur réseau : {0}")]
    Network(String),
    #[error("réponse invalide : {0}")]
    Parse(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestionKind {
    SearchGoogle,
    Autocomplete,
    History,
    DirectUrl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub kind: SuggestionKind,
    pub primary: String,
    pub secondary: Option<String>,
    pub target_url: String,
    pub completion_text: String,
}

fn google_search_url(q: &str) -> String {
    format!("https://www.google.com/search?q={}", url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>())
}

/// Analyse `["query", ["s1", "s2", ...]]` (préfixe `)]}'` toléré).
pub fn parse_google_suggestions_json(body: &str) -> Vec<String> {
    let body = body.trim_start();
    let body = body.strip_prefix(")]}'").unwrap_or(body);
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body.trim()) else {
        return Vec::new();
    };
    value
        .get(1)
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn fetch_google_suggestions(query: &str, timeout_ms: u64) -> Result<Vec<String>, SearchError> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(timeout_ms)))
        .build()
        .into();
    let encoded: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
    let url = format!("https://suggestqueries.google.com/complete/search?client=firefox&hl=fr&q={encoded}");
    let mut resp = agent.get(&url).call().map_err(|e| SearchError::Network(e.to_string()))?;
    let body = resp.body_mut().read_to_string().map_err(|e| SearchError::Network(e.to_string()))?;
    Ok(parse_google_suggestions_json(&body))
}

/// `https://doc.rust-lang.org/book/` → `doc.rust-lang.org/book`.
pub fn shorten_display_url(url: &str) -> String {
    let s = url.trim();
    let s = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
    let s = s.strip_prefix("www.").unwrap_or(s);
    s.trim_end_matches('/').to_string()
}

fn history_suggestion(e: &HistoryEntry) -> Suggestion {
    let short = shorten_display_url(&e.url);
    Suggestion {
        kind: SuggestionKind::History,
        primary: if e.title.trim().is_empty() { short.clone() } else { e.title.clone() },
        secondary: Some(short.clone()),
        target_url: e.url.clone(),
        completion_text: short,
    }
}

pub fn rank_suggestions(query: &str, google: &[String], history: &[HistoryEntry], max_items: usize) -> Vec<Suggestion> {
    let q = query.trim();
    let mut out = Vec::new();
    if q.is_empty() {
        out.extend(history.iter().take(max_items).map(history_suggestion));
        return out;
    }

    match classify_input(q) {
        InputIntent::DirectUrl(u) => out.push(Suggestion {
            kind: SuggestionKind::DirectUrl,
            primary: shorten_display_url(&u),
            secondary: Some("Aller à l'adresse".into()),
            completion_text: shorten_display_url(&u),
            target_url: u,
        }),
        InputIntent::Internal(p) => out.push(Suggestion {
            kind: SuggestionKind::DirectUrl,
            primary: q.to_string(),
            secondary: Some("Aller à l'adresse".into()),
            target_url: p.url().to_string(),
            completion_text: p.url().to_string(),
        }),
        InputIntent::Search { .. } => out.push(Suggestion {
            kind: SuggestionKind::SearchGoogle,
            primary: q.to_string(),
            secondary: Some("Recherche Google".into()),
            target_url: google_search_url(q),
            completion_text: q.to_string(),
        }),
    }

    let mut seen: Vec<String> = vec![q.to_lowercase()];
    for g in google {
        if seen.len() > 4 {
            break;
        }
        let g = g.trim();
        let key = g.to_lowercase();
        if g.is_empty() || seen.contains(&key) {
            continue;
        }
        seen.push(key);
        out.push(Suggestion {
            kind: SuggestionKind::Autocomplete,
            primary: g.to_string(),
            secondary: None,
            target_url: google_search_url(g),
            completion_text: g.to_string(),
        });
    }

    let mut urls: Vec<&str> = Vec::new();
    for e in history {
        if urls.len() >= 3 {
            break;
        }
        if urls.contains(&e.url.as_str()) {
            continue;
        }
        urls.push(&e.url);
        out.push(history_suggestion(e));
    }

    out.truncate(max_items);
    out
}

#[derive(Debug, Clone)]
pub struct OmniboxUpdate {
    pub request_id: u64,
    pub query: String,
    pub suggestions: Vec<Suggestion>,
}

struct Job {
    id: u64,
    query: String,
    history: Vec<HistoryEntry>,
}

const MAX_ITEMS: usize = 8;

pub struct OmniboxWorker {
    jobs: Option<Sender<Job>>,
    out_tx: Sender<OmniboxUpdate>,
    out_rx: Receiver<OmniboxUpdate>,
    generation: Arc<AtomicU64>,
}

impl OmniboxWorker {
    pub fn spawn() -> Self {
        let (jobs_tx, jobs_rx) = crossbeam_channel::unbounded::<Job>();
        let (out_tx, out_rx) = crossbeam_channel::unbounded::<OmniboxUpdate>();
        let generation = Arc::new(AtomicU64::new(0));
        let (g, o) = (generation.clone(), out_tx.clone());
        let spawned = thread::Builder::new().name("imagine-omnibox".into()).spawn(move || worker_loop(jobs_rx, o, g));
        if let Err(e) = spawned {
            tracing::warn!("omnibox: thread non démarré : {e}");
        }
        Self { jobs: Some(jobs_tx), out_tx, out_rx, generation }
    }

    pub fn request(&self, query: String, history_hits: Vec<HistoryEntry>, google_enabled: bool) -> u64 {
        let id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.out_tx.send(OmniboxUpdate {
            request_id: id,
            suggestions: rank_suggestions(&query, &[], &history_hits, MAX_ITEMS),
            query: query.clone(),
        });
        let q = query.trim();
        if google_enabled && q.chars().count() >= 2 && !q.contains("://") {
            if let Some(tx) = &self.jobs {
                let _ = tx.send(Job { id, query, history: history_hits });
            }
        }
        id
    }

    pub fn try_recv(&self) -> Option<OmniboxUpdate> {
        self.out_rx.try_recv().ok()
    }
}

impl Drop for OmniboxWorker {
    fn drop(&mut self) {
        // Fermer le canal de jobs met fin au thread (sans bloquer sur une requête réseau en cours).
        self.jobs.take();
    }
}

fn worker_loop(jobs: Receiver<Job>, out: Sender<OmniboxUpdate>, generation: Arc<AtomicU64>) {
    while let Ok(mut job) = jobs.recv() {
        // Debounce : la dernière saisie reçue pendant la fenêtre l'emporte.
        loop {
            match jobs.recv_timeout(DEBOUNCE) {
                Ok(newer) => job = newer,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        if generation.load(Ordering::SeqCst) != job.id {
            continue;
        }
        let google = match fetch_google_suggestions(job.query.trim(), GOOGLE_TIMEOUT_MS) {
            Ok(g) => g,
            Err(e) => {
                tracing::debug!("omnibox: suggestions Google indisponibles : {e}");
                continue;
            }
        };
        if generation.load(Ordering::SeqCst) != job.id {
            continue;
        }
        let update = OmniboxUpdate {
            request_id: job.id,
            suggestions: rank_suggestions(&job.query, &google, &job.history, MAX_ITEMS),
            query: job.query,
        };
        if out.send(update).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(url: &str, title: &str) -> HistoryEntry {
        HistoryEntry { id: 0, url: url.into(), title: title.into(), visit_count: 1, last_visited_ms: 0 }
    }

    #[test]
    fn parses_google_json() {
        let b = r#"["rus", ["rust", "", "rustc", "ruster"]]"#;
        assert_eq!(parse_google_suggestions_json(b), vec!["rust", "rustc", "ruster"]);
        let b = ")]}'\n[\"a\", [\"x\"]]";
        assert_eq!(parse_google_suggestions_json(b), vec!["x"]);
        assert!(parse_google_suggestions_json("nope").is_empty());
        assert!(parse_google_suggestions_json("[]").is_empty());
    }

    #[test]
    fn shortens_urls() {
        assert_eq!(shorten_display_url("https://doc.rust-lang.org/book/"), "doc.rust-lang.org/book");
        assert_eq!(shorten_display_url("http://www.a.com"), "a.com");
    }

    #[test]
    fn ranks_search_first() {
        let g = vec!["Rust".into(), "rust lang".into(), "rust book".into()];
        let hist = vec![h("https://a.com/", "A"), h("https://a.com/", "A bis"), h("https://b.com", "")];
        let r = rank_suggestions("rust", &g, &hist, 10);
        assert_eq!(r[0].kind, SuggestionKind::SearchGoogle);
        assert_eq!(r[0].target_url, "https://www.google.com/search?q=rust");
        assert_eq!(r[1].primary, "rust lang");
        assert_eq!(r[2].primary, "rust book");
        assert_eq!(r.iter().filter(|s| s.kind == SuggestionKind::History).count(), 2);
        let last = r.last().unwrap();
        assert_eq!(last.primary, "b.com");
        assert_eq!(last.completion_text, "b.com");
        assert_eq!(rank_suggestions("rust", &g, &hist, 2).len(), 2);
    }

    #[test]
    fn ranks_direct_and_empty() {
        let r = rank_suggestions("doc.rust-lang.org/book", &[], &[], 5);
        assert_eq!(r[0].kind, SuggestionKind::DirectUrl);
        assert_eq!(r[0].target_url, "https://doc.rust-lang.org/book");
        assert_eq!(r[0].secondary.as_deref(), Some("Aller à l'adresse"));
        let r = rank_suggestions("imagine://memory", &[], &[], 5);
        assert_eq!(r[0].target_url, "imagine://memory");
        let hist = vec![h("https://a.com", "A"), h("https://b.com", "B")];
        assert_eq!(rank_suggestions("  ", &[], &hist, 1).len(), 1);
    }

    #[test]
    fn worker_immediate_update_without_google() {
        let w = OmniboxWorker::spawn();
        let id = w.request("rust".into(), vec![h("https://a.com", "A")], false);
        let u = w.try_recv().expect("mise à jour immédiate");
        assert_eq!(u.request_id, id);
        assert_eq!(u.suggestions[0].kind, SuggestionKind::SearchGoogle);
        assert!(w.try_recv().is_none());
        let id2 = w.request("rust2".into(), vec![], false);
        assert!(id2 > id);
        drop(w);
    }
}
