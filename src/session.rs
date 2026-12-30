use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SavedTab {
    pub url: String,
    pub title: String,
    pub keep_awake: bool,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionData {
    pub active_index: usize,
    pub tabs: Vec<SavedTab>,
}

pub fn default_session_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("session.json");
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("session.json");
        }
    }

    PathBuf::from("session.json")
}

pub fn save_session(session: &SessionData) -> io::Result<()> {
    save_session_to(&default_session_path(), session)
}

pub fn load_session() -> Option<SessionData> {
    load_session_from(&default_session_path())
}

pub fn save_session_to(path: &Path, session: &SessionData) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let json = serde_json::to_string_pretty(session).map_err(io::Error::other)?;
    fs::write(path, json)
}

pub fn load_session_from(path: &Path) -> Option<SessionData> {
    let raw = fs::read_to_string(path).ok()?;
    let mut session: SessionData = serde_json::from_str(&raw).ok()?;
    if session.tabs.is_empty() {
        return None;
    }
    session.active_index = session.active_index.min(session.tabs.len() - 1);
    Some(session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saves_and_loads_session_round_trip() {
        let test_path = std::env::temp_dir().join(format!(
            "nere_session_test_{}.json",
            std::process::id()
        ));

        let session = SessionData {
            active_index: 1,
            tabs: vec![
                SavedTab {
                    url: "nere://newtab".to_string(),
                    title: "Yeni Sekme".to_string(),
                    keep_awake: false,
                },
                SavedTab {
                    url: "https://www.youtube.com/watch?v=abc123".to_string(),
                    title: "Rust Tutorial".to_string(),
                    keep_awake: true,
                },
            ],
        };

        save_session_to(&test_path, &session).unwrap();
        let loaded = load_session_from(&test_path).unwrap();
        let _ = fs::remove_file(&test_path);

        assert_eq!(loaded, session);
    }

    #[test]
    fn returns_none_for_missing_or_empty_session() {
        let missing_path = std::env::temp_dir().join("nere_nonexistent_session_file.json");
        assert!(load_session_from(&missing_path).is_none());

        let empty_path = std::env::temp_dir().join(format!(
            "nere_session_empty_{}.json",
            std::process::id()
        ));
        let empty = SessionData {
            active_index: 0,
            tabs: Vec::new(),
        };
        save_session_to(&empty_path, &empty).unwrap();
        assert!(load_session_from(&empty_path).is_none());
        let _ = fs::remove_file(&empty_path);
    }
}
