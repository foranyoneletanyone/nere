use std::path::Path;

use serde::{Deserialize, Serialize};

pub const NEWTAB_URL: &str = "nere://newtab";
pub const NEWTAB_INTERNAL_URL: &str = "http://nere.localhost/newtab";
pub const SETTINGS_URL: &str = "nere://settings";
pub const SETTINGS_INTERNAL_URL: &str = "http://nere.localhost/settings";
pub const HISTORY_URL: &str = "nere://history";
pub const HISTORY_INTERNAL_URL: &str = "http://nere.localhost/history";
pub const DOWNLOADS_URL: &str = "nere://downloads";
pub const DOWNLOADS_INTERNAL_URL: &str = "http://nere.localhost/downloads";
pub const PASSWORDS_URL: &str = "nere://passwords";
pub const PASSWORDS_INTERNAL_URL: &str = "http://nere.localhost/passwords";
pub const OFFLINE_URL: &str = "nere://offline";
pub const OFFLINE_INTERNAL_URL: &str = "http://nere.localhost/offline";
pub const DEFAULT_HOME_URL: &str = NEWTAB_URL;

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IpcCommand {
    NewTab,
    SwitchTab { id: u64 },
    CloseTab { id: u64 },
    ReorderTab { tab_id: u64, target_index: usize },
    DiscardTab { id: u64 },
    ToggleKeepAwake { id: u64 },
    OpenTabMenu {
        id: u64,
        x: f64,
        #[serde(default)]
        y: Option<f64>,
    },
    CloseTabMenu,
    SetSidebarExpanded { expanded: bool },
    OpenSettings,
    OpenDownloads,
    OpenPasswords,
    AutofillActiveTab,
    Navigate { input: String },
    ConfirmAddressInput { input: String },
    QuerySuggestions { query: String, x: f64, width: f64 },
    MoveSuggestion { delta: i32 },
    PickSuggestion { index: usize },
    CloseSuggestions,
    ConfirmSavePassword,
    DismissSavePassword,
    GoBack,
    GoForward,
    Reload,
    ToggleAdblock,
    SleepInactiveTabs,
    InstallUpdate,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentIpcMessage {
    UpdateUrl { url: String },
    OpenInNewTab { url: String },
    SetFullscreen { enabled: bool },
    Zoom { delta: i32 },
    PromptSavePassword {
        origin: String,
        username: String,
        password: String,
    },
    DeleteHistoryItem { id: i64 },
    ExportHistory { format: String },
    ShowInFolder { path: String },
    ToggleAdblock,
    OpenPasswords,
    SetLanguage { lang: String },
    SetTabLayout { mode: String },
    SetShowTabTitleInWindow { enabled: bool },
    VaultCreate { master_password: String },
    VaultUnlock { master_password: String },
    VaultLock,
    VaultSaveEntry {
        id: Option<u64>,
        site_url: String,
        username: String,
        password: String,
    },
    VaultDeleteEntry { id: u64 },
    VaultSetPath { path: String },
    ToggleUserscript { file_name: String, enabled: bool },
    ReloadUserscripts,
    OpenScriptsDir,
    CheckForUpdates,
    InstallUpdate,
}

#[derive(Debug, Serialize)]
pub struct ToolbarTabState {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub active: bool,
    pub is_discarded: bool,
    pub keep_awake: bool,
    pub is_loading: bool,
}

#[derive(Debug, Serialize)]
pub struct ToolbarState {
    pub tabs: Vec<ToolbarTabState>,
    pub active_url: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub adblock_enabled: bool,
    pub vault_unlocked: bool,
    pub vault_match_count: usize,
    pub active_downloads: usize,
    pub language: String,
    pub tab_layout: String,
    pub update_available_version: Option<String>,
    pub update_in_progress: bool,
}

#[derive(Debug, Serialize)]
pub struct TabContextMenuState {
    pub id: u64,
    pub keep_awake: bool,
    pub is_discarded: bool,
    pub language: String,
}

pub fn parse_ipc_message(raw: &str) -> Result<IpcCommand, serde_json::Error> {
    serde_json::from_str(raw)
}

pub fn parse_content_ipc_message(raw: &str) -> Result<ContentIpcMessage, serde_json::Error> {
    serde_json::from_str(raw)
}

pub fn build_sync_toolbar_script(state: &ToolbarState) -> Result<String, serde_json::Error> {
    let json = escape_js_json(serde_json::to_string(state)?);
    Ok(format!(
        "window.syncToolbarState && window.syncToolbarState({json});"
    ))
}

pub fn build_sync_sidebar_script(state: &ToolbarState) -> Result<String, serde_json::Error> {
    let json = escape_js_json(serde_json::to_string(state)?);
    Ok(format!(
        "window.syncSidebarState && window.syncSidebarState({json});"
    ))
}

pub fn build_sidebar_expanded_script(expanded: bool) -> String {
    format!("window.setSidebarExpandedVisual && window.setSidebarExpandedVisual({expanded});")
}

pub fn build_context_menu_script(state: &TabContextMenuState) -> Result<String, serde_json::Error> {
    let json = escape_js_json(serde_json::to_string(state)?);
    Ok(format!(
        "window.setMenuState && window.setMenuState({json});"
    ))
}

pub fn build_export_feedback_script(path: Option<&str>, error: Option<&str>) -> String {
    let payload = serde_json::json!({
        "path": path,
        "error": error,
    });
    let json = escape_js_json(payload.to_string());
    format!("window.onExportCompleted && window.onExportCompleted({json});")
}

pub fn build_vault_feedback_script(
    message: Option<&str>,
    error: Option<&str>,
    clear_forms: bool,
) -> String {
    let payload = serde_json::json!({
        "message": message,
        "error": error,
        "clear_forms": clear_forms,
    });
    let json = escape_js_json(payload.to_string());
    format!("window.onVaultUpdated && window.onVaultUpdated({json});")
}

pub fn build_settings_feedback_script(message: Option<&str>, error: Option<&str>) -> String {
    let payload = serde_json::json!({
        "message": message,
        "error": error,
    });
    let json = escape_js_json(payload.to_string());
    format!("window.refreshSettingsMeta && window.refreshSettingsMeta({json});")
}

pub fn build_save_password_prompt_script(
    domain: &str,
    username: &str,
    vault_unlocked: bool,
    language: &str,
) -> String {
    let payload = serde_json::json!({
        "domain": domain,
        "username": username,
        "vault_unlocked": vault_unlocked,
        "language": language,
    });
    let json = escape_js_json(payload.to_string());
    format!("window.setSavePrompt && window.setSavePrompt({json});")
}

pub fn build_apply_language_script(language: &str) -> String {
    let json = escape_js_json(serde_json::to_string(language).unwrap_or_else(|_| "\"en\"".to_string()));
    format!("window.applyLanguage && window.applyLanguage({json});")
}

pub fn build_update_state_script(
    snapshot: &crate::updater::UpdateStateSnapshot,
) -> Result<String, serde_json::Error> {
    let json = escape_js_json(serde_json::to_string(snapshot)?);
    Ok(format!(
        "window.onUpdateStateChanged && window.onUpdateStateChanged({json});"
    ))
}

pub fn is_settings_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower == SETTINGS_URL
        || lower == format!("{SETTINGS_URL}/")
        || lower.starts_with("http://nere.localhost/settings")
        || lower.starts_with("https://nere.localhost/settings")
}

