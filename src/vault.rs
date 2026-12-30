use std::{
    fs,
    path::{Path, PathBuf},
};

use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, OsRng, rand_core::RngCore},
};
use argon2::Argon2;
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use serde::{Deserialize, Serialize};

use crate::history::{extract_domain, unix_now_secs};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PasswordEntry {
    pub id: u64,
    pub site_url: String,
    pub domain: String,
    pub username: String,
    pub password: String,
    pub updated_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultFileEnvelope {
    version: u8,
    kdf: String,
    salt_b64: String,
    nonce_b64: String,
    ciphertext_b64: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultPlaintext {
    next_id: u64,
    entries: Vec<PasswordEntry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct VaultConfig {
    vault_path: String,
}

#[derive(Debug, Serialize)]
pub struct VaultStatusSnapshot {
    pub initialized: bool,
    pub unlocked: bool,
    pub vault_path: String,
    pub entries: Vec<PasswordEntry>,
}

struct UnlockedVault {
    key: [u8; 32],
    salt: [u8; 16],
    next_id: u64,
    entries: Vec<PasswordEntry>,
}

impl Drop for UnlockedVault {
    fn drop(&mut self) {
        self.key.fill(0);
        self.salt.fill(0);
        for entry in &mut self.entries {
            entry.password.clear();
        }
    }
}

pub struct VaultManager {
    config_path: PathBuf,
    vault_path: PathBuf,
    unlocked: Option<UnlockedVault>,
}

impl VaultManager {
    pub fn load_default() -> Self {
        let config_path = default_vault_config_path();
        let vault_path = fs::read_to_string(&config_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<VaultConfig>(&raw).ok())
            .map(|cfg| PathBuf::from(cfg.vault_path))
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(default_vault_file_path);

        Self {
            config_path,
            vault_path,
            unlocked: None,
        }
    }

    #[cfg(test)]
    pub fn new_for_test(config_path: PathBuf, vault_path: PathBuf) -> Self {
        Self {
            config_path,
            vault_path,
            unlocked: None,
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.vault_path.exists()
    }

    pub fn is_unlocked(&self) -> bool {
        self.unlocked.is_some()
    }

    pub fn vault_path_string(&self) -> String {
        self.vault_path.to_string_lossy().to_string()
    }

    pub fn snapshot(&self) -> VaultStatusSnapshot {
        VaultStatusSnapshot {
            initialized: self.is_initialized(),
            unlocked: self.is_unlocked(),
            vault_path: self.vault_path_string(),
            entries: self
                .unlocked
                .as_ref()
                .map(|u| u.entries.clone())
                .unwrap_or_default(),
        }
    }

    pub fn set_vault_path(&mut self, new_path: &str) -> Result<String, String> {
        let trimmed = new_path.trim();
        if trimmed.is_empty() {
            return Err("Vault file path cannot be empty.".to_string());
        }
        let path = PathBuf::from(trimmed);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create directory: {e}"))?;
            }
        }

        self.unlocked = None;
        self.vault_path = path;
        self.save_config()?;
        Ok(self.vault_path_string())
    }

    pub fn create_vault(&mut self, master_password: &str) -> Result<(), String> {
        if master_password.chars().count() < 4 {
            return Err("Master password must be at least 4 characters.".to_string());
        }

        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let key = derive_key(master_password, &salt)?;

        let unlocked = UnlockedVault {
            key,
            salt,
            next_id: 1,
            entries: Vec::new(),
        };

        write_encrypted_vault(&self.vault_path, &unlocked)?;
        self.unlocked = Some(unlocked);
        Ok(())
    }

    pub fn unlock(&mut self, master_password: &str) -> Result<(), String> {
        if !self.vault_path.exists() {
            return Err("Vault file not found. Create a master password first.".to_string());
        }

        let raw = fs::read_to_string(&self.vault_path)
            .map_err(|e| format!("Failed to read vault file: {e}"))?;
        let envelope: VaultFileEnvelope =
            serde_json::from_str(&raw).map_err(|_| "Invalid vault file format.".to_string())?;

        let salt_bytes = B64
            .decode(&envelope.salt_b64)
            .map_err(|_| "Failed to decode vault salt.".to_string())?;
        let salt: [u8; 16] = salt_bytes
            .try_into()
            .map_err(|_| "Invalid vault salt size.".to_string())?;

        let nonce_bytes = B64
            .decode(&envelope.nonce_b64)
            .map_err(|_| "Failed to decode vault nonce.".to_string())?;
        let nonce_arr: [u8; 12] = nonce_bytes
            .try_into()
            .map_err(|_| "Invalid vault nonce size.".to_string())?;

        let ciphertext = B64
            .decode(&envelope.ciphertext_b64)
            .map_err(|_| "Failed to decode encrypted vault data.".to_string())?;

        let key = derive_key(master_password, &salt)?;
        let cipher = Aes256Gcm::new(&key.into());
        let plaintext_bytes = cipher
            .decrypt(Nonce::from_slice(&nonce_arr), ciphertext.as_ref())
            .map_err(|_| "Incorrect master password or corrupted vault file.".to_string())?;

        let plaintext: VaultPlaintext = serde_json::from_slice(&plaintext_bytes)
            .map_err(|_| "Failed to decode vault contents.".to_string())?;

        self.unlocked = Some(UnlockedVault {
            key,
            salt,
            next_id: plaintext.next_id.max(1),
            entries: plaintext.entries,
        });
        Ok(())
    }

    pub fn lock(&mut self) {
        self.unlocked = None;
    }

    pub fn upsert_entry(
        &mut self,
        id: Option<u64>,
        site_url: String,
        username: String,
        password: String,
    ) -> Result<PasswordEntry, String> {
        let unlocked = self
            .unlocked
            .as_mut()
            .ok_or_else(|| "Vault is locked. Unlock it first.".to_string())?;

        let clean_url = normalize_site_url(&site_url);
        let clean_user = username.trim().to_string();
        if clean_url.is_empty() || clean_user.is_empty() || password.is_empty() {
            return Err("Site, username, and password are required.".to_string());
        }

        let domain = extract_domain(&clean_url);
        let now = unix_now_secs();

        let saved_entry = if let Some(edit_id) = id {
            let entry = unlocked
                .entries
                .iter_mut()
                .find(|e| e.id == edit_id)
                .ok_or_else(|| "Entry to edit was not found.".to_string())?;
            entry.site_url = clean_url;
            entry.domain = domain;
            entry.username = clean_user;
            entry.password = password;
            entry.updated_at = now;
            entry.clone()
        } else if let Some(existing) = unlocked.entries.iter_mut().find(|e| {
            strip_www(&e.domain) == strip_www(&domain)
                && e.username.eq_ignore_ascii_case(&clean_user)
        }) {
            existing.site_url = clean_url;
            existing.domain = domain;
            existing.username = clean_user;
            existing.password = password;
            existing.updated_at = now;
            existing.clone()
        } else {
            let entry = PasswordEntry {
                id: unlocked.next_id,
                site_url: clean_url,
                domain,
                username: clean_user,
                password,
                updated_at: now,
            };
            unlocked.next_id += 1;
            unlocked.entries.insert(0, entry.clone());
            entry
        };

        write_encrypted_vault(&self.vault_path, unlocked)?;
        Ok(saved_entry)
    }

    pub fn delete_entry(&mut self, id: u64) -> Result<bool, String> {
        let unlocked = self
            .unlocked
            .as_mut()
            .ok_or_else(|| "Vault is locked. Unlock it first.".to_string())?;

        let before = unlocked.entries.len();
        unlocked.entries.retain(|e| e.id != id);
        let removed = unlocked.entries.len() < before;
        if removed {
            write_encrypted_vault(&self.vault_path, unlocked)?;
        }
        Ok(removed)
    }

    pub fn has_exact_credential(&self, site_url: &str, username: &str, password: &str) -> bool {
        let Some(unlocked) = &self.unlocked else {
            return false;
        };
        let raw_domain = extract_domain(site_url);
        let target_domain = strip_www(&raw_domain);
        let clean_user = username.trim();
        if target_domain.is_empty() || clean_user.is_empty() {
            return false;
        }

        unlocked.entries.iter().any(|entry| {
            strip_www(&entry.domain) == target_domain
                && entry.username.eq_ignore_ascii_case(clean_user)
                && entry.password == password
        })
    }

    pub fn matching_entries_for_url(&self, url: &str) -> Vec<PasswordEntry> {
        let Some(unlocked) = &self.unlocked else {
            return Vec::new();
        };
        let raw_domain = extract_domain(url);
        let target_domain = strip_www(&raw_domain);
        if target_domain.is_empty() {
            return Vec::new();
        }

        unlocked
            .entries
            .iter()
            .filter(|entry| {
                let entry_domain = strip_www(&entry.domain);
                !entry_domain.is_empty()
                    && (entry_domain == target_domain
                        || target_domain.ends_with(&format!(".{entry_domain}"))
                        || entry_domain.ends_with(&format!(".{target_domain}")))
            })
            .cloned()
            .collect()
    }

    fn save_config(&self) -> Result<(), String> {
        if let Some(parent) = self.config_path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = fs::create_dir_all(parent);
            }
        }
        let cfg = VaultConfig {
            vault_path: self.vault_path_string(),
        };
        let json = serde_json::to_string_pretty(&cfg)
            .map_err(|e| format!("Failed to serialize vault config: {e}"))?;
        fs::write(&self.config_path, json)
            .map_err(|e| format!("Failed to save vault config: {e}"))
    }
}

