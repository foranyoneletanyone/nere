use std::{
    fs::{self, File},
    io::{self, Read},
    path::PathBuf,
    time::Duration,
};

use serde::Serialize;

use crate::i18n::Language;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const GITHUB_REPO: &str = "foranyoneletanyone/nere";
const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/foranyoneletanyone/nere/releases/latest";
const USER_AGENT: &str = concat!("Nere-Browser/", env!("CARGO_PKG_VERSION"));
const EXPECTED_ASSET_NAME: &str = "nere.exe";

const CHECK_CONNECT_TIMEOUT_MS: u64 = 2500;
const CHECK_READ_TIMEOUT_MS: u64 = 3000;
const CHECK_TOTAL_TIMEOUT_MS: u64 = 4000;

const DOWNLOAD_CONNECT_TIMEOUT_MS: u64 = 5000;
const DOWNLOAD_READ_TIMEOUT_MS: u64 = 30_000;
const DOWNLOAD_TOTAL_TIMEOUT_MS: u64 = 180_000;
const MIN_VALID_EXE_BYTES: u64 = 65_536;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: String,
    pub tag_name: String,
    pub download_url: String,
    pub release_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading { version: String },
    Error { message: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStateSnapshot {
    pub current_version: String,
    pub state: String,
    pub available_version: Option<String>,
    pub download_url: Option<String>,
    pub release_url: Option<String>,
    pub error: Option<String>,
}

pub struct UpdateManager {
    status: UpdateStatus,
    available: Option<UpdateInfo>,
}

impl UpdateManager {
    pub fn new() -> Self {
        Self {
            status: UpdateStatus::Idle,
            available: None,
        }
    }

    pub fn is_busy(&self) -> bool {
        matches!(
            self.status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        )
    }

    pub fn available_update(&self) -> Option<UpdateInfo> {
        self.available.clone()
    }

    pub fn is_downloading(&self) -> bool {
        matches!(self.status, UpdateStatus::Downloading { .. })
    }

    pub fn set_checking(&mut self) {
        self.status = UpdateStatus::Checking;
    }

    pub fn set_available(&mut self, info: UpdateInfo) {
        self.available = Some(info.clone());
        self.status = UpdateStatus::Available(info);
    }

    pub fn set_up_to_date(&mut self) {
        self.available = None;
        self.status = UpdateStatus::UpToDate;
    }

    pub fn set_downloading(&mut self, version: String) {
        self.status = UpdateStatus::Downloading { version };
    }

    pub fn set_error(&mut self, message: String) {
        self.status = UpdateStatus::Error { message };
    }

    pub fn snapshot(&self) -> UpdateStateSnapshot {
        let current_version = format!("v{CURRENT_VERSION}");
        match &self.status {
            UpdateStatus::Idle => UpdateStateSnapshot {
                current_version,
                state: "idle".to_string(),
                available_version: self.available.as_ref().map(|i| i.tag_name.clone()),
                download_url: self.available.as_ref().map(|i| i.download_url.clone()),
                release_url: self.available.as_ref().map(|i| i.release_url.clone()),
                error: None,
            },
            UpdateStatus::Checking => UpdateStateSnapshot {
                current_version,
                state: "checking".to_string(),
                available_version: self.available.as_ref().map(|i| i.tag_name.clone()),
                download_url: self.available.as_ref().map(|i| i.download_url.clone()),
                release_url: self.available.as_ref().map(|i| i.release_url.clone()),
                error: None,
            },
            UpdateStatus::UpToDate => UpdateStateSnapshot {
                current_version,
                state: "up_to_date".to_string(),
                available_version: None,
                download_url: None,
                release_url: None,
                error: None,
            },
            UpdateStatus::Available(info) => UpdateStateSnapshot {
                current_version,
                state: "available".to_string(),
                available_version: Some(info.tag_name.clone()),
                download_url: Some(info.download_url.clone()),
                release_url: Some(info.release_url.clone()),
                error: None,
            },
            UpdateStatus::Downloading { version } => UpdateStateSnapshot {
                current_version,
                state: "downloading".to_string(),
                available_version: Some(version.clone()),
                download_url: self.available.as_ref().map(|i| i.download_url.clone()),
                release_url: self.available.as_ref().map(|i| i.release_url.clone()),
                error: None,
            },
            UpdateStatus::Error { message } => UpdateStateSnapshot {
                current_version,
                state: "error".to_string(),
                available_version: self.available.as_ref().map(|i| i.tag_name.clone()),
                download_url: self.available.as_ref().map(|i| i.download_url.clone()),
                release_url: self.available.as_ref().map(|i| i.release_url.clone()),
                error: Some(message.clone()),
            },
        }
    }
}

pub fn check_latest_release(
    current_version: &str,
    lang: Language,
) -> Result<Option<UpdateInfo>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(CHECK_CONNECT_TIMEOUT_MS))
        .timeout_read(Duration::from_millis(CHECK_READ_TIMEOUT_MS))
        .timeout_write(Duration::from_millis(CHECK_READ_TIMEOUT_MS))
        .timeout(Duration::from_millis(CHECK_TOTAL_TIMEOUT_MS))
        .build();

    let response = match agent
        .get(LATEST_RELEASE_API_URL)
        .set("User-Agent", USER_AGENT)
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => resp,
        Err(ureq::Error::Status(404, _)) => return Ok(None),
        Err(ureq::Error::Status(code, _)) => {
            return Err(match lang {
                Language::En => format!("Update check failed (HTTP {code})."),
                Language::Tr => format!("Güncelleme kontrolü başarısız (HTTP {code})."),
            });
        }
        Err(ureq::Error::Transport(_)) => {
            return Err(match lang {
                Language::En => "Could not reach GitHub Releases.".to_string(),
                Language::Tr => "GitHub Releases sunucusuna ulaşılamadı.".to_string(),
            });
        }
    };

    let body = response.into_string().map_err(|_| match lang {
        Language::En => "Failed to read update response.".to_string(),
        Language::Tr => "Güncelleme yanıtı okunamadı.".to_string(),
    })?;

    Ok(parse_latest_release_json(&body, current_version))
}