pub fn is_history_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower == HISTORY_URL
        || lower == format!("{HISTORY_URL}/")
        || lower.starts_with("http://nere.localhost/history")
        || lower.starts_with("https://nere.localhost/history")
}

pub fn is_downloads_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower == DOWNLOADS_URL
        || lower == format!("{DOWNLOADS_URL}/")
        || lower.starts_with("http://nere.localhost/downloads")
        || lower.starts_with("https://nere.localhost/downloads")
}

pub fn is_passwords_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower == PASSWORDS_URL
        || lower == format!("{PASSWORDS_URL}/")
        || lower.starts_with("http://nere.localhost/passwords")
        || lower.starts_with("https://nere.localhost/passwords")
}

pub fn is_offline_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower == OFFLINE_URL
        || lower.starts_with(&format!("{OFFLINE_URL}?"))
        || lower.starts_with(&format!("{OFFLINE_URL}/"))
        || lower.starts_with("http://nere.localhost/offline")
        || lower.starts_with("https://nere.localhost/offline")
}

pub fn build_offline_internal_url(failed_url: &str) -> String {
    let trimmed = failed_url.trim();
    if trimmed.is_empty() {
        #[cfg(target_os = "windows")]
        {
            return OFFLINE_INTERNAL_URL.to_string();
        }
        #[cfg(not(target_os = "windows"))]
        {
            return OFFLINE_URL.to_string();
        }
    }
    let encoded = percent_encode_query(trimmed);
    #[cfg(target_os = "windows")]
    {
        format!("{OFFLINE_INTERNAL_URL}?url={encoded}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        format!("{OFFLINE_URL}?url={encoded}")
    }
}

pub fn is_newtab_url(url: &str) -> bool {
    if is_settings_url(url)
        || is_history_url(url)
        || is_downloads_url(url)
        || is_passwords_url(url)
        || is_offline_url(url)
    {
        return false;
    }
    let lower = url.trim().to_ascii_lowercase();
    lower == NEWTAB_URL
        || lower == format!("{NEWTAB_URL}/")
        || lower == "http://nere.localhost"
        || lower == "http://nere.localhost/"
        || lower == "https://nere.localhost"
        || lower == "https://nere.localhost/"
        || lower.starts_with("http://nere.localhost/newtab")
        || lower.starts_with("https://nere.localhost/newtab")
}

pub fn is_internal_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    lower.starts_with("nere://")
        || lower.starts_with("http://nere.localhost")
        || lower.starts_with("https://nere.localhost")
        || lower.starts_with("about:")
}