pub fn build_autofill_script(username: &str, password: &str) -> String {
    let user_json = serde_json::to_string(username).unwrap_or_else(|_| "\"\"".to_string());
    let pass_json = serde_json::to_string(password).unwrap_or_else(|_| "\"\"".to_string());

    format!(
        r##"(function () {{
  const username = {user_json};
  const password = {pass_json};

  function setNativeValue(input, value) {{
    if (!input) return;
    const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
    if (setter) {{
      setter.call(input, value);
    }} else {{
      input.value = value;
    }}
    input.dispatchEvent(new Event("input", {{ bubbles: true }}));
    input.dispatchEvent(new Event("change", {{ bubbles: true }}));
  }}

  function isVisible(el) {{
    if (!el) return false;
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0 && getComputedStyle(el).visibility !== "hidden";
  }}

  const passInputs = Array.from(document.querySelectorAll('input[type="password"]')).filter(isVisible);
  const passInput = passInputs[0] || null;

  let userInput = null;
  if (passInput && passInput.form) {{
    const candidates = Array.from(
      passInput.form.querySelectorAll('input[type="email"], input[type="text"], input:not([type])')
    ).filter(isVisible);
    userInput = candidates[0] || null;
  }}

  if (!userInput) {{
    const allInputs = Array.from(
      document.querySelectorAll('input[type="email"], input[name*="user" i], input[name*="login" i], input[name*="email" i], input[autocomplete="username"], input[type="text"]')
    ).filter(isVisible);
    userInput = allInputs[0] || null;
  }}

  if (userInput) setNativeValue(userInput, username);
  if (passInput) setNativeValue(passInput, password);
}})();"##
    )
}

