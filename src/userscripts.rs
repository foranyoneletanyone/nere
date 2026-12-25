use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
pub struct UserscriptMeta {
    pub file_name: String,
    pub name: String,
    pub description: String,
    pub matches: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
struct LoadedUserscript {
    meta: UserscriptMeta,
    source: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UserscriptStateFile {
    disabled: Vec<String>,
}

pub struct UserscriptManager {
    scripts_dir: PathBuf,
    state_path: PathBuf,
    disabled: HashSet<String>,
    scripts: Vec<LoadedUserscript>,
}

impl UserscriptManager {
    pub fn load_default() -> Self {
        let scripts_dir = default_scripts_dir();
        let state_path = default_scripts_state_path();
        Self::load_from(scripts_dir, state_path)
    }

    pub fn load_from(scripts_dir: PathBuf, state_path: PathBuf) -> Self {
        let _ = fs::create_dir_all(&scripts_dir);
        let disabled: HashSet<String> = fs::read_to_string(&state_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<UserscriptStateFile>(&raw).ok())
            .map(|s| s.disabled.into_iter().collect())
            .unwrap_or_default();

        let mut manager = Self {
            scripts_dir,
            state_path,
            disabled,
            scripts: Vec::new(),
        };
        manager.reload();
        manager
    }

    pub fn scripts_dir_string(&self) -> String {
        self.scripts_dir.to_string_lossy().to_string()
    }

    pub fn reload(&mut self) {
        let _ = fs::create_dir_all(&self.scripts_dir);
        let mut loaded = Vec::new();

        if let Ok(entries) = fs::read_dir(&self.scripts_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let is_js = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.eq_ignore_ascii_case("js"))
                    .unwrap_or(false);
                if !is_js {
                    continue;
                }

                let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Ok(source) = fs::read_to_string(&path) else {
                    continue;
                };

                let enabled = !self.disabled.contains(file_name);
                let meta = parse_metadata(file_name, &source, enabled);
                loaded.push(LoadedUserscript { meta, source });
            }
        }

        loaded.sort_by(|a, b| a.meta.name.to_lowercase().cmp(&b.meta.name.to_lowercase()));
        self.scripts = loaded;
    }

    pub fn list_meta(&self) -> Vec<UserscriptMeta> {
        self.scripts.iter().map(|s| s.meta.clone()).collect()
    }

    pub fn set_enabled(&mut self, file_name: &str, enabled: bool) -> bool {
        let mut found = false;
        for script in &mut self.scripts {
            if script.meta.file_name == file_name {
                script.meta.enabled = enabled;
                found = true;
            }
        }

        if !found {
            return false;
        }

        if enabled {
            self.disabled.remove(file_name);
        } else {
            self.disabled.insert(file_name.to_string());
        }
        self.save_state();
        true
    }

    pub fn build_combined_init_script(&self) -> String {
        let enabled_scripts: Vec<&LoadedUserscript> = self
            .scripts
            .iter()
            .filter(|s| s.meta.enabled && !s.meta.matches.is_empty())
            .collect();

        if enabled_scripts.is_empty() {
            return String::new();
        }

        let mut body = String::from(
            r##"(function () {
  if (location.hostname === "nere.localhost" || location.protocol === "nere:") return;
  function matchPattern(pattern, url) {
    try {
      const escaped = pattern
        .replace(/[.+?^${}()|[\]\\]/g, "\\$&")
        .replace(/\*/g, ".*");
      return new RegExp("^" + escaped + "$", "i").test(url);
    } catch (_) {
      return false;
    }
  }
  function runWhenReady(fn) {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", fn, { once: true });
    } else {
      fn();
    }
  }
"##,
        );

        for script in enabled_scripts {
            let patterns_json =
                serde_json::to_string(&script.meta.matches).unwrap_or_else(|_| "[]".to_string());
            let name_json =
                serde_json::to_string(&script.meta.name).unwrap_or_else(|_| "\"script\"".to_string());
            body.push_str(&format!(
                "  if ({patterns_json}.some((p) => matchPattern(p, location.href))) {{\n    runWhenReady(function () {{\n      try {{\n{}\n      }} catch (e) {{ console.error('[Nere Userscript]', {name_json}, e); }}\n    }});\n  }}\n",
                script.source
            ));
        }

        body.push_str("})();");
        body
    }

    fn save_state(&self) {
        if let Some(parent) = self.state_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let mut disabled: Vec<String> = self.disabled.iter().cloned().collect();
        disabled.sort();
        let state = UserscriptStateFile { disabled };
        if let Ok(json) = serde_json::to_string_pretty(&state) {
            let _ = fs::write(&self.state_path, json);
        }
    }
}

pub fn parse_metadata(file_name: &str, source: &str, enabled: bool) -> UserscriptMeta {
    let mut name = file_name.to_string();
    let mut description = String::new();
    let mut matches = Vec::new();

    for line in source.lines().take(60) {
        let trimmed = line.trim();
        let Some(comment) = trimmed.strip_prefix("//") else {
            continue;
        };
        let comment = comment.trim();
        if let Some(val) = comment.strip_prefix("@name") {
            let val = val.trim();
            if !val.is_empty() {
                name = val.to_string();
            }
        } else if let Some(val) = comment.strip_prefix("@description") {
            description = val.trim().to_string();
        } else if let Some(val) = comment.strip_prefix("@match") {
            let val = val.trim();
            if !val.is_empty() {
                matches.push(val.to_string());
            }
        }
    }

    UserscriptMeta {
        file_name: file_name.to_string(),
        name,
        description,
        matches,
        enabled,
    }
}

pub fn default_scripts_dir() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("scripts");
    }
    PathBuf::from("scripts")
}

fn default_scripts_state_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data)
            .join("Nere")
            .join("userscripts_state.json");
    }
    PathBuf::from("userscripts_state.json")
}

pub fn open_scripts_folder(dir: &Path) {
    let _ = fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(dir).spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_userscript_headers_and_toggles_state() {
        let dir = std::env::temp_dir().join(format!("nere_scripts_test_{}", std::process::id()));
        let state_path = dir.join("state.json");
        let _ = fs::create_dir_all(&dir);

        let script_path = dir.join("dark_helper.js");
        fs::write(
            &script_path,
            "// ==UserScript==\n// @name Example Helper\n// @description Test script\n// @match https://example.com/*\n// ==/UserScript==\nconsole.log('hi');\n",
        )
        .unwrap();

        let mut manager = UserscriptManager::load_from(dir.clone(), state_path.clone());
        let list = manager.list_meta();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "Example Helper");
        assert_eq!(list[0].matches, vec!["https://example.com/*"]);
        assert!(list[0].enabled);

        let combined = manager.build_combined_init_script();
        assert!(combined.contains("https://example.com/*"));
        assert!(combined.contains("console.log('hi');"));

        assert!(manager.set_enabled("dark_helper.js", false));
        assert!(manager.build_combined_init_script().is_empty());

        let reloaded = UserscriptManager::load_from(dir.clone(), state_path.clone());
        assert!(!reloaded.list_meta()[0].enabled);

        let _ = fs::remove_file(&script_path);
        let _ = fs::remove_file(&state_path);
        let _ = fs::remove_dir(&dir);
    }
}