pub fn extract_url_scheme(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let colon_idx = trimmed.find(':')?;
    // Single-letter prefixes like "C:\..." are Windows drive letters, not URI schemes.
    if colon_idx < 2 {
        return None;
    }
    let scheme = &trimmed[..colon_idx];
    let bytes = scheme.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    if !bytes[1..]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return None;
    }
    Some(scheme)
}

pub fn is_standard_browser_scheme(scheme: &str) -> bool {
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "nere" | "file" | "about" | "data" | "blob" | "javascript" | "ws" | "wss"
    )
}

pub fn is_local_or_internal_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || is_internal_url(trimmed) {
        return true;
    }
    let Some(scheme) = extract_url_scheme(trimmed) else {
        return false;
    };
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "nere" | "file" | "about" | "data" | "blob" | "javascript"
    )
}

pub fn is_external_app_protocol(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return false;
    }
    let Some(scheme) = extract_url_scheme(trimmed) else {
        return false;
    };
    let lower_scheme = scheme.to_ascii_lowercase();
    if is_standard_browser_scheme(&lower_scheme) || lower_scheme == "vbscript" {
        return false;
    }

    // Avoid treating "localhost:3000" or "example.com:8080" as an external protocol.
    let authority = extract_authority(trimmed);
    if is_localhost_or_ipv4(authority) || is_probable_domain(authority) {
        return false;
    }

    let after_colon = &trimmed[scheme.len() + 1..];
    !after_colon.is_empty()
}

