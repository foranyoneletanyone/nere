use std::{
    fs,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::{downloads::default_downloads_dir, ipc::is_internal_url};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VisitRecord {
    pub id: i64,
    pub tab_id: u64,
    pub url: String,
    pub domain: String,
    pub title: String,
    pub entered_at: i64,
    pub left_at: Option<i64>,
    pub duration_secs: i64,
    pub visit_count: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct DomainSummary {
    pub domain: String,
    pub total_duration_secs: i64,
    pub visit_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistorySnapshot {
    pub visits: Vec<VisitRecord>,
    pub domains: Vec<DomainSummary>,
    pub total_visits: i64,
    pub total_duration_secs: i64,
}

struct ActiveVisit {
    visit_id: i64,
    tab_id: u64,
    url: String,
    started_monotonic: Instant,
}

pub struct HistoryStore {
    conn: Connection,
    active_visit: Option<ActiveVisit>,
}

impl HistoryStore {
    pub fn open_default() -> rusqlite::Result<Self> {
        Self::open_at(&default_history_db_path())
    }

    pub fn open_at(path: &Path) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let conn = Connection::open(path)?;
        let store = Self {
            conn,
            active_visit: None,
        };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            active_visit: None,
        };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> rusqlite::Result<()> {
        self.conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS visits (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 tab_id INTEGER NOT NULL,
                 url TEXT NOT NULL,
                 domain TEXT NOT NULL,
                 title TEXT NOT NULL,
                 entered_at INTEGER NOT NULL,
                 left_at INTEGER,
                 duration_secs INTEGER NOT NULL DEFAULT 0,
                 visit_count INTEGER NOT NULL DEFAULT 1
             );
             CREATE INDEX IF NOT EXISTS idx_visits_entered_at ON visits(entered_at DESC);
             CREATE INDEX IF NOT EXISTS idx_visits_domain ON visits(domain);
             CREATE INDEX IF NOT EXISTS idx_visits_url ON visits(url);",
        )
    }

    pub fn begin_visit(&mut self, tab_id: u64, url: &str, title: &str) {
        let trimmed = url.trim();
        if !is_recordable_url(trimmed) {
            self.finish_active_visit();
            return;
        }

        if let Some(active) = &self.active_visit {
            if active.tab_id == tab_id && active.url == trimmed {
                return;
            }
        }

        self.finish_active_visit();

        let domain = extract_domain(trimmed);
        let clean_title = if title.trim().is_empty() {
            domain.clone()
        } else {
            title.trim().to_string()
        };

        let existing_count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM visits WHERE url = ?1",
                params![trimmed],
                |row| row.get(0),
            )
            .unwrap_or(0);
        let visit_count = existing_count + 1;
        let entered_at = unix_now_secs();

        if self
            .conn
            .execute(
                "INSERT INTO visits (tab_id, url, domain, title, entered_at, left_at, duration_secs, visit_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL, 0, ?6)",
                params![tab_id as i64, trimmed, domain, clean_title, entered_at, visit_count],
            )
            .is_ok()
        {
            let visit_id = self.conn.last_insert_rowid();
            self.active_visit = Some(ActiveVisit {
                visit_id,
                tab_id,
                url: trimmed.to_string(),
                started_monotonic: Instant::now(),
            });
        }
    }

    pub fn finish_active_visit(&mut self) {
        let Some(active) = self.active_visit.take() else {
            return;
        };

        let duration_secs = active.started_monotonic.elapsed().as_secs() as i64;
        let left_at = unix_now_secs();
        let _ = self.conn.execute(
            "UPDATE visits SET left_at = ?1, duration_secs = ?2 WHERE id = ?3",
            params![left_at, duration_secs, active.visit_id],
        );
    }

    pub fn update_title_for_tab(&mut self, tab_id: u64, url: &str, title: &str) {
        let clean_title = title.trim();
        if clean_title.is_empty() {
            return;
        }

        if let Some(active) = &self.active_visit {
            if active.tab_id == tab_id {
                let _ = self.conn.execute(
                    "UPDATE visits SET title = ?1 WHERE id = ?2",
                    params![clean_title, active.visit_id],
                );
                return;
            }
        }

        if is_recordable_url(url) {
            let _ = self.conn.execute(
                "UPDATE visits
                 SET title = ?1
                 WHERE id = (
                     SELECT id FROM visits
                     WHERE tab_id = ?2 AND url = ?3
                     ORDER BY id DESC
                     LIMIT 1
                 )",
                params![clean_title, tab_id as i64, url.trim()],
            );
        }
    }

    pub fn delete_visit(&mut self, id: i64) -> rusqlite::Result<bool> {
        if let Some(active) = &self.active_visit {
            if active.visit_id == id {
                self.active_visit = None;
            }
        }
        let affected = self
            .conn
            .execute("DELETE FROM visits WHERE id = ?1", params![id])?;
        Ok(affected > 0)
    }

    pub fn search_suggestions(
        &self,
        query: &str,
        limit: usize,
    ) -> rusqlite::Result<Vec<(String, String, String)>> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let pattern = format!("%{}%", trimmed.to_lowercase());
        let mut stmt = self.conn.prepare(
            "SELECT url,
                    (SELECT title FROM visits v2 WHERE v2.url = visits.url ORDER BY v2.id DESC LIMIT 1) AS latest_title,
                    domain
             FROM visits
             WHERE lower(url) LIKE ?1 OR lower(title) LIKE ?1 OR lower(domain) LIKE ?1
             GROUP BY url
             ORDER BY COUNT(*) DESC, MAX(entered_at) DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, limit as i64], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
        rows.collect()
    }

    pub fn query_snapshot(
        &self,
        filter: Option<&str>,
        limit: usize,
    ) -> rusqlite::Result<HistorySnapshot> {
        let filter_trimmed = filter.map(str::trim).filter(|s| !s.is_empty());
        let like_pattern = filter_trimmed.map(|q| format!("%{}%", q.to_lowercase()));

        let visits = if let Some(pattern) = &like_pattern {
            let mut stmt = self.conn.prepare(
                "SELECT id, tab_id, url, domain, title, entered_at, left_at, duration_secs, visit_count
                 FROM visits
                 WHERE lower(url) LIKE ?1 OR lower(title) LIKE ?1 OR lower(domain) LIKE ?1
                 ORDER BY entered_at DESC, id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![pattern, limit as i64], map_visit_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, tab_id, url, domain, title, entered_at, left_at, duration_secs, visit_count
                 FROM visits
                 ORDER BY entered_at DESC, id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit as i64], map_visit_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let domains = if let Some(pattern) = &like_pattern {
            let mut stmt = self.conn.prepare(
                "SELECT domain, COALESCE(SUM(duration_secs), 0) AS total_dur, COUNT(*) AS cnt
                 FROM visits
                 WHERE lower(url) LIKE ?1 OR lower(title) LIKE ?1 OR lower(domain) LIKE ?1
                 GROUP BY domain
                 ORDER BY total_dur DESC, cnt DESC
                 LIMIT 20",
            )?;
            let rows = stmt.query_map(params![pattern], |row| {
                Ok(DomainSummary {
                    domain: row.get(0)?,
                    total_duration_secs: row.get(1)?,
                    visit_count: row.get(2)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT domain, COALESCE(SUM(duration_secs), 0) AS total_dur, COUNT(*) AS cnt
                 FROM visits
                 GROUP BY domain
                 ORDER BY total_dur DESC, cnt DESC
                 LIMIT 20",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(DomainSummary {
                    domain: row.get(0)?,
                    total_duration_secs: row.get(1)?,
                    visit_count: row.get(2)?,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let (total_visits, total_duration_secs): (i64, i64) = if let Some(pattern) = &like_pattern {
            self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(duration_secs), 0)
                 FROM visits
                 WHERE lower(url) LIKE ?1 OR lower(title) LIKE ?1 OR lower(domain) LIKE ?1",
                params![pattern],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        } else {
            self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(duration_secs), 0) FROM visits",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
        };

        Ok(HistorySnapshot {
            visits,
            domains,
            total_visits,
            total_duration_secs,
        })
    }

    pub fn export_all_visits(&self) -> rusqlite::Result<Vec<VisitRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, tab_id, url, domain, title, entered_at, left_at, duration_secs, visit_count
             FROM visits
             ORDER BY entered_at DESC, id DESC",
        )?;
        let rows = stmt.query_map([], map_visit_row)?;
        rows.collect()
    }

    pub fn export_to_downloads(&self, format: &str) -> Result<PathBuf, String> {
        let visits = self
            .export_all_visits()
            .map_err(|e| format!("Veritabanı okunamadı: {e}"))?;
        let ts = unix_now_secs();
        let dir = default_downloads_dir();
        let _ = fs::create_dir_all(&dir);

        match format.to_ascii_lowercase().as_str() {
            "csv" => {
                let path = dir.join(format!("nere-history-{ts}.csv"));
                let csv = format_visits_csv(&visits);
                fs::write(&path, csv).map_err(|e| format!("CSV yazılamadı: {e}"))?;
                Ok(path)
            }
            _ => {
                let path = dir.join(format!("nere-history-{ts}.json"));
                let json = serde_json::to_string_pretty(&visits)
                    .map_err(|e| format!("JSON oluşturulamadı: {e}"))?;
                fs::write(&path, json).map_err(|e| format!("JSON yazılamadı: {e}"))?;
                Ok(path)
            }
        }
    }
}

pub fn default_history_db_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("history.db");
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("history.db");
        }
    }

    PathBuf::from("history.db")
}