fn derive_key(master_password: &str, salt: &[u8; 16]) -> Result<[u8; 32], String> {
    let mut key = [0u8; 32];
    Argon2::default()
        .hash_password_into(master_password.as_bytes(), salt, &mut key)
        .map_err(|e| format!("Key derivation failed: {e}"))?;
    Ok(key)
}

fn write_encrypted_vault(path: &Path, unlocked: &UnlockedVault) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("Failed to create vault folder: {e}"))?;
        }
    }

    let plaintext = VaultPlaintext {
        next_id: unlocked.next_id,
        entries: unlocked.entries.clone(),
    };
    let plaintext_bytes = serde_json::to_vec(&plaintext)
        .map_err(|e| format!("Failed to serialize vault data: {e}"))?;

    let mut nonce_arr = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_arr);
    let cipher = Aes256Gcm::new(&unlocked.key.into());
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_arr), plaintext_bytes.as_ref())
        .map_err(|_| "Failed to encrypt vault.".to_string())?;

    let envelope = VaultFileEnvelope {
        version: 1,
        kdf: "argon2id".to_string(),
        salt_b64: B64.encode(unlocked.salt),
        nonce_b64: B64.encode(nonce_arr),
        ciphertext_b64: B64.encode(ciphertext),
    };
    let json = serde_json::to_string_pretty(&envelope)
        .map_err(|e| format!("Failed to serialize vault envelope: {e}"))?;
    fs::write(path, json).map_err(|e| format!("Failed to write vault file: {e}"))
}

fn normalize_site_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("https://{trimmed}")
    }
}

fn strip_www(domain: &str) -> &str {
    domain.strip_prefix("www.").unwrap_or(domain)
}

pub fn default_vault_file_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("vault.nere");
    }
    PathBuf::from("vault.nere")
}

fn default_vault_config_path() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("Nere").join("vault_config.json");
    }
    PathBuf::from("vault_config.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_encrypts_unlocks_and_matches_entries() {
        let dir = std::env::temp_dir().join(format!("nere_vault_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let cfg_path = dir.join("vault_config.json");
        let vault_path = dir.join("vault.nere");
        let _ = fs::remove_file(&vault_path);

        let mut vault = VaultManager::new_for_test(cfg_path.clone(), vault_path.clone());
        assert!(!vault.is_initialized());
        assert!(!vault.is_unlocked());

        vault.create_vault("SuperSecret#2026").unwrap();
        assert!(vault.is_initialized());
        assert!(vault.is_unlocked());

        let saved = vault
            .upsert_entry(
                None,
                "github.com/login".to_string(),
                "musab".to_string(),
                "P@ssw0rd!".to_string(),
            )
            .unwrap();
        assert_eq!(saved.domain, "github.com");

        // Lock and verify wrong password fails.
        vault.lock();
        assert!(!vault.is_unlocked());
        assert!(vault.unlock("WrongPassword").is_err());

        // Unlock with right password and verify entry + domain match.
        vault.unlock("SuperSecret#2026").unwrap();
        assert!(vault.is_unlocked());
        let matches = vault.matching_entries_for_url("https://www.github.com/session");
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].username, "musab");
        assert_eq!(matches[0].password, "P@ssw0rd!");

        assert!(vault.has_exact_credential("https://github.com/login", "musab", "P@ssw0rd!"));
        assert!(!vault.has_exact_credential("https://github.com/login", "musab", "OtherPass"));

        assert!(vault.delete_entry(saved.id).unwrap());
        assert!(vault.matching_entries_for_url("https://github.com").is_empty());

        let _ = fs::remove_file(&vault_path);
        let _ = fs::remove_file(&cfg_path);
        let _ = fs::remove_dir(&dir);
    }
}
