//! Recherche de l'Omnibox : suggestions Google, historique local, worker non bloquant.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use imagine_core::{classify_input, InputIntent, InternalPage, RecentSearch, SearchEngineId};
pub use imagine_storage::HistoryEntry;
use imagine_storage::{extract_search_query_from_url, normalize_search_query};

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
    pub recent_search: bool,
    pub primary: String,
    pub secondary: Option<String>,
    pub target_url: String,
    pub completion_text: String,
}

impl Suggestion {
    pub fn search_query(&self) -> Option<&str> {
        (self.recent_search
            || matches!(
                self.kind,
                SuggestionKind::SearchGoogle | SuggestionKind::Autocomplete
            ))
        .then_some(&self.primary)
    }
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
    let url = format!(
        "https://suggestqueries.google.com/complete/search?client=firefox&hl=fr&q={encoded}"
    );
    let mut resp = agent
        .get(&url)
        .call()
        .map_err(|e| SearchError::Network(e.to_string()))?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| SearchError::Network(e.to_string()))?;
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
        recent_search: false,
        primary: if e.title.trim().is_empty() {
            short.clone()
        } else {
            e.title.clone()
        },
        secondary: Some(short.clone()),
        target_url: e.url.clone(),
        completion_text: short,
    }
}

fn search_suggestion(kind: SuggestionKind, query: &str, label: Option<&str>) -> Suggestion {
    Suggestion {
        kind,
        recent_search: false,
        primary: query.to_owned(),
        secondary: label.map(str::to_owned),
        target_url: SearchEngineId::Google.search_url(query),
        completion_text: query.to_owned(),
    }
}

fn history_match(entry: &HistoryEntry, query: &str) -> u8 {
    if query.is_empty() {
        return 1;
    }
    let url = if query.contains("://") {
        normalize_search_query(&entry.url)
    } else {
        normalize_search_query(&shorten_display_url(&entry.url))
    };
    let title = normalize_search_query(&entry.title);
    if title.starts_with(query) || url.starts_with(query) {
        2
    } else if query
        .split_whitespace()
        .all(|term| title.contains(term) || url.contains(term))
    {
        1
    } else {
        0
    }
}