fn map_visit_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<VisitRecord> {
    Ok(VisitRecord {
        id: row.get(0)?,
        tab_id: row.get::<_, i64>(1)?.max(0) as u64,
        url: row.get(2)?,
        domain: row.get(3)?,
        title: row.get(4)?,
        entered_at: row.get(5)?,
        left_at: row.get(6)?,
        duration_secs: row.get(7)?,
        visit_count: row.get(8)?,
    })
}

fn is_recordable_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    if is_internal_url(&lower) {
        return false;
    }
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub fn extract_domain(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let authority = without_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let host = host_port.split_once(':').map(|(h, _)| h).unwrap_or(host_port);
    host.trim().to_ascii_lowercase()
}

fn format_visits_csv(visits: &[VisitRecord]) -> String {
    let mut out = String::from(
        "\u{FEFF}id,tab_id,domain,title,url,entered_at,left_at,duration_secs,visit_count\r\n",
    );
    for v in visits {
        let left_str = v.left_at.map(|ts| ts.to_string()).unwrap_or_default();
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{}\r\n",
            v.id,
            v.tab_id,
            csv_escape(&v.domain),
            csv_escape(&v.title),
            csv_escape(&v.url),
            v.entered_at,
            left_str,
            v.duration_secs,
            v.visit_count
        ));
    }
    out
}