pub fn normalize_display_url(url: &str) -> String {
    let trimmed = url.trim();
    if is_settings_url(trimmed) {
        SETTINGS_URL.to_string()
    } else if is_history_url(trimmed) {
        HISTORY_URL.to_string()
    } else if is_downloads_url(trimmed) {
        DOWNLOADS_URL.to_string()
    } else if is_passwords_url(trimmed) {
        PASSWORDS_URL.to_string()
    } else if is_offline_url(trimmed) {
        OFFLINE_URL.to_string()
    } else if is_newtab_url(trimmed) {
        NEWTAB_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn resolve_webview_url(url: &str) -> String {
    let trimmed = url.trim();
    if is_settings_url(trimmed) {
        #[cfg(target_os = "windows")]
        {
            SETTINGS_INTERNAL_URL.to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            SETTINGS_URL.to_string()
        }
    } else if is_history_url(trimmed) {
        #[cfg(target_os = "windows")]
        {
            HISTORY_INTERNAL_URL.to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            HISTORY_URL.to_string()
        }
    } else if is_downloads_url(trimmed) {
        #[cfg(target_os = "windows")]
        {
            DOWNLOADS_INTERNAL_URL.to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            DOWNLOADS_URL.to_string()
        }
    } else if is_passwords_url(trimmed) {
        #[cfg(target_os = "windows")]
        {
            PASSWORDS_INTERNAL_URL.to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            PASSWORDS_URL.to_string()
        }
    } else if is_offline_url(trimmed) {
        let query = trimmed
            .split_once('?')
            .map(|(_, q)| format!("?{q}"))
            .unwrap_or_default();
        #[cfg(target_os = "windows")]
        {
            format!("{OFFLINE_INTERNAL_URL}{query}")
        }
        #[cfg(not(target_os = "windows"))]
        {
            format!("{OFFLINE_URL}{query}")
        }
    } else if is_newtab_url(trimmed) {
        #[cfg(target_os = "windows")]
        {
            NEWTAB_INTERNAL_URL.to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            NEWTAB_URL.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

pub fn resolve_navigation_target(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return DEFAULT_HOME_URL.to_string();
    }

    if is_settings_url(trimmed) {
        return SETTINGS_URL.to_string();
    }
    if is_history_url(trimmed) {
        return HISTORY_URL.to_string();
    }
    if is_downloads_url(trimmed) {
        return DOWNLOADS_URL.to_string();
    }
    if is_passwords_url(trimmed) {
        return PASSWORDS_URL.to_string();
    }
    if is_offline_url(trimmed) {
        return OFFLINE_URL.to_string();
    }
    if is_newtab_url(trimmed) {
        return NEWTAB_URL.to_string();
    }

    let unquoted = strip_matching_quotes(trimmed);
    if unquoted.to_ascii_lowercase().starts_with("file://") {
        return normalize_file_url(unquoted);
    }

    if looks_like_local_path(unquoted) || Path::new(unquoted).is_file() {
        return local_path_to_file_url(Path::new(unquoted));
    }

    if has_supported_scheme(unquoted) {
        return unquoted.to_string();
    }

    if is_external_app_protocol(unquoted) {
        return unquoted.to_string();
    }

    if trimmed.chars().any(char::is_whitespace) {
        return build_search_url(trimmed);
    }

    let authority = extract_authority(trimmed);
    if is_localhost_or_ipv4(authority) {
        return format!("http://{trimmed}");
    }

    if is_probable_domain(authority) {
        return format!("https://{trimmed}");
    }

    build_search_url(trimmed)
}

pub fn resolve_cli_arg_to_url(arg: &str) -> Option<String> {
    let trimmed = strip_matching_quotes(arg.trim());
    if trimmed.is_empty() {
        return None;
    }

    if is_internal_url(trimmed) {
        return Some(normalize_display_url(trimmed));
    }

    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("file://") {
        return Some(normalize_file_url(trimmed));
    }
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("about:")
    {
        return Some(trimmed.to_string());
    }

    let path = Path::new(trimmed);
    if path.exists() || looks_like_local_path(trimmed) {
        return Some(local_path_to_file_url(path));
    }

    if trimmed.starts_with('-') {
        return None;
    }

    let authority = extract_authority(trimmed);
    if is_localhost_or_ipv4(authority) {
        return Some(format!("http://{trimmed}"));
    }
    if is_probable_domain(authority) {
        return Some(format!("https://{trimmed}"));
    }

    None
}

pub fn local_path_to_file_url(path: &Path) -> String {
    let resolved = if path.exists() {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    } else {
        path.to_path_buf()
    };

    let raw = resolved.to_string_lossy();
    let normalized = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!("//{}", unc.replace('\\', "/"))
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        stripped.replace('\\', "/")
    } else {
        raw.replace('\\', "/")
    };

    encode_slash_path_to_file_url(&normalized)
}

pub fn normalize_file_url(raw: &str) -> String {
    let trimmed = raw.trim();
    let rest = trimmed
        .get(7..)
        .unwrap_or("")
        .replace('\\', "/");

    if let Some(drive_path) = rest.strip_prefix('/') {
        encode_slash_path_to_file_url(drive_path)
    } else {
        encode_slash_path_to_file_url(&format!("//{rest}"))
    }
}

pub fn percent_decode_path(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn encode_slash_path_to_file_url(slash_path: &str) -> String {
    let (prefix, remainder) = if let Some(unc) = slash_path.strip_prefix("//") {
        ("file://", unc)
    } else if let Some(abs) = slash_path.strip_prefix('/') {
        ("file:///", abs)
    } else {
        ("file:///", slash_path)
    };

    let mut encoded = String::with_capacity(prefix.len() + remainder.len() + 16);
    encoded.push_str(prefix);

    for (idx, segment) in remainder.split('/').enumerate() {
        if idx > 0 {
            encoded.push('/');
        }
        if idx == 0 && is_windows_drive_segment(segment) {
            encoded.push_str(segment);
        } else {
            percent_encode_file_segment(segment, &mut encoded);
        }
    }

    encoded
}

fn percent_encode_file_segment(segment: &str, out: &mut String) {
    let bytes = segment.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%'
            && i + 2 < bytes.len()
            && hex_value(bytes[i + 1]).is_some()
            && hex_value(bytes[i + 2]).is_some()
        {
            out.push('%');
            out.push((bytes[i + 1] as char).to_ascii_uppercase());
            out.push((bytes[i + 2] as char).to_ascii_uppercase());
            i += 3;
            continue;
        }
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'!'
            | b'$'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b'@' => out.push(byte as char),
            _ => {
                out.push('%');
                out.push(hex_digit(byte >> 4));
                out.push(hex_digit(byte & 0x0F));
            }
        }
        i += 1;
    }
}

fn strip_matching_quotes(input: &str) -> &str {
    if input.len() >= 2
        && ((input.starts_with('"') && input.ends_with('"'))
            || (input.starts_with('\'') && input.ends_with('\'')))
    {
        input[1..input.len() - 1].trim()
    } else {
        input
    }
}

fn is_windows_drive_segment(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn looks_like_local_path(input: &str) -> bool {
    let bytes = input.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    if input.starts_with(r"\\") && input.len() > 3 {
        return true;
    }
    false
}

pub fn extract_query_param(query: Option<&str>, key: &str) -> Option<String> {
    let query = query?;
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        if k == key {
            return Some(percent_decode_query(v));
        }
    }
    None
}

pub fn percent_encode_query(input: &str) -> String {
    let mut encoded = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char);
            }
            b' ' => encoded.push('+'),
            _ => {
                encoded.push('%');
                encoded.push(hex_digit(byte >> 4));
                encoded.push(hex_digit(byte & 0x0F));
            }
        }
    }
    encoded
}

