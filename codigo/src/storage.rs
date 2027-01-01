use crate::atomic_write;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
use url::Url;

#[derive(Clone)]
pub struct PageRecord {
    pub title: String,
    pub url: String,
    pub visits: u32,
    pub last_visited: u64,
}

#[derive(Clone)]
struct HistorySuggestion {
    value: String,
    label: String,
    url: String,
    kind: &'static str,
    search: bool,
    visits: u32,
    recency: usize,
    source_priority: u8,
}

pub const MAX_HISTORY_SUGGESTIONS: usize = 250;

fn extract_search_term(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_search_host = host.split('.').any(|label| {
        matches!(
            label,
            "google" | "bing" | "duckduckgo" | "brave" | "ecosia" | "startpage"
        )
    });
    if !is_search_host {
        return None;
    }

    parsed
        .query_pairs()
        .find(|(key, _)| key.eq_ignore_ascii_case("q") || key.eq_ignore_ascii_case("query"))
        .map(|(_, value)| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub fn build_history_suggestions(
    history: &VecDeque<PageRecord>,
    bookmarks: &VecDeque<PageRecord>,
    query: &str,
) -> Vec<serde_json::Value> {
    let query = query.trim().to_lowercase();
    let mut positions: HashMap<String, usize> =
        HashMap::with_capacity(history.len() + bookmarks.len());
    let mut items: Vec<HistorySuggestion> = Vec::with_capacity(history.len() + bookmarks.len());

    // Los marcadores se insertan primero para que, si una URL también aparece
    // en el historial, conserve la etiqueta de marcador y no se duplique.
    for (recency, record) in bookmarks.iter().enumerate() {
        let key = format!("url:{}", record.url.to_lowercase());
        if let std::collections::hash_map::Entry::Vacant(entry) = positions.entry(key) {
            entry.insert(items.len());
            items.push(HistorySuggestion {
                value: record.url.clone(),
                label: if record.title.trim().is_empty() {
                    record.url.clone()
                } else {
                    record.title.clone()
                },
                url: record.url.clone(),
                kind: "Marcador",
                search: false,
                visits: record.visits.max(1),
                recency,
                source_priority: 0,
            });
        }
    }

    // El historial ya se conserva de más reciente a más antiguo. Se mantiene
    // esa posición como desempate estable después de sumar visitas duplicadas.
    for (recency, record) in history.iter().enumerate() {
        let (value, label, kind, search) = match extract_search_term(&record.url) {
            Some(term) => (
                term.clone(),
                format!("Buscar: {term}"),
                "Búsqueda anterior",
                true,
            ),
            None => (
                record.url.clone(),
                if record.title.trim().is_empty() {
                    record.url.clone()
                } else {
                    record.title.clone()
                },
                "Página visitada",
                false,
            ),
        };
        let key = format!(
            "{}:{}",
            if search { "search" } else { "url" },
            value.to_lowercase()
        );
        match positions.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => {
                let item_index = *entry.get();
                items[item_index].visits = items[item_index]
                    .visits
                    .saturating_add(record.visits.max(1));
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(items.len());
                items.push(HistorySuggestion {
                    value,
                    label,
                    url: record.url.clone(),
                    kind,
                    search,
                    visits: record.visits.max(1),
                    recency,
                    source_priority: 1,
                });
            }
        }
    }

    let mut ranked: Vec<(u8, HistorySuggestion)> = items
        .into_iter()
        .filter_map(|item| {
            let score = if query.is_empty() {
                1
            } else if item.value.to_lowercase().starts_with(&query) {
                4
            } else if item.label.to_lowercase().contains(&query) {
                3
            } else if item.url.to_lowercase().contains(&query) {
                2
            } else {
                0
            };
            (score > 0).then_some((score, item))
        })
        .collect();

    ranked.sort_by(|(score_a, a), (score_b, b)| {
        score_b
            .cmp(score_a)
            .then_with(|| a.source_priority.cmp(&b.source_priority))
            .then_with(|| b.visits.cmp(&a.visits))
            .then_with(|| a.recency.cmp(&b.recency))
    });

    ranked
        .into_iter()
        .take(MAX_HISTORY_SUGGESTIONS)
        .map(|(_, item)| {
            serde_json::json!({
                "value": item.value,
                "label": item.label,
                "url": item.url,
                "kind": item.kind,
                "search": item.search,
                "visits": item.visits,
            })
        })
        .collect()
}

pub struct BrowserData {
    pub bookmarks: VecDeque<PageRecord>,
    pub history: VecDeque<PageRecord>,
    bookmarks_path: PathBuf,
    history_path: PathBuf,
}

impl BrowserData {
    pub fn load(data_dir: &Path) -> Self {
        fn read_records(path: &Path, limit: usize) -> VecDeque<PageRecord> {
            let parse_records = |candidate: &Path| -> Option<VecDeque<PageRecord>> {
                let raw = fs::read_to_string(candidate).ok()?;
                let value = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
                let records = value.as_array()?;
                Some(
                    records
                        .iter()
                        .filter_map(|item| {
                            Some(PageRecord {
                                title: item.get("title")?.as_str()?.to_string(),
                                url: item.get("url")?.as_str()?.to_string(),
                                visits: item.get("visits").and_then(|v| v.as_u64()).unwrap_or(1)
                                    as u32,
                                last_visited: item
                                    .get("last_visited")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0),
                            })
                        })
                        .filter(|item| {
                            item.url.starts_with("http://") || item.url.starts_with("https://")
                        })
                        .take(limit)
                        .collect(),
                )
            };

            // Recupera respaldos que una versión anterior pudo dejar al fallar
            // durante el reemplazo. Los guardados nuevos ya no generan .bak.
            parse_records(path)
                .or_else(|| parse_records(&path.with_extension("json.replace.bak")))
                .unwrap_or_default()
        }
        let bookmarks_path = data_dir.join("bookmarks.json");
        let history_path = data_dir.join("history.json");
        Self {
            bookmarks: read_records(&bookmarks_path, 500),
            history: read_records(&history_path, 250),
            bookmarks_path,
            history_path,
        }
    }

    pub fn save_records(path: &Path, records: &VecDeque<PageRecord>) {
        let value = records
            .iter()
            .map(|record| {
                serde_json::json!({
                    "title": record.title,
                    "url": record.url,
                    "visits": record.visits,
                    "last_visited": record.last_visited,
                })
            })
            .collect::<Vec<_>>();
        let Ok(bytes) = serde_json::to_vec_pretty(&value) else {
            return;
        };
        let _ = atomic_write(path, &bytes);
    }

    pub fn visit(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        let mut visits = 1;
        if let Some(index) = self.history.iter().position(|entry| entry.url == url) {
            visits += self.history.remove(index).map_or(0, |entry| entry.visits);
        }
        self.history.push_front(PageRecord {
            visits,
            title: if title.trim().is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            url: url.to_string(),
            last_visited: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        self.history.truncate(250);
        Self::save_records(&self.history_path, &self.history);
    }

    pub fn add_bookmark(&mut self, url: &str, title: &str) {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return;
        }
        if let Some(index) = self.bookmarks.iter().position(|entry| entry.url == url) {
            self.bookmarks.remove(index);
        }
        self.bookmarks.push_front(PageRecord {
            visits: 1,
            title: if title.trim().is_empty() {
                url.to_string()
            } else {
                title.to_string()
            },
            url: url.to_string(),
            last_visited: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        });
        self.bookmarks.truncate(500);
        Self::save_records(&self.bookmarks_path, &self.bookmarks);
    }

    pub fn remove_bookmark(&mut self, index: usize) {
        if index < self.bookmarks.len() {
            self.bookmarks.remove(index);
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
    }

    pub fn update_bookmark(&mut self, index: usize, title: &str) {
        let title = title.trim().chars().take(160).collect::<String>();
        if title.is_empty() {
            return;
        }
        if let Some(record) = self.bookmarks.get_mut(index) {
            record.title = title;
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
    }

    pub fn remove_history(&mut self, index: usize) {
        if index < self.history.len() {
            self.history.remove(index);
            Self::save_records(&self.history_path, &self.history);
        }
    }

    pub fn import_bookmarks(&mut self, items: &[serde_json::Value]) -> usize {
        let mut imported = 0usize;
        for item in items.iter().take(500) {
            let Some(url) = item.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            let Ok(parsed) = Url::parse(url) else {
                continue;
            };
            if !matches!(parsed.scheme(), "http" | "https") {
                continue;
            }
            let title = item
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or(url)
                .trim()
                .chars()
                .take(160)
                .collect::<String>();
            let title = if title.is_empty() {
                url.to_string()
            } else {
                title
            };
            if let Some(position) = self.bookmarks.iter().position(|record| record.url == url) {
                self.bookmarks.remove(position);
            }
            self.bookmarks.push_front(PageRecord {
                title,
                url: url.to_string(),
                visits: 1,
                last_visited: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs(),
            });
            imported += 1;
        }
        self.bookmarks.truncate(500);
        if imported > 0 {
            Self::save_records(&self.bookmarks_path, &self.bookmarks);
        }
        imported
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        Self::save_records(&self.history_path, &self.history);
    }

    pub fn update_history_title(&mut self, url: &str, title: &str) {
        if title.trim().is_empty() {
            return;
        }
        if let Some(record) = self.history.iter_mut().find(|record| record.url == url) {
            record.title = title.to_string();
            Self::save_records(&self.history_path, &self.history);
        }
    }

    pub fn suggestions_json(&self, query: &str) -> Vec<serde_json::Value> {
        build_history_suggestions(&self.history, &self.bookmarks, query)
    }

    pub fn records_json(records: &VecDeque<PageRecord>) -> Vec<serde_json::Value> {
        records
            .iter()
            .map(|record| {
                serde_json::json!({
                    "title": record.title,
                    "url": record.url,
                    "lastVisited": record.last_visited,
                })
            })
            .collect()
    }
}

