use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::history::unix_now_secs;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStatus {
    InProgress,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadItem {
    pub id: u64,
    pub file_name: String,
    pub source_url: String,
    pub target_path: String,
    pub started_at: i64,
    pub status: DownloadStatus,
}

pub struct DownloadStore {
    path: PathBuf,
    items: Vec<DownloadItem>,
    next_id: u64,
}

impl DownloadStore {
    pub fn load_default() -> Self {
        Self::load_from(default_downloads_store_path())
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut items: Vec<DownloadItem> = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();

        for item in &mut items {
            if item.status == DownloadStatus::InProgress {
                item.status = DownloadStatus::Failed;
            }
        }

        let next_id = items.iter().map(|i| i.id).max().unwrap_or(0) + 1;
        Self {
            path,
            items,
            next_id,
        }
    }

    pub fn record_started(
        &mut self,
        source_url: String,
        file_name: String,
        target_path: String,
    ) -> DownloadItem {
        let item = DownloadItem {
            id: self.next_id,
            file_name,
            source_url,
            target_path,
            started_at: unix_now_secs(),
            status: DownloadStatus::InProgress,
        };
        self.next_id += 1;
        self.items.insert(0, item.clone());
        self.save();
        item
    }

    pub fn record_completed(
        &mut self,
        source_url: &str,
        target_path: Option<&Path>,
        success: bool,
    ) -> bool {
        let target_str = target_path.map(|p| p.to_string_lossy().to_string());
        let new_status = if success {
            DownloadStatus::Completed
        } else {
            DownloadStatus::Failed
        };

        let found_index = self
            .items
            .iter()
            .position(|item| {
                item.status == DownloadStatus::InProgress
                    && (target_str
                        .as_deref()
                        .map(|t| item.target_path.eq_ignore_ascii_case(t))
                        .unwrap_or(false)
                        || item.source_url == source_url)
            })
            .or_else(|| {
                self.items
                    .iter()
                    .position(|item| item.source_url == source_url)
            });

        if let Some(index) = found_index {
            let item = &mut self.items[index];
            item.status = new_status;
            if let Some(path) = target_str {
                if !path.is_empty() {
                    item.target_path = path;
                }
            }
            self.save();
            true
        } else {
            false
        }
    }

    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        if let Ok(json) = serde_json::to_string_pretty(&self.items) {
            let _ = fs::write(&self.path, json);
        }
    }
}

pub fn default_downloads_dir() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let dir = PathBuf::from(profile).join("Downloads");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }

    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Downloads");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }

    PathBuf::from("Downloads")
}

pub fn default_downloads_store_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("downloads.json");
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("downloads.json");
        }
    }

    PathBuf::from("downloads.json")
}

pub fn resolve_download_path(downloads_dir: &Path, suggested: &Path) -> PathBuf {
    let _ = fs::create_dir_all(downloads_dir);

    let file_name = suggested
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or("download");

    let candidate = downloads_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());

    for counter in 1..10_000u32 {
        let next_name = match ext {
            Some(ext) => format!("{stem} ({counter}).{ext}"),
            None => format!("{stem} ({counter})"),
        };
        let next_path = downloads_dir.join(next_name);
        if !next_path.exists() {
            return next_path;
        }
    }

    candidate
}

#[cfg(target_os = "windows")]
pub fn show_in_folder(path_str: &str) {
    use std::process::Command;

    let path = Path::new(path_str);
    if path.exists() {
        let _ = Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    } else if let Some(parent) = path.parent().filter(|p| p.exists()) {
        let _ = Command::new("explorer").arg(parent).spawn();
    } else {
        let _ = Command::new("explorer").arg(default_downloads_dir()).spawn();
    }
}

#[cfg(not(target_os = "windows"))]
pub fn show_in_folder(_path_str: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_download_lifecycle_and_persists_json() {
        let store_path = std::env::temp_dir().join(format!(
            "nere_downloads_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&store_path);

        let mut store = DownloadStore::load_from(store_path.clone());
        let item = store.record_started(
            "https://example.com/file.zip".to_string(),
            "file.zip".to_string(),
            "C:\\Downloads\\file.zip".to_string(),
        );
        assert_eq!(item.status, DownloadStatus::InProgress);

        assert!(store.record_completed(
            "https://example.com/file.zip",
            Some(Path::new("C:\\Downloads\\file.zip")),
            true,
        ));
        assert_eq!(store.items()[0].status, DownloadStatus::Completed);

        let reloaded = DownloadStore::load_from(store_path.clone());
        assert_eq!(reloaded.items().len(), 1);
        assert_eq!(reloaded.items()[0].status, DownloadStatus::Completed);
        let _ = fs::remove_file(&store_path);
    }

    #[test]
    fn avoids_overwriting_existing_download_filename() {
        let dir = std::env::temp_dir().join(format!("nere_dl_dir_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let existing = dir.join("report.pdf");
        fs::write(&existing, b"hello").unwrap();

        let resolved = resolve_download_path(&dir, Path::new("report.pdf"));
        assert_eq!(resolved.file_name().unwrap(), "report (1).pdf");

        let _ = fs::remove_file(&existing);
        let _ = fs::remove_dir(&dir);
    }
}
