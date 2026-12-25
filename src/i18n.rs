use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    En,
    Tr,
}

impl Language {
    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "tr" | "tr-tr" | "turkish" | "türkçe" => Self::Tr,
            _ => Self::En,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Tr => "tr",
        }
    }

    pub fn new_tab_title(self) -> &'static str {
        match self {
            Self::En => "New Tab",
            Self::Tr => "Yeni Sekme",
        }
    }

    pub fn settings_title(self) -> &'static str {
        match self {
            Self::En => "Settings",
            Self::Tr => "Ayarlar",
        }
    }

    pub fn history_title(self) -> &'static str {
        match self {
            Self::En => "History",
            Self::Tr => "Geçmiş",
        }
    }

    pub fn downloads_title(self) -> &'static str {
        match self {
            Self::En => "Downloads",
            Self::Tr => "İndirilenler",
        }
    }

    pub fn passwords_title(self) -> &'static str {
        match self {
            Self::En => "Password Vault",
            Self::Tr => "Şifre Kasası",
        }
    }

    pub fn offline_title(self) -> &'static str {
        match self {
            Self::En => "Offline",
            Self::Tr => "Çevrimdışı",
        }
    }

    pub fn search_google_sublabel(self) -> &'static str {
        match self {
            Self::En => "Search on Google",
            Self::Tr => "Google'da ara",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PreferencesFile {
    language: Language,
}

pub struct LanguageManager {
    path: PathBuf,
    current: Language,
}

impl LanguageManager {
    pub fn load_default() -> Self {
        Self::load_from(default_preferences_path())
    }

    pub fn load_from(path: PathBuf) -> Self {
        let current = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PreferencesFile>(&raw).ok())
            .map(|p| p.language)
            .unwrap_or_default();

        Self { path, current }
    }

    pub fn current(&self) -> Language {
        self.current
    }

    pub fn set_language(&mut self, lang: Language) -> bool {
        let changed = self.current != lang;
        self.current = lang;
        self.save();
        changed
    }

    fn save(&self) {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let prefs = PreferencesFile {
            language: self.current,
        };
        if let Ok(json) = serde_json::to_string_pretty(&prefs) {
            let _ = fs::write(&self.path, json);
        }
    }
}

pub fn default_preferences_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("preferences.json");
    }

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(parent) = exe_path.parent() {
            return parent.join("preferences.json");
        }
    }

    Path::new("preferences.json").to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_english_and_persists_language_choice() {
        let path = std::env::temp_dir().join(format!(
            "nere_lang_prefs_test_{}.json",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);

        let mut mgr = LanguageManager::load_from(path.clone());
        assert_eq!(mgr.current(), Language::En);
        assert_eq!(mgr.current().new_tab_title(), "New Tab");
        assert_eq!(mgr.current().settings_title(), "Settings");

        assert!(mgr.set_language(Language::Tr));
        assert_eq!(mgr.current(), Language::Tr);
        assert_eq!(mgr.current().new_tab_title(), "Yeni Sekme");

        let reloaded = LanguageManager::load_from(path.clone());
        assert_eq!(reloaded.current(), Language::Tr);
        let _ = fs::remove_file(&path);
    }
}