/// Fusionne les résultats locaux (recherches déjà classées par le stockage) et Google.
pub fn rank_suggestions(
    query: &str,
    google: &[String],
    history: &[HistoryEntry],
    recent_searches: &[RecentSearch],
    max_items: usize,
) -> Vec<Suggestion> {
    let q = query.trim();
    let norm = normalize_search_query(q);
    let mut out = Vec::new();
    if !q.is_empty() {
        out.push(match classify_input(q) {
            InputIntent::DirectUrl(url) => Suggestion {
                kind: SuggestionKind::DirectUrl,
                recent_search: false,
                primary: shorten_display_url(&url),
                secondary: Some("Aller à l'adresse".into()),
                completion_text: shorten_display_url(&url),
                target_url: url,
            },
            InputIntent::Internal(page) => {
                let url = if InternalPage::is_catalog_alias(q) {
                    q.trim().trim_end_matches('/').to_ascii_lowercase()
                } else {
                    page.url().to_owned()
                };
                Suggestion {
                    kind: SuggestionKind::DirectUrl,
                    recent_search: false,
                    primary: q.to_owned(),
                    secondary: Some("Aller à l'adresse".into()),
                    completion_text: url.clone(),
                    target_url: url,
                }
            }
            InputIntent::Search { .. } => {
                search_suggestion(SuggestionKind::SearchGoogle, q, Some("Recherche Google"))
            }
        });
    }

    let mut seen_queries = HashSet::from([norm.clone()]);
    let mut recent = Vec::new();
    for entry in recent_searches {
        let key = normalize_search_query(&entry.query);
        if key.contains(&norm) && seen_queries.insert(key) {
            recent.push(Suggestion {
                recent_search: true,
                ..search_suggestion(
                    SuggestionKind::History,
                    &entry.query,
                    Some("Recherche récente"),
                )
            });
        }
    }
    out.extend(recent.into_iter().take(if q.is_empty() { 3 } else { 4 }));

    let mut seen_google = seen_queries.clone();
    let google: Vec<_> = google
        .iter()
        .map(|g| g.trim())
        .filter(|g| {
            let key = normalize_search_query(g);
            !norm.is_empty() && key.starts_with(&norm) && seen_google.insert(key)
        })
        .take(4)
        .collect();

    let newest_visit = history
        .iter()
        .map(|entry| entry.last_visited_ms)
        .max()
        .unwrap_or(0);
    let mut relevant_history: Vec<_> = history
        .iter()
        .filter_map(|entry| {
            let relevance = history_match(entry, &norm);
            (relevance > 0).then(|| {
                let age_days = (newest_visit - entry.last_visited_ms) as f64 / 86_400_000.0;
                let score = if q.is_empty() {
                    0.0
                } else {
                    6.0 / (1.0 + age_days / 30.0) + f64::from(entry.visit_count).ln_1p()
                };
                (relevance, score, entry)
            })
        })
        .collect();
    relevant_history.sort_by(|(relevance_a, score_a, a), (relevance_b, score_b, b)| {
        relevance_b
            .cmp(relevance_a)
            .then_with(|| score_b.total_cmp(score_a))
            .then_with(|| b.last_visited_ms.cmp(&a.last_visited_ms))
    });
    let mut seen_urls: HashSet<_> = out
        .first()
        .filter(|s| s.kind == SuggestionKind::DirectUrl)
        .map(|s| shorten_display_url(&s.target_url))
        .into_iter()
        .collect();
    let history_limit = if q.is_empty() { 5 } else { 3 };
    // Laisse une place à Google quand une suggestion complète la saisie.
    let history_limit =
        history_limit.min(max_items.saturating_sub(out.len() + usize::from(!google.is_empty())));
    out.extend(
        relevant_history
            .into_iter()
            .map(|(_, _, entry)| entry)
            .filter(|entry| {
                !extract_search_query_from_url(&entry.url)
                    .is_some_and(|q| seen_queries.contains(&normalize_search_query(&q)))
                    && seen_urls.insert(shorten_display_url(&entry.url))
            })
            .take(history_limit)
            .map(history_suggestion),
    );

    out.extend(
        google
            .into_iter()
            .map(|g| search_suggestion(SuggestionKind::Autocomplete, g, None)),
    );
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
    recent_searches: Vec<RecentSearch>,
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
        let spawned = thread::Builder::new()
            .name("imagine-omnibox".into())
            .spawn(move || worker_loop(jobs_rx, o, g));
        if let Err(e) = spawned {
            tracing::warn!("omnibox: thread non démarré : {e}");
        }
        Self {
            jobs: Some(jobs_tx),
            out_tx,
            out_rx,
            generation,
        }
    }

    pub fn request(
        &self,
        query: String,
        history_hits: Vec<HistoryEntry>,
        recent_searches: Vec<RecentSearch>,
        google_enabled: bool,
    ) -> u64 {
        let id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.out_tx.send(OmniboxUpdate {
            request_id: id,
            suggestions: rank_suggestions(&query, &[], &history_hits, &recent_searches, MAX_ITEMS),
            query: query.clone(),
        });
        let q = query.trim();
        if google_enabled && q.chars().count() >= 2 && !q.contains("://") {
            if let Some(tx) = &self.jobs {
                let _ = tx.send(Job {
                    id,
                    query,
                    history: history_hits,
                    recent_searches,
                });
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
            suggestions: rank_suggestions(
                &job.query,
                &google,
                &job.history,
                &job.recent_searches,
                MAX_ITEMS,
            ),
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
        HistoryEntry {
            id: 0,
            url: url.into(),
            title: title.into(),
            visit_count: 1,
            last_visited_ms: 0,
        }
    }

    #[test]
    fn parses_google_json() {
        let b = r#"["rus", ["rust", "", "rustc", "ruster"]]"#;
        assert_eq!(
            parse_google_suggestions_json(b),
            vec!["rust", "rustc", "ruster"]
        );
        let b = ")]}'\n[\"a\", [\"x\"]]";
        assert_eq!(parse_google_suggestions_json(b), vec!["x"]);
        assert!(parse_google_suggestions_json("nope").is_empty());
        assert!(parse_google_suggestions_json("[]").is_empty());
    }

    #[test]
    fn shortens_urls() {
        assert_eq!(
            shorten_display_url("https://doc.rust-lang.org/book/"),
            "doc.rust-lang.org/book"
        );
        assert_eq!(shorten_display_url("http://www.a.com"), "a.com");
    }

    fn recent(query: &str) -> RecentSearch {
        RecentSearch {
            query: query.into(),
            search_count: 1,
            last_used_ms: 0,
        }
    }

    #[test]
    fn ranks_recent_searches_and_deduplicates_results() {
        let google = [
            "MÉTÉO",
            "météo paris",
            "meteo Lyon",
            "MÉTÉO LYON",
            "Paris météo",
        ];
        let google = google.map(str::to_owned);
        let history = [
            h("https://a.com/", "Prévisions météo"),
            h("https://b.com/", "Météo du jour"),
            h("https://a.com/", "Prévisions météo"),
            h(
                "https://www.google.com/search?q=M%C3%A9t%C3%A9o+Paris",
                "météo Paris",
            ),
            h("https://unrelated.com/", "Autre"),
        ];
        let recent = [
            recent("MÉTÉO  Paris"),
            recent("Météo"),
            recent("Actualités"),
        ];
        let results = rank_suggestions("meteo", &google, &history, &recent, 8);
        let titles: Vec<_> = results
            .iter()
            .map(|s| (s.kind, s.recent_search, s.primary.as_str()))
            .collect();
        assert_eq!(
            titles,
            [
                (SuggestionKind::SearchGoogle, false, "meteo"),
                (SuggestionKind::History, true, "MÉTÉO  Paris"),
                (SuggestionKind::History, false, "Météo du jour"),
                (SuggestionKind::History, false, "Prévisions météo"),
                (SuggestionKind::Autocomplete, false, "meteo Lyon"),
            ]
        );
        assert_eq!(results[1].secondary.as_deref(), Some("Recherche récente"));
        assert_eq!(
            rank_suggestions("meteo", &google, &history, &recent, 2).len(),
            2
        );
    }

    #[test]
    fn empty_query_lists_three_recent_searches_then_five_unique_sites() {
        let recent = [
            recent("rust lang"),
            recent("météo"),
            recent("wgpu"),
            recent("autre"),
        ];
        let history = [
            h("https://www.google.com/search?q=Rust+lang", "Rust lang"),
            h("https://a.com/", "A"),
            h("https://a.com/", "A bis"),
            h("https://b.com/", "B"),
            h("https://c.com/", "C"),
            h("https://d.com/", "D"),
            h("https://e.com/", "E"),
            h("https://f.com/", "F"),
        ];
        let results = rank_suggestions("   ", &["inutilisée".into()], &history, &recent, 8);
        assert!(results[..3].iter().all(|s| s.recent_search));
        assert_eq!(
            results
                .iter()
                .map(|s| s.primary.as_str())
                .collect::<Vec<_>>(),
            ["rust lang", "météo", "wgpu", "A", "B", "C", "D", "E"]
        );
    }

    #[test]
    fn ranks_direct_and_empty() {
        let r = rank_suggestions("doc.rust-lang.org/book", &[], &[], &[], 5);
        assert_eq!(r[0].kind, SuggestionKind::DirectUrl);
        assert_eq!(r[0].target_url, "https://doc.rust-lang.org/book");
        assert_eq!(r[0].secondary.as_deref(), Some("Aller à l'adresse"));
        let r = rank_suggestions("imagine://memory", &[], &[], &[], 5);
        assert_eq!(r[0].target_url, "imagine://memory");
        let hist = vec![h("https://a.com", "A"), h("https://b.com", "B")];
        assert_eq!(rank_suggestions("  ", &[], &hist, &[], 1).len(), 1);
    }

    #[test]
    fn preserves_catalog_aliases_in_internal_suggestions() {
        let store = rank_suggestions("imagine://store", &[], &[], &[], 5);
        assert_eq!(store[0].kind, SuggestionKind::DirectUrl);
        assert_eq!(store[0].target_url, "imagine://store");
        assert_eq!(store[0].completion_text, "imagine://store");
        assert!(InternalPage::is_catalog_alias(&store[0].target_url));

        let catalogue = rank_suggestions(" IMAGINE://Catalogue/ ", &[], &[], &[], 5);
        assert_eq!(catalogue[0].kind, SuggestionKind::DirectUrl);
        assert_eq!(catalogue[0].target_url, "imagine://catalogue");
        assert_eq!(catalogue[0].completion_text, "imagine://catalogue");
        assert!(InternalPage::is_catalog_alias(&catalogue[0].target_url));

        let ext = rank_suggestions("imagine://extensions", &[], &[], &[], 5);
        assert_eq!(ext[0].kind, SuggestionKind::DirectUrl);
        assert_eq!(ext[0].target_url, "imagine://extensions");
        assert_eq!(ext[0].completion_text, "imagine://extensions");
        assert!(!InternalPage::is_catalog_alias(&ext[0].target_url));
    }

    #[test]
    fn worker_immediate_update_without_google() {
        let w = OmniboxWorker::spawn();
        let id = w.request("rust".into(), vec![h("https://a.com", "A")], vec![], false);
        let u = w.try_recv().expect("mise à jour immédiate");
        assert_eq!(u.request_id, id);
        assert_eq!(u.suggestions[0].kind, SuggestionKind::SearchGoogle);
        assert!(w.try_recv().is_none());
        let id2 = w.request("rust2".into(), vec![], vec![], false);
        assert!(id2 > id);
        drop(w);
    }
}