pub fn download_and_replace_executable(
    download_url: &str,
    lang: Language,
) -> Result<PathBuf, String> {
    let trimmed = download_url.trim();
    if !trimmed.to_ascii_lowercase().starts_with("https://") {
        return Err(match lang {
            Language::En => "Invalid update download URL.".to_string(),
            Language::Tr => "Geçersiz güncelleme indirme bağlantısı.".to_string(),
        });
    }

    let current_exe = std::env::current_exe().map_err(|e| match lang {
        Language::En => format!("Could not locate current executable: {e}"),
        Language::Tr => format!("Mevcut uygulama yolu alınamadı: {e}"),
    })?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(DOWNLOAD_CONNECT_TIMEOUT_MS))
        .timeout_read(Duration::from_millis(DOWNLOAD_READ_TIMEOUT_MS))
        .timeout_write(Duration::from_millis(DOWNLOAD_READ_TIMEOUT_MS))
        .timeout(Duration::from_millis(DOWNLOAD_TOTAL_TIMEOUT_MS))
        .build();

    let response = agent
        .get(trimmed)
        .set("User-Agent", USER_AGENT)
        .call()
        .map_err(|_| match lang {
            Language::En => "Failed to download update package.".to_string(),
            Language::Tr => "Güncelleme paketi indirilemedi.".to_string(),
        })?;

    let temp_path = std::env::temp_dir().join(format!(
        "nere_update_{}_{}.exe",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ));

    let write_res = (|| -> io::Result<u64> {
        let mut reader = response.into_reader();
        let mut file = File::create(&temp_path)?;
        io::copy(&mut reader, &mut file)
    })();

    let written_bytes = match write_res {
        Ok(bytes) => bytes,
        Err(e) => {
            let _ = fs::remove_file(&temp_path);
            return Err(match lang {
                Language::En => format!("Failed to save update file: {e}"),
                Language::Tr => format!("Güncelleme dosyası kaydedilemedi: {e}"),
            });
        }
    };

    if written_bytes < MIN_VALID_EXE_BYTES || !has_pe_mz_header(&temp_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(match lang {
            Language::En => "Downloaded update file is invalid or incomplete.".to_string(),
            Language::Tr => "İndirilen güncelleme dosyası geçersiz veya eksik.".to_string(),
        });
    }

    if let Err(e) = self_replace::self_replace(&temp_path) {
        let _ = fs::remove_file(&temp_path);
        return Err(match lang {
            Language::En => format!("Failed to apply update: {e}"),
            Language::Tr => format!("Güncelleme uygulanamadı: {e}"),
        });
    }

    let _ = fs::remove_file(&temp_path);
    Ok(current_exe)
}