fn percent_decode_query(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_value(bytes[i + 1]), hex_value(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn escape_js_json(json: String) -> String {
    json.replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn has_supported_scheme(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("about:")
        || lower.starts_with("file://")
        || lower.starts_with("nere://")
}

fn extract_authority(input: &str) -> &str {
    input
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(input)
}

fn split_host_port(authority: &str) -> Option<(&str, Option<u16>)> {
    if authority.is_empty() {
        return None;
    }

    if let Some((host, port_str)) = authority.rsplit_once(':') {
        let port = port_str.parse::<u16>().ok()?;
        if host.is_empty() {
            return None;
        }
        Some((host, Some(port)))
    } else {
        Some((authority, None))
    }
}

fn is_localhost_or_ipv4(authority: &str) -> bool {
    let Some((host, _)) = split_host_port(authority) else {
        return false;
    };

    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }

    let mut octets = host.split('.');
    let mut count = 0;
    for part in &mut octets {
        if part.is_empty() || part.parse::<u8>().is_err() {
            return false;
        }
        count += 1;
    }

    count == 4
}

fn is_probable_domain(authority: &str) -> bool {
    let Some((host, _)) = split_host_port(authority) else {
        return false;
    };

    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }

    let Some(tld) = labels.last() else {
        return false;
    };
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }

    labels.iter().all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn build_search_url(query: &str) -> String {
    format!(
        "https://www.google.com/search?q={}",
        percent_encode_query(query)
    )
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_ipc_commands() {
        assert_eq!(
            parse_ipc_message(r#"{"type":"open_downloads"}"#).unwrap(),
            IpcCommand::OpenDownloads
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"open_passwords"}"#).unwrap(),
            IpcCommand::OpenPasswords
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"autofill_active_tab"}"#).unwrap(),
            IpcCommand::AutofillActiveTab
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"query_suggestions","query":"rust","x":120.0,"width":360.0}"#)
                .unwrap(),
            IpcCommand::QuerySuggestions {
                query: "rust".to_string(),
                x: 120.0,
                width: 360.0
            }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"pick_suggestion","index":1}"#).unwrap(),
            IpcCommand::PickSuggestion { index: 1 }
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"vault_lock"}"#).unwrap(),
            ContentIpcMessage::VaultLock
        );
        assert_eq!(
            parse_content_ipc_message(
                r#"{"type":"toggle_userscript","file_name":"a.js","enabled":false}"#
            )
            .unwrap(),
            ContentIpcMessage::ToggleUserscript {
                file_name: "a.js".to_string(),
                enabled: false
            }
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"zoom","delta":1}"#).unwrap(),
            ContentIpcMessage::Zoom { delta: 1 }
        );
        assert_eq!(
            parse_content_ipc_message(
                r#"{"type":"prompt_save_password","origin":"https://github.com","username":"musab","password":"secret"}"#
            )
            .unwrap(),
            ContentIpcMessage::PromptSavePassword {
                origin: "https://github.com".to_string(),
                username: "musab".to_string(),
                password: "secret".to_string(),
            }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"confirm_save_password"}"#).unwrap(),
            IpcCommand::ConfirmSavePassword
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"dismiss_save_password"}"#).unwrap(),
            IpcCommand::DismissSavePassword
        );
        assert_eq!(
            parse_content_ipc_message(
                r#"{"type":"open_in_new_tab","url":"https://rust-lang.org"}"#
            )
            .unwrap(),
            ContentIpcMessage::OpenInNewTab {
                url: "https://rust-lang.org".to_string()
            }
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"toggle_adblock"}"#).unwrap(),
            ContentIpcMessage::ToggleAdblock
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"open_passwords"}"#).unwrap(),
            ContentIpcMessage::OpenPasswords
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"set_fullscreen","enabled":true}"#).unwrap(),
            ContentIpcMessage::SetFullscreen { enabled: true }
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"set_language","lang":"tr"}"#).unwrap(),
            ContentIpcMessage::SetLanguage {
                lang: "tr".to_string()
            }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"reorder_tab","tab_id":4,"target_index":1}"#).unwrap(),
            IpcCommand::ReorderTab {
                tab_id: 4,
                target_index: 1
            }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"set_sidebar_expanded","expanded":true}"#).unwrap(),
            IpcCommand::SetSidebarExpanded { expanded: true }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"open_tab_menu","id":7,"x":120.0,"y":64.0}"#).unwrap(),
            IpcCommand::OpenTabMenu {
                id: 7,
                x: 120.0,
                y: Some(64.0)
            }
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"set_tab_layout","mode":"vertical"}"#).unwrap(),
            ContentIpcMessage::SetTabLayout {
                mode: "vertical".to_string()
            }
        );
        assert_eq!(
            parse_content_ipc_message(
                r#"{"type":"set_show_tab_title_in_window","enabled":true}"#
            )
            .unwrap(),
            ContentIpcMessage::SetShowTabTitleInWindow { enabled: true }
        );
        assert_eq!(
            parse_ipc_message(r#"{"type":"install_update"}"#).unwrap(),
            IpcCommand::InstallUpdate
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"check_for_updates"}"#).unwrap(),
            ContentIpcMessage::CheckForUpdates
        );
        assert_eq!(
            parse_content_ipc_message(r#"{"type":"install_update"}"#).unwrap(),
            ContentIpcMessage::InstallUpdate
        );
    }

    #[test]
    fn resolves_urls_internal_pages_and_google_searches() {
        assert_eq!(
            resolve_navigation_target("rust wry tarayıcı"),
            "https://www.google.com/search?q=rust+wry+taray%C4%B1c%C4%B1"
        );
        assert_eq!(resolve_navigation_target("nere://passwords"), PASSWORDS_URL);
        assert_eq!(normalize_display_url(PASSWORDS_INTERNAL_URL), PASSWORDS_URL);
        assert_eq!(normalize_display_url(DOWNLOADS_INTERNAL_URL), DOWNLOADS_URL);
        assert_eq!(normalize_display_url(HISTORY_INTERNAL_URL), HISTORY_URL);
        assert_eq!(normalize_display_url(SETTINGS_INTERNAL_URL), SETTINGS_URL);
        assert_eq!(normalize_display_url(NEWTAB_INTERNAL_URL), NEWTAB_URL);
        assert_eq!(normalize_display_url(OFFLINE_INTERNAL_URL), OFFLINE_URL);
        assert_eq!(resolve_navigation_target("nere://offline"), OFFLINE_URL);
    }

    #[test]
    fn converts_local_pdf_paths_and_cli_args_to_percent_encoded_file_urls() {
        assert_eq!(
            resolve_navigation_target(r"C:\Users\musab\Belgeler\Örnek Rapor 2026.pdf"),
            "file:///C:/Users/musab/Belgeler/%C3%96rnek%20Rapor%202026.pdf"
        );
        assert_eq!(
            resolve_navigation_target(r#""D:\Docs\my file #1.pdf""#),
            "file:///D:/Docs/my%20file%20%231.pdf"
        );
        assert_eq!(
            resolve_navigation_target("file:///C:/Users/musab/My Doc.pdf"),
            "file:///C:/Users/musab/My%20Doc.pdf"
        );
        assert_eq!(
            resolve_cli_arg_to_url(r"C:\Users\musab\kitapçık.pdf"),
            Some("file:///C:/Users/musab/kitap%C3%A7%C4%B1k.pdf".to_string())
        );
        assert_eq!(
            resolve_cli_arg_to_url("https://example.com/test.pdf"),
            Some("https://example.com/test.pdf".to_string())
        );
        assert_eq!(resolve_cli_arg_to_url("--unknown-flag"), None);
        assert_eq!(
            percent_decode_path("kitap%C3%A7%C4%B1k%201.pdf"),
            "kitapçık 1.pdf"
        );
    }

    #[test]
    fn classifies_external_app_protocols_and_local_schemes_safely() {
        for uri in [
            "zoommtg://zoom.us/join?confno=123456&pwd=abc",
            "zoomus://zoom.us/start",
            "mailto:hello@example.com?subject=Test",
            "tel:+905551112233",
            "discord://discord.com/channels/1/2",
            "spotify:track:4cOdK2wGLETKBW3PvgPWqT",
            "steam://rungameid/730",
            "tg://resolve?domain=nere",
            "whatsapp://send?phone=905551112233",
            "vscode://file/C:/Users/musab/project",
            "msteams:/l/meetup-join/19%3ameeting",
        ] {
            assert!(is_external_app_protocol(uri), "expected external: {uri}");
            assert_eq!(resolve_navigation_target(uri), uri);
        }

        for non_external in [
            "https://example.com",
            "http://localhost:3000",
            "localhost:3000",
            "example.com:8080/path",
            "nere://settings",
            "file:///C:/Users/musab/doc.pdf",
            r"C:\Users\musab\doc.pdf",
            "about:blank",
            "data:text/html,<h1>Hi</h1>",
            "blob:https://example.com/1234",
            "javascript:void(0)",
            "vbscript:msgbox(1)",
            "zoommtg://bad\nnewline",
        ] {
            assert!(
                !is_external_app_protocol(non_external),
                "expected NOT external: {non_external}"
            );
        }

        assert!(is_local_or_internal_url("nere://newtab"));
        assert!(is_local_or_internal_url("file:///C:/test.pdf"));
        assert!(is_local_or_internal_url("about:blank"));
        assert!(is_local_or_internal_url("data:text/plain,abc"));
        assert!(!is_local_or_internal_url("https://example.com"));
    }
}