fn csv_escape(field: &str) -> String {
    if field.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

pub fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_visits_tracks_counts_titles_and_filters() {
        let mut store = HistoryStore::open_in_memory().unwrap();

        // Internal pages are ignored.
        store.begin_visit(1, "nere://newtab", "Yeni Sekme");
        assert_eq!(store.query_snapshot(None, 50).unwrap().total_visits, 0);

        store.begin_visit(1, "https://www.rust-lang.org/", "Rust");
        store.update_title_for_tab(1, "https://www.rust-lang.org/", "Rust Programming Language");
        store.begin_visit(1, "https://github.com/rust-lang", "GitHub");
        store.begin_visit(2, "https://www.rust-lang.org/", "Rust");
        store.finish_active_visit();

        let all = store.query_snapshot(None, 50).unwrap();
        assert_eq!(all.total_visits, 3);
        assert_eq!(all.visits[0].url, "https://www.rust-lang.org/");
        assert_eq!(all.visits[0].visit_count, 2);
        assert_eq!(all.visits[0].tab_id, 2);
        assert!(all.visits[0].left_at.is_some());
        assert_eq!(all.visits[2].title, "Rust Programming Language");

        let filtered = store.query_snapshot(Some("github"), 50).unwrap();
        assert_eq!(filtered.total_visits, 1);
        assert_eq!(filtered.visits[0].domain, "github.com");

        assert!(store.delete_visit(all.visits[0].id).unwrap());
        assert_eq!(store.query_snapshot(None, 50).unwrap().total_visits, 2);
    }

    #[test]
    fn formats_csv_with_proper_escaping() {
        let csv = format_visits_csv(&[VisitRecord {
            id: 1,
            tab_id: 2,
            url: "https://example.com/?a=1&b=2".to_string(),
            domain: "example.com".to_string(),
            title: "Hello, \"World\"".to_string(),
            entered_at: 1700000000,
            left_at: Some(1700000042),
            duration_secs: 42,
            visit_count: 1,
        }]);

        assert!(csv.contains("\"Hello, \"\"World\"\"\""));
        assert!(csv.contains(",42,1\r\n"));
    }
}
