use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::Serialize;

use crate::{history::HistoryStore, i18n::Language, ipc::percent_encode_query};

pub const MAX_SUGGESTIONS: usize = 3;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SuggestionItem {
    pub kind: String,
    pub label: String,
    pub value: String,
    pub sublabel: String,
}

#[derive(Debug, Serialize)]
pub struct SuggestionsPopupState {
    pub items: Vec<SuggestionItem>,
    pub selected_index: i32,
}

pub fn collect_suggestions(
    history: &Arc<Mutex<HistoryStore>>,
    query: &str,
    lang: Language,
) -> Vec<SuggestionItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let mut results = Vec::with_capacity(MAX_SUGGESTIONS);
    let mut seen = HashSet::new();

    if let Ok(store) = history.lock() {
        if let Ok(rows) = store.search_suggestions(trimmed, MAX_SUGGESTIONS) {
            for (url, title, domain) in rows {
                let key = url.to_ascii_lowercase();
                if seen.insert(key) {
                    let label = if title.trim().is_empty() {
                        domain.clone()
                    } else {
                        title
                    };
                    results.push(SuggestionItem {
                        kind: "history".to_string(),
                        label,
                        value: url,
                        sublabel: domain,
                    });
                }
                if results.len() >= MAX_SUGGESTIONS {
                    return results;
                }
            }
        }
    }

    let remaining = MAX_SUGGESTIONS.saturating_sub(results.len());
    if remaining > 0 {
        for suggestion in fetch_google_suggestions(trimmed) {
            let key = suggestion.to_ascii_lowercase();
            if seen.insert(key) {
                results.push(SuggestionItem {
                    kind: "search".to_string(),
                    label: suggestion.clone(),
                    value: suggestion,
                    sublabel: lang.search_google_sublabel().to_string(),
                });
                if results.len() >= MAX_SUGGESTIONS {
                    break;
                }
            }
        }
    }

    results.truncate(MAX_SUGGESTIONS);
    results
}

fn fetch_google_suggestions(query: &str) -> Vec<String> {
    let url = format!(
        "https://suggestqueries.google.com/complete/search?client=firefox&q={}",
        percent_encode_query(query)
    );

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(1200))
        .timeout_read(Duration::from_millis(1200))
        .timeout_write(Duration::from_millis(1200))
        .timeout(Duration::from_millis(2000))
        .build();

    let Ok(response) = agent.get(&url).call() else {
        return Vec::new();
    };

    let Ok(body) = response.into_string() else {
        return Vec::new();
    };

    parse_google_suggest_json(&body)
}

pub fn parse_google_suggest_json(raw: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };

    value
        .as_array()
        .and_then(|arr| arr.get(1))
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .take(MAX_SUGGESTIONS)
                .collect()
        })
        .unwrap_or_default()
}

pub fn build_suggestions_script(state: &SuggestionsPopupState) -> Result<String, serde_json::Error> {
    let json = serde_json::to_string(state)?
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    Ok(format!(
        "window.renderSuggestions && window.renderSuggestions({json});"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_suggest_and_caps_at_three() {
        let payload = r#"["rust",["rust lang","rust book","rustup","rust cargo","rust webview"]]"#;
        let parsed = parse_google_suggest_json(payload);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed, vec!["rust lang", "rust book", "rustup"]);
    }

    #[test]
    fn history_suggestions_never_exceed_three() {
        let mut store = HistoryStore::open_in_memory().unwrap();
        store.begin_visit(1, "https://rust-lang.org", "Rust Home");
        store.begin_visit(1, "https://doc.rust-lang.org", "Rust Docs");
        store.begin_visit(1, "https://crates.io/search?q=rust", "Rust Crates");
        store.begin_visit(1, "https://blog.rust-lang.org", "Rust Blog");
        store.finish_active_visit();

        let shared = Arc::new(Mutex::new(store));
        let results = collect_suggestions(&shared, "rust", Language::En);
        assert_eq!(results.len(), MAX_SUGGESTIONS);
        assert!(results.iter().all(|item| item.kind == "history"));
    }
}