fn has_pe_mz_header(path: &PathBuf) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic).is_ok() && magic == *b"MZ"
}

pub fn parse_latest_release_json(raw: &str, current_version: &str) -> Option<UpdateInfo> {
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    if value.get("draft").and_then(|v| v.as_bool()).unwrap_or(false)
        || value
            .get("prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return None;
    }

    let tag_name = value.get("tag_name")?.as_str()?.trim();
    if tag_name.is_empty() || !is_newer_version(current_version, tag_name) {
        return None;
    }

    let assets = value.get("assets")?.as_array()?;
    let download_url = assets.iter().find_map(|asset| {
        let name = asset.get("name")?.as_str()?.trim();
        if !name.eq_ignore_ascii_case(EXPECTED_ASSET_NAME) {
            return None;
        }
        let url = asset.get("browser_download_url")?.as_str()?.trim();
        if url.to_ascii_lowercase().starts_with("https://") {
            Some(url.to_string())
        } else {
            None
        }
    })?;

    let release_url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| s.to_ascii_lowercase().starts_with("https://"))
        .unwrap_or_else(|| format!("https://github.com/{GITHUB_REPO}/releases"));

    let clean_version = tag_name
        .trim_start_matches(['v', 'V'])
        .to_string();

    Some(UpdateInfo {
        version: clean_version,
        tag_name: tag_name.to_string(),
        download_url,
        release_url,
    })
}

pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Some(cur) = parse_semver_triplet(current) else {
        return false;
    };
    let Some(cand) = parse_semver_triplet(candidate) else {
        return false;
    };
    cand > cur
}

pub fn parse_semver_triplet(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_correctly() {
        assert_eq!(parse_semver_triplet("v0.1.0"), Some((0, 1, 0)));
        assert_eq!(parse_semver_triplet("1.2.3-beta.1"), Some((1, 2, 3)));
        assert_eq!(parse_semver_triplet("2.4"), Some((2, 4, 0)));
        assert_eq!(parse_semver_triplet("not-a-version"), None);

        assert!(is_newer_version("0.1.0", "v0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.9.9", "v1.0.0"));
        assert!(!is_newer_version("0.1.0", "v0.1.0"));
        assert!(!is_newer_version("0.1.2", "v0.1.1"));
    }

    #[test]
    fn parses_github_release_json_and_extracts_nere_exe_asset() {
        let payload = r#"{
            "tag_name": "v0.1.1",
            "draft": false,
            "prerelease": false,
            "html_url": "https://github.com/foranyoneletanyone/nere/releases/tag/v0.1.1",
            "assets": [
                {
                    "name": "checksums.txt",
                    "browser_download_url": "https://github.com/foranyoneletanyone/nere/releases/download/v0.1.1/checksums.txt"
                },
                {
                    "name": "nere.exe",
                    "browser_download_url": "https://github.com/foranyoneletanyone/nere/releases/download/v0.1.1/nere.exe"
                }
            ]
        }"#;

        let info = parse_latest_release_json(payload, "0.1.0").unwrap();
        assert_eq!(info.tag_name, "v0.1.1");
        assert_eq!(info.version, "0.1.1");
        assert_eq!(
            info.download_url,
            "https://github.com/foranyoneletanyone/nere/releases/download/v0.1.1/nere.exe"
        );

        // Same version -> no update.
        assert!(parse_latest_release_json(payload, "0.1.1").is_none());

        // Missing nere.exe asset -> no update.
        let no_exe = r#"{"tag_name":"v0.2.0","draft":false,"prerelease":false,"assets":[{"name":"notes.txt","browser_download_url":"https://example.com/notes.txt"}]}"#;
        assert!(parse_latest_release_json(no_exe, "0.1.0").is_none());

        // Draft release -> ignored.
        let draft = r#"{"tag_name":"v0.2.0","draft":true,"prerelease":false,"assets":[{"name":"nere.exe","browser_download_url":"https://example.com/nere.exe"}]}"#;
        assert!(parse_latest_release_json(draft, "0.1.0").is_none());
    }
}
