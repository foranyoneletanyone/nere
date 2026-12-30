use std::{
    borrow::Cow,
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tao::{event_loop::EventLoopProxy, window::Window};
#[cfg(target_os = "windows")]
use webview2_com::{
    ContainsFullScreenElementChangedEventHandler, NavigationCompletedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_ERROR_STATUS, COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET,
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE, COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT,
        ICoreWebView2Environment,
    },
    take_pwstr,
};
#[cfg(target_os = "windows")]
use windows_core::{BOOL, PWSTR};
#[cfg(target_os = "windows")]
use wry::{Theme, WebViewBuilderExtWindows};
use wry::{NewWindowResponse, PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, http};

use crate::{
    AppEvent,
    adblock::AdBlocker,
    attach_shortcut_handler,
    downloads::{DownloadStatus, DownloadStore, default_downloads_dir, resolve_download_path},
    history::HistoryStore,
    i18n::{Language, LanguageManager, TabLayout},
    ipc::{
        ContentIpcMessage, DEFAULT_HOME_URL, DOWNLOADS_URL, HISTORY_URL, PASSWORDS_URL,
        SETTINGS_URL, TabContextMenuState, ToolbarState, ToolbarTabState,
        build_apply_language_script, build_export_feedback_script, build_offline_internal_url,
        build_settings_feedback_script, build_update_state_script, build_vault_feedback_script,
        extract_query_param, is_downloads_url, is_external_app_protocol, is_history_url,
        is_internal_url, is_local_or_internal_url, is_newtab_url, is_offline_url,
        is_passwords_url, is_settings_url, normalize_display_url, parse_content_ipc_message,
        percent_decode_path, resolve_webview_url,
    },
    session::{SavedTab, SessionData},
    suggestions::collect_suggestions,
    updater::UpdateManager,
    userscripts::UserscriptManager,
    vault::{VaultManager, build_autofill_script},
    weather::{DEFAULT_WEATHER_CITY, WeatherService, fetch_weather_shared},
};

pub const TAB_DISCARD_TIMEOUT_SECS: u64 = 60;
const OFFLINE_VERIFY_ATTEMPTS: usize = 5;
const OFFLINE_VERIFY_INTERVAL_MS: u64 = 500;
const OFFLINE_VERIFY_MIN_WINDOW_MS: u64 = 2000;
const OFFLINE_CONNECT_TIMEOUT_MS: u64 = 450;
const AUTO_RETRY_COOLDOWN_SECS: u64 = 10;
const ZOOM_MIN: f64 = 0.5;
const ZOOM_MAX: f64 = 3.0;
const ZOOM_STEP: f64 = 0.1;
const CONTENT_BG_COLOR: (u8, u8, u8, u8) = (15, 15, 18, 255);
const NEWTAB_HTML: &str = include_str!("../assets/newtab.html");
const SETTINGS_HTML: &str = include_str!("../assets/settings.html");
const HISTORY_HTML: &str = include_str!("../assets/history.html");
const DOWNLOADS_HTML: &str = include_str!("../assets/downloads.html");
const PASSWORDS_HTML: &str = include_str!("../assets/passwords.html");
const OFFLINE_HTML: &str = include_str!("../assets/offline.html");

const SPA_URL_SYNC_SCRIPT: &str = r##"(function () {
  if (window.self !== window.top) return;
  if (window.__nereSpaSyncInstalled) return;
  window.__nereSpaSyncInstalled = true;

  let lastReported = location.href;

  function notifyUrl() {
    const href = location.href;
    if (!href || href === lastReported) return;
    lastReported = href;
    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(JSON.stringify({ type: "update_url", url: href }));
    }
  }

  const origPushState = history.pushState;
  history.pushState = function () {
    const result = origPushState.apply(this, arguments);
    notifyUrl();
    return result;
  };

  const origReplaceState = history.replaceState;
  history.replaceState = function () {
    const result = origReplaceState.apply(this, arguments);
    notifyUrl();
    return result;
  };

  window.addEventListener("popstate", notifyUrl);
  window.addEventListener("hashchange", notifyUrl);
  window.addEventListener("yt-navigate-finish", notifyUrl);
  window.addEventListener("yt-page-data-updated", notifyUrl);
})();"##;

const ZOOM_AND_PASSWORD_CAPTURE_SCRIPT: &str = r##"(function () {
  if (!window.__nereFullscreenSyncInstalled) {
    window.__nereFullscreenSyncInstalled = true;
    const reportFullscreen = function () {
      const enabled = Boolean(document.fullscreenElement || document.webkitFullscreenElement);
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(JSON.stringify({ type: "set_fullscreen", enabled: enabled }));
      }
    };
    document.addEventListener("fullscreenchange", reportFullscreen);
    document.addEventListener("webkitfullscreenchange", reportFullscreen);
  }

  if (!window.__nereWheelZoomInstalled) {
    window.__nereWheelZoomInstalled = true;
    window.addEventListener(
      "wheel",
      function (event) {
        if (!event.ctrlKey) return;
        event.preventDefault();
        const delta = event.deltaY < 0 ? 1 : -1;
        if (window.ipc && typeof window.ipc.postMessage === "function") {
          window.ipc.postMessage(JSON.stringify({ type: "zoom", delta: delta }));
        }
      },
      { passive: false, capture: true }
    );
  }

  if (!window.__nereLinkNewTabInstalled) {
    window.__nereLinkNewTabInstalled = true;

    function findHttpAnchor(target) {
      if (!target || typeof target.closest !== "function") return null;
      const anchor = target.closest("a[href]");
      if (!anchor || !anchor.href) return null;
      const href = anchor.href;
      if (href.startsWith("http://") || href.startsWith("https://")) {
        return href;
      }
      return null;
    }

    document.addEventListener(
      "mousedown",
      function (event) {
        if (event.button === 1 && findHttpAnchor(event.target)) {
          event.preventDefault();
        }
      },
      true
    );

    document.addEventListener(
      "click",
      function (event) {
        if (!event.ctrlKey || event.button !== 0) return;
        const href = findHttpAnchor(event.target);
        if (!href) return;
        event.preventDefault();
        event.stopPropagation();
        if (window.ipc && typeof window.ipc.postMessage === "function") {
          window.ipc.postMessage(JSON.stringify({ type: "open_in_new_tab", url: href }));
        }
      },
      true
    );

    document.addEventListener(
      "auxclick",
      function (event) {
        if (event.button !== 1) return;
        const href = findHttpAnchor(event.target);
        if (!href) return;
        event.preventDefault();
        event.stopPropagation();
        if (window.ipc && typeof window.ipc.postMessage === "function") {
          window.ipc.postMessage(JSON.stringify({ type: "open_in_new_tab", url: href }));
        }
      },
      true
    );
  }

  if (window.__nerePassCaptureInstalled) return;
  window.__nerePassCaptureInstalled = true;
  if (location.hostname === "nere.localhost" || location.protocol === "nere:") return;

  let lastSentKey = "";

  function findUsernameInput(scope, passInput) {
    const root = scope && scope.querySelectorAll ? scope : document;
    const selectors = [
      'input[autocomplete="username"]',
      'input[type="email"]',
      'input[name*="user" i]',
      'input[name*="email" i]',
      'input[name*="login" i]',
      'input[id*="user" i]',
      'input[id*="email" i]',
      'input[id*="login" i]',
      'input[type="text"]',
      'input:not([type])'
    ];
    for (const sel of selectors) {
      const candidates = Array.from(root.querySelectorAll(sel));
      for (const input of candidates) {
        if (input === passInput) continue;
        if (input.type === "password" || input.type === "hidden" || input.type === "checkbox" || input.type === "radio") {
          continue;
        }
        const val = (input.value || "").trim();
        if (val.length > 0) return val;
      }
    }
    return "";
  }

  function tryCapture(scope) {
    const root = scope && scope.querySelectorAll ? scope : document;
    const passInputs = Array.from(root.querySelectorAll('input[type="password"]'));
    const filledPass = passInputs.find((el) => el && typeof el.value === "string" && el.value.length > 0);
    if (!filledPass) return;

    const password = filledPass.value;
    let username = findUsernameInput(filledPass.form || root, filledPass);
    if (!username && root !== document) {
      username = findUsernameInput(document, filledPass);
    }
    if (!username || !password) return;

    const origin = location.origin;
    if (!origin || (!origin.startsWith("http://") && !origin.startsWith("https://"))) return;

    const key = origin + "\0" + username + "\0" + password;
    if (key === lastSentKey) return;
    lastSentKey = key;

    if (window.ipc && typeof window.ipc.postMessage === "function") {
      window.ipc.postMessage(
        JSON.stringify({
          type: "prompt_save_password",
          origin: origin,
          username: username,
          password: password
        })
      );
    }
  }

  document.addEventListener(
    "submit",
    function (event) {
      tryCapture(event.target);
    },
    true
  );

  document.addEventListener(
    "click",
    function (event) {
      const target = event.target && event.target.closest
        ? event.target.closest('button, input[type="submit"], [role="button"]')
        : null;
      if (!target) return;
      tryCapture(target.closest("form") || document);
    },
    true
  );

  document.addEventListener(
    "keydown",
    function (event) {
      if (event.key !== "Enter") return;
      const el = event.target;
      if (el && el.tagName === "INPUT" && el.type === "password") {
        tryCapture(el.closest("form") || document);
      }
    },
    true
  );
})();"##;

pub struct Tab {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub webview: Option<WebView>,
    pub last_active: Instant,
    pub is_discarded: bool,
    pub keep_awake: bool,
    pub is_loading: bool,
    pub zoom_level: f64,
    pub retry_url: Option<String>,
    pub last_attempted_url: Option<String>,
    pub offline_check_seq: u64,
    pub last_auto_retry: Option<(String, Instant)>,
}

pub struct TabManager {
    tabs: Vec<Tab>,
    active_tab_id: Option<u64>,
    next_tab_id: u64,
    adblocker: Arc<AdBlocker>,
    history: Arc<Mutex<HistoryStore>>,
    downloads: Arc<Mutex<DownloadStore>>,
    vault: Arc<Mutex<VaultManager>>,
    userscripts: Arc<Mutex<UserscriptManager>>,
    weather: Arc<Mutex<WeatherService>>,
    language: Arc<Mutex<LanguageManager>>,
    updater: Arc<Mutex<UpdateManager>>,
    web_context: WebContext,
    #[cfg(target_os = "windows")]
    shared_env: Option<ICoreWebView2Environment>,
}

impl TabManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        adblocker: Arc<AdBlocker>,
        history: Arc<Mutex<HistoryStore>>,
        downloads: Arc<Mutex<DownloadStore>>,
        vault: Arc<Mutex<VaultManager>>,
        userscripts: Arc<Mutex<UserscriptManager>>,
        weather: Arc<Mutex<WeatherService>>,
        language: Arc<Mutex<LanguageManager>>,
        updater: Arc<Mutex<UpdateManager>>,
        web_context: WebContext,
        #[cfg(target_os = "windows")] shared_env: Option<ICoreWebView2Environment>,
    ) -> Self {
        Self {
            tabs: Vec::new(),
            active_tab_id: None,
            next_tab_id: 1,
            adblocker,
            history,
            downloads,
            vault,
            userscripts,
            weather,
            language,
            updater,
            web_context,
            #[cfg(target_os = "windows")]
            shared_env,
        }
    }

    pub fn current_language(&self) -> Language {
        self.language
            .lock()
            .map(|l| l.current())
            .unwrap_or(Language::En)
    }

    pub fn current_tab_layout(&self) -> TabLayout {
        self.language
            .lock()
            .map(|l| l.tab_layout())
            .unwrap_or(TabLayout::Horizontal)
    }

    pub fn show_tab_title_in_window(&self) -> bool {
        self.language
            .lock()
            .map(|l| l.show_tab_title_in_window())
            .unwrap_or(false)
    }

    pub fn format_window_title(&self) -> String {
        if !self.show_tab_title_in_window() {
            return "Nere".to_string();
        }
        let Some(active_id) = self.active_tab_id else {
            return "Nere".to_string();
        };
        let Some(tab) = self.tabs.iter().find(|tab| tab.id == active_id) else {
            return "Nere".to_string();
        };

        let raw_title = tab.title.trim();
        let title = if raw_title.is_empty() {
            fallback_title_from_url(&tab.url, self.current_language())
        } else {
            raw_title.to_string()
        };

        let prefix = if tab.keep_awake { "\u{1F4CC} " } else { "" };
        if tab.is_loading {
            let loading_tag = match self.current_language() {
                Language::En => "Loading...",
                Language::Tr => "Yükleniyor...",
            };
            format!("{prefix}{title} ({loading_tag}) — Nere")
        } else {
            format!("{prefix}{title} — Nere")
        }
    }

    pub fn apply_language_update(&mut self, lang: Language) {
        let script = build_apply_language_script(lang.code());
        for tab in &mut self.tabs {
            if is_internal_url(&tab.url) {
                tab.title = fallback_title_from_url(&tab.url, lang);
                if let Some(webview) = &tab.webview {
                    let _ = webview.evaluate_script(&script);
                }
            }
        }
    }

    pub fn reorder_tab(&mut self, tab_id: u64, target_index: usize) -> bool {
        if self.tabs.len() < 2 {
            return false;
        }
        let Some(current_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return false;
        };
        let clamped_target = target_index.min(self.tabs.len() - 1);
        if current_index == clamped_target {
            return false;
        }
        let tab = self.tabs.remove(current_index);
        self.tabs.insert(clamped_target, tab);
        true
    }

    pub fn exit_dom_fullscreen_active(&self) {
        if let Some(webview) = self.active_webview() {
            let _ = webview.evaluate_script(
                "if (document.fullscreenElement && document.exitFullscreen) { document.exitFullscreen().catch(() => {}); } else if (document.webkitFullscreenElement && document.webkitExitFullscreen) { document.webkitExitFullscreen(); }",
            );
        }
    }

    pub fn create_tab(
        &mut self,
        window: &Window,
        url: &str,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<u64> {
        let now = Instant::now();
        self.touch_active_tab(now);

        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        self.hide_all_tabs();

        let display_url = normalize_display_url(url);
        let webview = self.build_tab_webview(tab_id, window, &display_url, bounds, proxy)?;
        let _ = webview.set_visible(true);
        let _ = webview.focus();

        let lang = self.current_language();
        let last_attempted_url = is_http_url(&display_url).then(|| display_url.clone());
        self.tabs.push(Tab {
            id: tab_id,
            title: fallback_title_from_url(&display_url, lang),
            url: display_url,
            webview: Some(webview),
            last_active: now,
            is_discarded: false,
            keep_awake: false,
            is_loading: true,
            zoom_level: 1.0,
            retry_url: None,
            last_attempted_url,
            offline_check_seq: 0,
            last_auto_retry: None,
        });
        self.active_tab_id = Some(tab_id);
        self.sync_active_history();

        Ok(tab_id)
    }

    pub fn restore_session(
        &mut self,
        session: SessionData,
        startup_urls: &[String],
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<()> {
        if session.tabs.is_empty() && startup_urls.is_empty() {
            self.create_tab(window, DEFAULT_HOME_URL, bounds, proxy)?;
            return Ok(());
        }

        let now = Instant::now();
        let lang = self.current_language();
        let has_startup_urls = !startup_urls.is_empty();
        let active_index = if session.tabs.is_empty() {
            0
        } else {
            session.active_index.min(session.tabs.len() - 1)
        };

        for (index, saved) in session.tabs.into_iter().enumerate() {
            let tab_id = self.next_tab_id;
            self.next_tab_id += 1;

            let display_url = normalize_display_url(&saved.url);
            let title = if saved.title.trim().is_empty() || is_internal_url(&display_url) {
                fallback_title_from_url(&display_url, lang)
            } else {
                saved.title
            };
            let last_attempted_url = is_http_url(&display_url).then(|| display_url.clone());

            if !has_startup_urls && index == active_index {
                let webview =
                    self.build_tab_webview(tab_id, window, &display_url, bounds, proxy.clone())?;
                let _ = webview.set_visible(true);
                let _ = webview.focus();

                self.tabs.push(Tab {
                    id: tab_id,
                    title,
                    url: display_url,
                    webview: Some(webview),
                    last_active: now,
                    is_discarded: false,
                    keep_awake: saved.keep_awake,
                    is_loading: true,
                    zoom_level: 1.0,
                    retry_url: None,
                    last_attempted_url,
                    offline_check_seq: 0,
                    last_auto_retry: None,
                });
                self.active_tab_id = Some(tab_id);
            } else {
                self.tabs.push(Tab {
                    id: tab_id,
                    title,
                    url: display_url,
                    webview: None,
                    last_active: now,
                    is_discarded: true,
                    keep_awake: saved.keep_awake,
                    is_loading: false,
                    zoom_level: 1.0,
                    retry_url: None,
                    last_attempted_url,
                    offline_check_seq: 0,
                    last_auto_retry: None,
                });
            }
        }

        if has_startup_urls {
            let last_idx = startup_urls.len() - 1;
            for (idx, url) in startup_urls.iter().enumerate() {
                if idx == last_idx {
                    self.create_tab(window, url, bounds, proxy.clone())?;
                } else {
                    let tab_id = self.next_tab_id;
                    self.next_tab_id += 1;
                    let display_url = normalize_display_url(url);
                    let last_attempted_url =
                        is_http_url(&display_url).then(|| display_url.clone());
                    self.tabs.push(Tab {
                        id: tab_id,
                        title: fallback_title_from_url(&display_url, lang),
                        url: display_url,
                        webview: None,
                        last_active: now,
                        is_discarded: true,
                        keep_awake: false,
                        is_loading: false,
                        zoom_level: 1.0,
                        retry_url: None,
                        last_attempted_url,
                        offline_check_seq: 0,
                        last_auto_retry: None,
                    });
                }
            }
        } else {
            self.sync_active_history();
        }
        Ok(())
    }

    pub fn export_session(&self) -> SessionData {
        let active_index = self
            .active_tab_id
            .and_then(|active_id| self.tabs.iter().position(|tab| tab.id == active_id))
            .unwrap_or(0);

        let tabs = self
            .tabs
            .iter()
            .map(|tab| SavedTab {
                url: tab.url.clone(),
                title: tab.title.clone(),
                keep_awake: tab.keep_awake,
            })
            .collect();

        SessionData { active_index, tabs }
    }

    pub fn close_active_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let Some(active_id) = self.active_tab_id else {
            return Ok(false);
        };
        self.close_tab(active_id, window, bounds, proxy)
    }

    pub fn switch_adjacent_tab(
        &mut self,
        delta: isize,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let Some(next_id) = self.adjacent_tab_id(delta) else {
            return Ok(false);
        };
        self.switch_tab(next_id, window, bounds, proxy)
    }

    fn adjacent_tab_id(&self, delta: isize) -> Option<u64> {
        if self.tabs.len() < 2 {
            return None;
        }
        let active_id = self.active_tab_id?;
        let current_idx = self.tabs.iter().position(|tab| tab.id == active_id)? as isize;
        let len = self.tabs.len() as isize;
        let target_idx = (current_idx + delta).rem_euclid(len) as usize;
        Some(self.tabs[target_idx].id)
    }

    pub fn open_settings_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let opened =
            self.open_internal_page(SETTINGS_URL, is_settings_url, window, bounds, proxy)?;
        self.refresh_settings_tabs(None, None);
        Ok(opened)
    }

    pub fn open_history_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        self.finish_history_tracking();
        let opened = self.open_internal_page(HISTORY_URL, is_history_url, window, bounds, proxy)?;
        self.refresh_history_tabs();
        Ok(opened)
    }

    pub fn open_downloads_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let opened =
            self.open_internal_page(DOWNLOADS_URL, is_downloads_url, window, bounds, proxy)?;
        self.refresh_downloads_tabs();
        Ok(opened)
    }

    pub fn open_passwords_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let opened =
            self.open_internal_page(PASSWORDS_URL, is_passwords_url, window, bounds, proxy)?;
        self.refresh_password_tabs(None, None, false);
        Ok(opened)
    }

    fn open_internal_page(
        &mut self,
        url: &str,
        predicate: fn(&str) -> bool,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        if let Some(existing_id) = self
            .tabs
            .iter()
            .find(|tab| predicate(&tab.url))
            .map(|tab| tab.id)
        {
            if self.active_tab_id == Some(existing_id) {
                return Ok(true);
            }
            return self.switch_tab(existing_id, window, bounds, proxy);
        }

        self.create_tab(window, url, bounds, proxy)?;
        Ok(true)
    }

    pub fn autofill_active_tab(&self) -> bool {
        let Some(active_id) = self.active_tab_id else {
            return false;
        };
        let Some(tab) = self.tabs.iter().find(|t| t.id == active_id) else {
            return false;
        };
        let Some(webview) = &tab.webview else {
            return false;
        };

        let matched = self
            .vault
            .lock()
            .ok()
            .and_then(|v| v.matching_entries_for_url(&tab.url).into_iter().next());

        if let Some(entry) = matched {
            let script = build_autofill_script(&entry.username, &entry.password);
            let _ = webview.evaluate_script(&script);
            let _ = webview.focus();
            true
        } else {
            false
        }
    }

    pub fn switch_tab(
        &mut self,
        id: u64,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        if self.active_tab_id == Some(id) || !self.tabs.iter().any(|tab| tab.id == id) {
            return Ok(false);
        }

        let now = Instant::now();
        self.touch_active_tab(now);

        self.active_tab_id = Some(id);
        self.activate_current_tab(window, bounds, proxy, now)?;

        Ok(true)
    }

    pub fn close_tab(
        &mut self,
        id: u64,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return Ok(false);
        };

        let was_active = self.active_tab_id == Some(id);
        if was_active {
            self.finish_history_tracking();
        }
        let _removed = self.tabs.remove(index);

        if self.tabs.is_empty() {
            self.active_tab_id = None;
            self.create_tab(window, DEFAULT_HOME_URL, bounds, proxy)?;
            return Ok(true);
        }

        if was_active {
            let next_index = index.min(self.tabs.len() - 1);
            self.active_tab_id = Some(self.tabs[next_index].id);
            self.activate_current_tab(window, bounds, proxy, Instant::now())?;
        }

        Ok(true)
    }

    pub fn discard_tab(
        &mut self,
        id: u64,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<bool> {
        let Some(target) = self.tabs.iter().find(|tab| tab.id == id) else {
            return Ok(false);
        };
        if target.is_discarded {
            return Ok(false);
        }

        if self.active_tab_id == Some(id) {
            self.finish_history_tracking();
            let next_active_id = self
                .tabs
                .iter()
                .find(|tab| tab.id != id && !tab.is_discarded)
                .or_else(|| self.tabs.iter().find(|tab| tab.id != id))
                .map(|tab| tab.id);

            if let Some(other_id) = next_active_id {
                self.active_tab_id = Some(other_id);
                self.activate_current_tab(window, bounds, proxy, Instant::now())?;
            } else {
                self.create_tab(window, DEFAULT_HOME_URL, bounds, proxy)?;
            }
        }

        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.webview = None;
            tab.is_discarded = true;
            tab.keep_awake = false;
            tab.is_loading = false;
            return Ok(true);
        }

        Ok(false)
    }

    pub fn toggle_keep_awake(&mut self, id: u64) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) else {
            return false;
        };
        tab.keep_awake = !tab.keep_awake;
        true
    }

    pub fn tab_menu_state(&self, id: u64) -> Option<TabContextMenuState> {
        let lang = self.current_language().code().to_string();
        self.tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| TabContextMenuState {
                id: tab.id,
                keep_awake: tab.keep_awake,
                is_discarded: tab.is_discarded,
                language: lang,
            })
    }

    pub fn discard_idle_tabs(&mut self) -> usize {
        self.discard_idle_tabs_at(Instant::now(), Duration::from_secs(TAB_DISCARD_TIMEOUT_SECS))
    }

    pub fn discard_idle_tabs_at(&mut self, now: Instant, timeout: Duration) -> usize {
        let active_id = self.active_tab_id;
        let mut discarded_count = 0;

        for tab in &mut self.tabs {
            if Some(tab.id) == active_id || tab.is_discarded || tab.keep_awake {
                continue;
            }

            if now.saturating_duration_since(tab.last_active) >= timeout {
                tab.webview = None;
                tab.is_discarded = true;
                tab.is_loading = false;
                discarded_count += 1;
            }
        }

        discarded_count
    }

    pub fn discard_all_inactive_tabs(&mut self) -> usize {
        let active_id = self.active_tab_id;
        let mut discarded_count = 0;

        for tab in &mut self.tabs {
            if Some(tab.id) == active_id || tab.is_discarded || tab.keep_awake {
                continue;
            }

            tab.webview = None;
            tab.is_discarded = true;
            tab.is_loading = false;
            discarded_count += 1;
        }

        discarded_count
    }

    pub fn sync_adblock_state(&self, enabled: bool) {
        let script = AdBlocker::toggle_script(enabled);
        for tab in &self.tabs {
            if let Some(webview) = &tab.webview {
                let _ = webview.evaluate_script(&script);
            }
        }
    }

    pub fn refresh_history_tabs(&self) {
        for tab in &self.tabs {
            if is_history_url(&tab.url) {
                if let Some(webview) = &tab.webview {
                    let _ =
                        webview.evaluate_script("window.refreshHistory && window.refreshHistory();");
                }
            }
        }
    }

    pub fn notify_history_export(&self, tab_id: u64, result: Result<PathBuf, String>) {
        let script = match result {
            Ok(path) => {
                let path_str = path.to_string_lossy();
                build_export_feedback_script(Some(&path_str), None)
            }
            Err(err) => build_export_feedback_script(None, Some(&err)),
        };

        if let Some(tab) = self.tabs.iter().find(|tab| tab.id == tab_id) {
            if let Some(webview) = &tab.webview {
                let _ = webview.evaluate_script(&script);
            }
        }
    }

    pub fn refresh_downloads_tabs(&self) {
        for tab in &self.tabs {
            if is_downloads_url(&tab.url) {
                if let Some(webview) = &tab.webview {
                    let _ = webview
                        .evaluate_script("window.refreshDownloads && window.refreshDownloads();");
                }
            }
        }
    }

    pub fn refresh_password_tabs(
        &self,
        message: Option<&str>,
        error: Option<&str>,
        clear_forms: bool,
    ) {
        let script = build_vault_feedback_script(message, error, clear_forms);
        for tab in &self.tabs {
            if is_passwords_url(&tab.url) {
                if let Some(webview) = &tab.webview {
                    let _ = webview.evaluate_script(&script);
                }
            }
        }
    }

    pub fn refresh_settings_tabs(&self, message: Option<&str>, error: Option<&str>) {
        let script = build_settings_feedback_script(message, error);
        for tab in &self.tabs {
            if is_settings_url(&tab.url) {
                if let Some(webview) = &tab.webview {
                    let _ = webview.evaluate_script(&script);
                }
            }
        }
    }

    pub fn refresh_update_in_settings_tabs(&self) {
        let Ok(updater) = self.updater.lock() else {
            return;
        };
        let snapshot = updater.snapshot();
        drop(updater);
        let Ok(script) = build_update_state_script(&snapshot) else {
            return;
        };
        for tab in &self.tabs {
            if is_settings_url(&tab.url) {
                if let Some(webview) = &tab.webview {
                    let _ = webview.evaluate_script(&script);
                }
            }
        }
    }

    pub fn finish_history_tracking(&self) {
        if let Ok(mut history) = self.history.lock() {
            history.finish_active_visit();
        }
    }

    pub fn navigate_active(&mut self, url: &str) -> bool {
        let Some(active_id) = self.active_tab_id else {
            return false;
        };

        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == active_id) else {
            return false;
        };

        let display_url = normalize_display_url(url);
        let webview_url = resolve_webview_url(&display_url);

        if is_http_url(&display_url) {
            tab.last_attempted_url = Some(display_url.clone());
        }
        tab.retry_url = None;
        tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
        tab.url = display_url;
        tab.last_active = Instant::now();
        tab.is_loading = true;
        if let Some(webview) = &tab.webview {
            let _ = webview.load_url(&webview_url);
            let _ = webview.focus();
        }

        self.sync_active_history();
        true
    }

    pub fn begin_offline_check(&mut self, tab_id: u64, failed_url: String) -> Option<(u64, String)> {
        let trimmed_failed = failed_url.trim();
        if !trimmed_failed.is_empty()
            && (is_local_or_internal_url(trimmed_failed)
                || is_external_app_protocol(trimmed_failed))
        {
            return None;
        }

        let tab = self.tabs.iter_mut().find(|tab| tab.id == tab_id)?;
        if trimmed_failed.is_empty() && is_local_or_internal_url(&tab.url) {
            return None;
        }

        let target = if is_http_url(trimmed_failed) {
            trimmed_failed.to_string()
        } else if is_http_url(&tab.url) {
            tab.url.clone()
        } else {
            tab.last_attempted_url.clone()?
        };

        if is_local_or_internal_url(&target)
            || is_external_app_protocol(&target)
            || !is_http_url(&target)
        {
            return None;
        }

        tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
        Some((tab.offline_check_seq, target))
    }

    pub fn handle_offline_check_result(
        &mut self,
        tab_id: u64,
        seq: u64,
        target_url: String,
        is_online: bool,
    ) -> bool {
        if is_local_or_internal_url(&target_url) || is_external_app_protocol(&target_url) {
            return false;
        }

        let is_current = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.offline_check_seq == seq)
            .unwrap_or(false);
        if !is_current {
            return false;
        }

        if is_online {
            let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                return false;
            };
            let already_retried_recently = tab
                .last_auto_retry
                .as_ref()
                .map(|(prev_url, when)| {
                    prev_url == &target_url
                        && when.elapsed() < Duration::from_secs(AUTO_RETRY_COOLDOWN_SECS)
                })
                .unwrap_or(false);

            if already_retried_recently {
                tab.is_loading = false;
                return true;
            }

            tab.last_auto_retry = Some((target_url.clone(), Instant::now()));
            tab.retry_url = None;
            tab.url = target_url.clone();
            tab.is_loading = true;
            if let Some(webview) = &tab.webview {
                let _ = webview.load_url(&resolve_webview_url(&target_url));
            }
            return true;
        }

        self.show_offline_for_tab(tab_id, target_url)
    }

    pub fn show_offline_for_tab(&mut self, tab_id: u64, failed_url: String) -> bool {
        let lang = self.current_language();
        let trimmed_failed = failed_url.trim();
        if !trimmed_failed.is_empty()
            && (is_local_or_internal_url(trimmed_failed)
                || is_external_app_protocol(trimmed_failed))
        {
            return false;
        }

        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return false;
        };

        let target = if is_http_url(trimmed_failed) {
            trimmed_failed.to_string()
        } else if is_http_url(&tab.url) {
            tab.url.clone()
        } else if let Some(prev) = tab.last_attempted_url.clone() {
            prev
        } else {
            return false;
        };

        if is_offline_url(&tab.url) && tab.retry_url.as_deref() == Some(target.as_str()) {
            return false;
        }

        tab.retry_url = Some(target.clone());
        tab.url = crate::ipc::OFFLINE_URL.to_string();
        tab.title = lang.offline_title().to_string();
        tab.is_loading = false;

        if let Some(webview) = &tab.webview {
            let offline_url = build_offline_internal_url(&target);
            let _ = webview.load_url(&offline_url);
        }
        true
    }

    pub fn go_back_active(&self) {
        if let Some(webview) = self.active_webview() {
            let _ = webview.go_back();
        }
    }

    pub fn go_forward_active(&self) {
        if let Some(webview) = self.active_webview() {
            let _ = webview.go_forward();
        }
    }

    pub fn reload_active(&mut self) -> bool {
        let Some(active_id) = self.active_tab_id else {
            return false;
        };
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == active_id) else {
            return false;
        };

        if is_offline_url(&tab.url) {
            if let Some(retry) = tab.retry_url.take() {
                tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
                tab.last_auto_retry = None;
                tab.url = retry.clone();
                tab.is_loading = true;
                if let Some(webview) = &tab.webview {
                    let _ = webview.load_url(&resolve_webview_url(&retry));
                    return true;
                }
            }
        }

        if let Some(webview) = &tab.webview {
            tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
            tab.last_auto_retry = None;
            tab.is_loading = true;
            let _ = webview.reload();
            return true;
        }

        false
    }

    pub fn adjust_zoom(&mut self, tab_id: u64, delta_steps: i32) -> Option<f64> {
        let tab = self.tabs.iter_mut().find(|tab| tab.id == tab_id)?;
        let next = if delta_steps == 0 {
            1.0
        } else {
            let step = delta_steps.clamp(-5, 5) as f64 * ZOOM_STEP;
            (((tab.zoom_level + step) * 10.0).round() / 10.0).clamp(ZOOM_MIN, ZOOM_MAX)
        };
        tab.zoom_level = next;
        if let Some(webview) = &tab.webview {
            let _ = webview.zoom(next);
        }
        Some(next)
    }

    pub fn adjust_active_zoom(&mut self, delta_steps: i32) -> Option<f64> {
        let active_id = self.active_tab_id?;
        self.adjust_zoom(active_id, delta_steps)
    }

    pub fn reset_active_zoom(&mut self) -> Option<f64> {
        let active_id = self.active_tab_id?;
        self.adjust_zoom(active_id, 0)
    }

    pub fn resize_all(&self, bounds: Rect) {
        for tab in &self.tabs {
            if let Some(webview) = &tab.webview {
                let _ = webview.set_bounds(bounds);
            }
        }
    }

    pub fn update_title(&mut self, tab_id: u64, title: String) -> bool {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return false;
        }

        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return false;
        };

        let tab_url = tab.url.clone();
        if let Ok(mut history) = self.history.lock() {
            history.update_title_for_tab(tab_id, &tab_url, trimmed);
        }

        if tab.title == trimmed {
            return false;
        }

        tab.title = trimmed.to_string();
        true
    }

    pub fn update_url(&mut self, tab_id: u64, url: String) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return false;
        }

        let lang = self.current_language();
        let normalized = normalize_display_url(trimmed);
        let is_active = self.active_tab_id == Some(tab_id);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return false;
        };

        let changed = tab.url != normalized;
        if changed {
            tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
        }
        if is_http_url(&normalized) {
            tab.last_attempted_url = Some(normalized.clone());
            tab.retry_url = None;
        }
        tab.url = normalized;
        if tab.title.is_empty() || is_internal_url(&tab.url) || tab.url.to_ascii_lowercase().starts_with("file://") {
            tab.title = fallback_title_from_url(&tab.url, lang);
        }

        if is_active {
            self.sync_active_history();
        }

        changed || is_active
    }

    pub fn update_load_state(&mut self, tab_id: u64, is_loading: bool, url: String) -> bool {
        let lang = self.current_language();
        let is_active = self.active_tab_id == Some(tab_id);
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return false;
        };

        let mut changed = tab.is_loading != is_loading;
        tab.is_loading = is_loading;

        let trimmed = url.trim();
        if !trimmed.is_empty() {
            let normalized = normalize_display_url(trimmed);
            if is_http_url(&normalized) {
                tab.last_attempted_url = Some(normalized.clone());
                if !is_loading {
                    tab.retry_url = None;
                    tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
                }
            } else if !is_loading && !is_offline_url(&normalized) {
                tab.offline_check_seq = tab.offline_check_seq.wrapping_add(1);
            }
            if tab.url != normalized {
                tab.url = normalized;
                changed = true;
            }
            if tab.title.is_empty()
                || is_internal_url(&tab.url)
                || tab.url.to_ascii_lowercase().starts_with("file://")
            {
                tab.title = fallback_title_from_url(&tab.url, lang);
            }
        }

        if is_active {
            self.sync_active_history();
        }

        changed || is_active
    }

    #[allow(dead_code)]
    pub fn active_tab_title(&self) -> Option<&str> {
        let active_id = self.active_tab_id?;
        self.tabs
            .iter()
            .find(|tab| tab.id == active_id)
            .map(|tab| tab.title.as_str())
    }

    pub fn toolbar_state(&self) -> ToolbarState {
        let active_tab = self
            .active_tab_id
            .and_then(|id| self.tabs.iter().find(|tab| tab.id == id));

        let active_url = active_tab.map(|tab| tab.url.clone()).unwrap_or_default();
        let (can_go_back, can_go_forward) = active_tab
            .and_then(|tab| tab.webview.as_ref())
            .map(|webview| {
                (
                    webview.can_go_back().unwrap_or(false),
                    webview.can_go_forward().unwrap_or(false),
                )
            })
            .unwrap_or((false, false));

        let (vault_unlocked, vault_match_count) = self
            .vault
            .lock()
            .ok()
            .map(|v| {
                let unlocked = v.is_unlocked();
                let matches = if unlocked && !is_internal_url(&active_url) {
                    v.matching_entries_for_url(&active_url).len()
                } else {
                    0
                };
                (unlocked, matches)
            })
            .unwrap_or((false, 0));

        let active_downloads = self
            .downloads
            .lock()
            .ok()
            .map(|d| {
                d.items()
                    .iter()
                    .filter(|item| item.status == DownloadStatus::InProgress)
                    .count()
            })
            .unwrap_or(0);

        let tabs = self
            .tabs
            .iter()
            .map(|tab| ToolbarTabState {
                id: tab.id,
                title: tab.title.clone(),
                url: tab.url.clone(),
                active: Some(tab.id) == self.active_tab_id,
                is_discarded: tab.is_discarded,
                keep_awake: tab.keep_awake,
                is_loading: tab.is_loading,
            })
            .collect();

        let (update_available_version, update_in_progress) = self
            .updater
            .lock()
            .ok()
            .map(|u| {
                (
                    u.available_update().map(|i| i.tag_name),
                    u.is_downloading(),
                )
            })
            .unwrap_or((None, false));

        ToolbarState {
            tabs,
            active_url,
            can_go_back,
            can_go_forward,
            adblock_enabled: self.adblocker.is_enabled(),
            vault_unlocked,
            vault_match_count,
            active_downloads,
            language: self.current_language().code().to_string(),
            tab_layout: self.current_tab_layout().as_str().to_string(),
            update_available_version,
            update_in_progress,
        }
    }

    fn build_tab_webview(
        &mut self,
        tab_id: u64,
        window: &Window,
        url: &str,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
    ) -> wry::Result<WebView> {
        let title_proxy = proxy.clone();
        let nav_proxy = proxy.clone();
        let new_win_proxy = proxy.clone();
        let load_proxy = proxy.clone();
        let ipc_proxy = proxy.clone();
        let dl_start_proxy = proxy.clone();
        let dl_done_proxy = proxy.clone();
        let fs_com_proxy = proxy.clone();
        let nav_fail_proxy = proxy.clone();
        let shortcut_proxy = proxy;

        let nav_blocker = Arc::clone(&self.adblocker);
        let new_win_blocker = Arc::clone(&self.adblocker);
        let ipc_blocker = Arc::clone(&self.adblocker);
        let adblock_proto = Arc::clone(&self.adblocker);
        let history_proto = Arc::clone(&self.history);
        let downloads_proto = Arc::clone(&self.downloads);
        let vault_proto = Arc::clone(&self.vault);
        let scripts_proto = Arc::clone(&self.userscripts);
        let weather_proto = Arc::clone(&self.weather);
        let lang_proto = Arc::clone(&self.language);
        let updater_proto = Arc::clone(&self.updater);

        let init_script = self.adblocker.init_script();
        let userscripts_js = self
            .userscripts
            .lock()
            .map(|m| m.build_combined_init_script())
            .unwrap_or_default();
        let webview_url = resolve_webview_url(url);

        let mut builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_background_color(CONTENT_BG_COLOR)
            .with_bounds(bounds)
            .with_asynchronous_custom_protocol("nere".into(), move |_webview_id, request, responder| {
                let path = request.uri().path();
                if path == "/api/history" {
                    let query = extract_query_param(request.uri().query(), "q");
                    let body = history_proto
                        .lock()
                        .ok()
                        .and_then(|store| store.query_snapshot(query.as_deref(), 400).ok())
                        .and_then(|snap| serde_json::to_vec(&snap).ok())
                        .unwrap_or_else(|| {
                            br#"{"visits":[],"domains":[],"total_visits":0,"total_duration_secs":0}"#
                                .to_vec()
                        });
                    responder.respond(build_protocol_response(
                        "application/json; charset=utf-8",
                        Cow::Owned(body),
                    ));
                    return;
                }

                if path == "/api/downloads" {
                    let body = downloads_proto
                        .lock()
                        .ok()
                        .and_then(|store| serde_json::to_vec(store.items()).ok())
                        .unwrap_or_else(|| b"[]".to_vec());
                    responder.respond(build_protocol_response(
                        "application/json; charset=utf-8",
                        Cow::Owned(body),
                    ));
                    return;
                }

                if path == "/api/vault" {
                    let body = vault_proto
                        .lock()
                        .ok()
                        .and_then(|v| serde_json::to_vec(&v.snapshot()).ok())
                        .unwrap_or_else(|| {
                            br#"{"initialized":false,"unlocked":false,"vault_path":"","entries":[]}"#
                                .to_vec()
                        });
                    responder.respond(build_protocol_response(
                        "application/json; charset=utf-8",
                        Cow::Owned(body),
                    ));
                    return;
                }

                if path == "/api/lang" {
                    let lang = lang_proto
                        .lock()
                        .map(|l| l.current().code())
                        .unwrap_or("en");
                    let body = serde_json::to_vec(&serde_json::json!({ "language": lang }))
                        .unwrap_or_else(|_| br#"{"language":"en"}"#.to_vec());
                    responder.respond(build_protocol_response(
                        "application/json; charset=utf-8",
                        Cow::Owned(body),
                    ));
                    return;
                }

                if path == "/api/settings-meta" {
                    let (lang, tab_layout, show_tab_title_in_window) = lang_proto
                        .lock()
                        .map(|l| {
                            (
                                l.current().code(),
                                l.tab_layout().as_str(),
                                l.show_tab_title_in_window(),
                            )
                        })
                        .unwrap_or(("en", "horizontal", false));
                    let (vault_path, vault_unlocked) = vault_proto
                        .lock()
                        .map(|v| (v.vault_path_string(), v.is_unlocked()))
                        .unwrap_or_default();
                    let (scripts_dir, scripts) = scripts_proto
                        .lock()
                        .map(|s| (s.scripts_dir_string(), s.list_meta()))
                        .unwrap_or_default();
                    let update_snapshot = updater_proto
                        .lock()
                        .map(|u| u.snapshot())
                        .ok();
                    let payload = serde_json::json!({
                        "language": lang,
                        "tab_layout": tab_layout,
                        "show_tab_title_in_window": show_tab_title_in_window,
                        "adblock_enabled": adblock_proto.is_enabled(),
                        "vault_unlocked": vault_unlocked,
                        "vault_path": vault_path,
                        "scripts_dir": scripts_dir,
                        "scripts": scripts,
                        "update": update_snapshot,
                    });
                    let body = serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
                    responder.respond(build_protocol_response(
                        "application/json; charset=utf-8",
                        Cow::Owned(body),
                    ));
                    return;
                }

                if path == "/api/weather" {
                    let lang = lang_proto
                        .lock()
                        .map(|l| l.current())
                        .unwrap_or(Language::En);
                    let city = extract_query_param(request.uri().query(), "city")
                        .unwrap_or_else(|| DEFAULT_WEATHER_CITY.to_string());
                    let weather_bg = Arc::clone(&weather_proto);
                    std::thread::spawn(move || {
                        let payload = match fetch_weather_shared(&weather_bg, &city, lang) {
                            Ok(data) => serde_json::json!({ "ok": true, "data": data }),
                            Err(err) => serde_json::json!({
                                "ok": false,
                                "offline": err.offline,
                                "error": err.message,
                            }),
                        };
                        let body =
                            serde_json::to_vec(&payload).unwrap_or_else(|_| b"{}".to_vec());
                        responder.respond(build_protocol_response(
                            "application/json; charset=utf-8",
                            Cow::Owned(body),
                        ));
                    });
                    return;
                }

                if path == "/api/suggest" {
                    let lang = lang_proto
                        .lock()
                        .map(|l| l.current())
                        .unwrap_or(Language::En);
                    let query =
                        extract_query_param(request.uri().query(), "q").unwrap_or_default();
                    let history_bg = Arc::clone(&history_proto);
                    std::thread::spawn(move || {
                        let items = collect_suggestions(&history_bg, &query, lang);
                        let body = serde_json::to_vec(&items).unwrap_or_else(|_| b"[]".to_vec());
                        responder.respond(build_protocol_response(
                            "application/json; charset=utf-8",
                            Cow::Owned(body),
                        ));
                    });
                    return;
                }

                let body = if path.starts_with("/settings") {
                    SETTINGS_HTML.as_bytes()
                } else if path.starts_with("/history") {
                    HISTORY_HTML.as_bytes()
                } else if path.starts_with("/downloads") {
                    DOWNLOADS_HTML.as_bytes()
                } else if path.starts_with("/passwords") {
                    PASSWORDS_HTML.as_bytes()
                } else if path.starts_with("/offline") {
                    OFFLINE_HTML.as_bytes()
                } else {
                    NEWTAB_HTML.as_bytes()
                };
                responder.respond(build_protocol_response(
                    "text/html; charset=utf-8",
                    Cow::Borrowed(body),
                ));
            })
            .with_initialization_script(init_script)
            .with_initialization_script(SPA_URL_SYNC_SCRIPT)
            .with_initialization_script(ZOOM_AND_PASSWORD_CAPTURE_SCRIPT)
            .with_ipc_handler(move |request| {
                let origin = request.uri().to_string();
                let internal_origin = is_internal_url(&origin);
                if let Ok(message) = parse_content_ipc_message(request.body()) {
                    match message {
                        ContentIpcMessage::UpdateUrl { url } => {
                            let lower = url.trim().to_ascii_lowercase();
                            if lower.starts_with("http://")
                                || lower.starts_with("https://")
                                || lower.starts_with("nere://")
                                || lower.starts_with("file://")
                            {
                                let _ =
                                    ipc_proxy.send_event(AppEvent::TabUrlChanged { tab_id, url });
                            }
                        }
                        ContentIpcMessage::OpenInNewTab { url } => {
                            if is_external_app_protocol(&url) {
                                let _ = ipc_proxy
                                    .send_event(AppEvent::LaunchExternalProtocol { url });
                                return;
                            }
                            let lower = url.trim().to_ascii_lowercase();
                            if (lower.starts_with("http://")
                                || lower.starts_with("https://")
                                || lower.starts_with("nere://")
                                || lower.starts_with("file://"))
                                && !ipc_blocker.is_blocked_url(&url)
                            {
                                let _ = ipc_proxy.send_event(AppEvent::OpenInNewTab { url });
                            }
                        }
                        ContentIpcMessage::SetFullscreen { enabled } => {
                            let _ = ipc_proxy.send_event(AppEvent::SetFullscreen { enabled });
                        }
                        ContentIpcMessage::Zoom { delta } => {
                            let _ = ipc_proxy.send_event(AppEvent::TabZoom { tab_id, delta });
                        }
                        ContentIpcMessage::PromptSavePassword {
                            origin,
                            username,
                            password,
                        } => {
                            let lower = origin.trim().to_ascii_lowercase();
                            if !is_internal_url(&lower)
                                && (lower.starts_with("http://") || lower.starts_with("https://"))
                                && !username.trim().is_empty()
                                && !password.is_empty()
                            {
                                let _ = ipc_proxy.send_event(AppEvent::PromptSavePassword {
                                    origin,
                                    username,
                                    password,
                                });
                            }
                        }
                        ContentIpcMessage::DeleteHistoryItem { id } if internal_origin => {
                            let _ = ipc_proxy
                                .send_event(AppEvent::DeleteHistoryItem { tab_id, id });
                        }
                        ContentIpcMessage::ExportHistory { format } if internal_origin => {
                            let _ = ipc_proxy
                                .send_event(AppEvent::ExportHistory { tab_id, format });
                        }
                        ContentIpcMessage::ShowInFolder { path } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::ShowInFolder { path });
                        }
                        ContentIpcMessage::ToggleAdblock if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::ToggleAdblock);
                        }
                        ContentIpcMessage::OpenPasswords if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::OpenPasswords);
                        }
                        ContentIpcMessage::SetLanguage { lang } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::SetLanguage { lang });
                        }
                        ContentIpcMessage::SetTabLayout { mode } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::SetTabLayout { mode });
                        }
                        ContentIpcMessage::SetShowTabTitleInWindow { enabled }
                            if internal_origin =>
                        {
                            let _ = ipc_proxy
                                .send_event(AppEvent::SetShowTabTitleInWindow { enabled });
                        }
                        ContentIpcMessage::VaultCreate { master_password } if internal_origin => {
                            let _ = ipc_proxy
                                .send_event(AppEvent::VaultCreate { master_password });
                        }
                        ContentIpcMessage::VaultUnlock { master_password } if internal_origin => {
                            let _ = ipc_proxy
                                .send_event(AppEvent::VaultUnlock { master_password });
                        }
                        ContentIpcMessage::VaultLock if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::VaultLock);
                        }
                        ContentIpcMessage::VaultSaveEntry {
                            id,
                            site_url,
                            username,
                            password,
                        } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::VaultSaveEntry {
                                id,
                                site_url,
                                username,
                                password,
                            });
                        }
                        ContentIpcMessage::VaultDeleteEntry { id } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::VaultDeleteEntry { id });
                        }
                        ContentIpcMessage::VaultSetPath { path } if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::VaultSetPath { path });
                        }
                        ContentIpcMessage::ToggleUserscript { file_name, enabled }
                            if internal_origin =>
                        {
                            let _ = ipc_proxy
                                .send_event(AppEvent::ToggleUserscript { file_name, enabled });
                        }
                        ContentIpcMessage::ReloadUserscripts if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::ReloadUserscripts);
                        }
                        ContentIpcMessage::OpenScriptsDir if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::OpenScriptsDir);
                        }
                        ContentIpcMessage::CheckForUpdates if internal_origin => {
                            let _ = ipc_proxy
                                .send_event(AppEvent::CheckForUpdates { manual: true });
                        }
                        ContentIpcMessage::InstallUpdate if internal_origin => {
                            let _ = ipc_proxy.send_event(AppEvent::InstallUpdate);
                        }
                        _ => {}
                    }
                }
            })
            .with_document_title_changed_handler(move |title| {
                let _ = title_proxy.send_event(AppEvent::TabTitleChanged { tab_id, title });
            })
            .with_navigation_handler(move |next_url| {
                if is_external_app_protocol(&next_url) {
                    let _ = nav_proxy.send_event(AppEvent::LaunchExternalProtocol { url: next_url });
                    return false;
                }
                if nav_blocker.is_blocked_url(&next_url) {
                    return false;
                }
                if !next_url.trim().to_ascii_lowercase().starts_with("javascript:") {
                    let _ = nav_proxy.send_event(AppEvent::TabUrlChanged {
                        tab_id,
                        url: next_url,
                    });
                }
                true
            })
            .with_new_window_req_handler(move |url, _features| {
                if is_external_app_protocol(&url) {
                    let _ = new_win_proxy.send_event(AppEvent::LaunchExternalProtocol { url });
                    return NewWindowResponse::Deny;
                }
                let lower = url.trim().to_ascii_lowercase();
                if (lower.starts_with("http://")
                    || lower.starts_with("https://")
                    || lower.starts_with("nere://")
                    || lower.starts_with("file://"))
                    && !new_win_blocker.is_blocked_url(&url)
                {
                    let _ = new_win_proxy.send_event(AppEvent::OpenInNewTab { url });
                }
                NewWindowResponse::Deny
            })
            .with_on_page_load_handler(move |event, loaded_url| {
                let is_loading = matches!(event, PageLoadEvent::Started);
                let _ = load_proxy.send_event(AppEvent::TabLoadStateChanged {
                    tab_id,
                    is_loading,
                    url: loaded_url,
                });
            })
            .with_download_started_handler(move |url, path| {
                let downloads_dir = default_downloads_dir();
                let resolved = resolve_download_path(&downloads_dir, path);
                let file_name = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("download")
                    .to_string();
                let target_path = resolved.to_string_lossy().to_string();
                *path = resolved;

                let _ = dl_start_proxy.send_event(AppEvent::DownloadStarted {
                    url,
                    file_name,
                    target_path,
                });
                true
            })
            .with_download_completed_handler(move |url, target_path, success| {
                let _ = dl_done_proxy.send_event(AppEvent::DownloadCompleted {
                    url,
                    target_path,
                    success,
                });
            });

        if !userscripts_js.is_empty() {
            builder = builder.with_initialization_script(userscripts_js);
        }

        #[cfg(target_os = "windows")]
        {
            builder = builder.with_theme(Theme::Dark);
            if let Some(env) = &self.shared_env {
                builder = builder.with_environment(env.clone());
            }
        }

        let webview = builder.build_as_child(window)?;

        #[cfg(target_os = "windows")]
        {
            use wry::WebViewExtWindows;
            if self.shared_env.is_none() {
                self.shared_env = Some(webview.environment());
            }
            self.adblocker.attach_network_filter(&webview);

            let core_webview = webview.webview();
            let mut fs_token = 0i64;
            let fs_handler =
                ContainsFullScreenElementChangedEventHandler::create(Box::new(move |wv, _| {
                    if let Some(wv) = wv {
                        let mut contains = BOOL::default();
                        if unsafe { wv.ContainsFullScreenElement(&mut contains) }.is_ok() {
                            let _ = fs_com_proxy.send_event(AppEvent::SetFullscreen {
                                enabled: contains.as_bool(),
                            });
                        }
                    }
                    Ok(())
                }));
            let _ = unsafe {
                core_webview.add_ContainsFullScreenElementChanged(&fs_handler, &mut fs_token)
            };

            let mut nav_token = 0i64;
            let nav_handler = NavigationCompletedEventHandler::create(Box::new(move |wv, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut is_success = BOOL::default();
                if unsafe { args.IsSuccess(&mut is_success) }.is_err() || is_success.as_bool() {
                    return Ok(());
                }
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                if unsafe { args.WebErrorStatus(&mut status) }.is_err()
                    || !is_offline_web_error(status)
                {
                    return Ok(());
                }

                let failed_url = if let Some(wv) = wv {
                    let mut uri_pwstr = PWSTR::null();
                    if unsafe { wv.Source(&mut uri_pwstr) }.is_ok() {
                        take_pwstr(uri_pwstr)
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };

                let trimmed_failed = failed_url.trim();
                if !trimmed_failed.is_empty()
                    && (is_local_or_internal_url(trimmed_failed)
                        || is_external_app_protocol(trimmed_failed))
                {
                    return Ok(());
                }

                let _ = nav_fail_proxy.send_event(AppEvent::TabNavigationFailed {
                    tab_id,
                    failed_url,
                });
                Ok(())
            }));
            let _ = unsafe { core_webview.add_NavigationCompleted(&nav_handler, &mut nav_token) };
        }

        attach_shortcut_handler(&webview, shortcut_proxy);
        let _ = webview.load_url(&webview_url);
        Ok(webview)
    }

    fn activate_current_tab(
        &mut self,
        window: &Window,
        bounds: Rect,
        proxy: EventLoopProxy<AppEvent>,
        now: Instant,
    ) -> wry::Result<()> {
        let Some(active_id) = self.active_tab_id else {
            return Ok(());
        };

        self.hide_all_tabs();

        let restore_url = self
            .tabs
            .iter()
            .find(|tab| tab.id == active_id)
            .filter(|tab| tab.is_discarded || tab.webview.is_none())
            .map(|tab| tab.url.clone());

        if let Some(url) = restore_url {
            let restored = self.build_tab_webview(active_id, window, &url, bounds, proxy)?;
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == active_id) {
                if (tab.zoom_level - 1.0).abs() > f64::EPSILON {
                    let _ = restored.zoom(tab.zoom_level);
                }
                tab.webview = Some(restored);
                tab.is_discarded = false;
                tab.is_loading = true;
            }
        }

        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == active_id) {
            tab.last_active = now;
            if let Some(webview) = &tab.webview {
                let _ = webview.set_bounds(bounds);
                let _ = webview.set_visible(true);
                let _ = webview.focus();
            }
        }

        self.sync_active_history();
        Ok(())
    }

    fn sync_active_history(&self) {
        let active_info = self.active_tab_id.and_then(|active_id| {
            self.tabs
                .iter()
                .find(|tab| tab.id == active_id)
                .map(|tab| (tab.id, tab.url.clone(), tab.title.clone()))
        });

        if let Ok(mut history) = self.history.lock() {
            if let Some((tab_id, url, title)) = active_info {
                history.begin_visit(tab_id, &url, &title);
            } else {
                history.finish_active_visit();
            }
        }
    }

    fn touch_active_tab(&mut self, now: Instant) {
        if let Some(active_id) = self.active_tab_id {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == active_id) {
                tab.last_active = now;
            }
        }
    }

    fn active_webview(&self) -> Option<&WebView> {
        let active_id = self.active_tab_id?;
        self.tabs
            .iter()
            .find(|tab| tab.id == active_id)
            .and_then(|tab| tab.webview.as_ref())
    }

    fn hide_all_tabs(&self) {
        for tab in &self.tabs {
            if let Some(webview) = &tab.webview {
                let _ = webview.set_visible(false);
            }
        }
    }
}

pub fn verify_connectivity_with_retry(target_url: &str) -> bool {
    if is_local_or_internal_url(target_url) || is_external_app_protocol(target_url) {
        return true;
    }

    let started = Instant::now();
    for attempt in 0..OFFLINE_VERIFY_ATTEMPTS {
        if probe_url_connectivity(target_url) {
            return true;
        }
        if attempt + 1 < OFFLINE_VERIFY_ATTEMPTS {
            std::thread::sleep(Duration::from_millis(OFFLINE_VERIFY_INTERVAL_MS));
        }
    }

    let min_window = Duration::from_millis(OFFLINE_VERIFY_MIN_WINDOW_MS);
    let elapsed = started.elapsed();
    if elapsed < min_window {
        std::thread::sleep(min_window - elapsed);
        if probe_url_connectivity(target_url) {
            return true;
        }
    }

    false
}

fn probe_url_connectivity(target_url: &str) -> bool {
    let Some((host, port)) = extract_probe_host_port(target_url) else {
        return false;
    };
    let Ok(addrs) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    let timeout = Duration::from_millis(OFFLINE_CONNECT_TIMEOUT_MS);
    for addr in addrs.take(2) {
        if TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return true;
        }
    }
    false
}

fn extract_probe_host_port(url: &str) -> Option<(String, u16)> {
    let trimmed = url.trim();
    let (default_port, rest) = if let Some(r) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("HTTPS://"))
    {
        (443u16, r)
    } else if let Some(r) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("HTTP://"))
    {
        (80u16, r)
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("https://") {
            (443u16, &trimmed[8..])
        } else if lower.starts_with("http://") {
            (80u16, &trimmed[7..])
        } else {
            return None;
        }
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    if host_port.is_empty() {
        return None;
    }

    if let Some(after_open) = host_port.strip_prefix('[') {
        let (ipv6, tail) = after_open.split_once(']')?;
        if ipv6.is_empty() {
            return None;
        }
        let port = if let Some(port_str) = tail.strip_prefix(':') {
            port_str.parse::<u16>().ok()?
        } else {
            default_port
        };
        return Some((ipv6.to_string(), port));
    }

    if let Some((host, port_str)) = host_port.rsplit_once(':') {
        if let Ok(port) = port_str.parse::<u16>() {
            if !host.is_empty() {
                return Some((host.to_string(), port));
            }
        }
    }

    Some((host_port.to_string(), default_port))
}

fn build_protocol_response(
    content_type: &str,
    body: Cow<'static, [u8]>,
) -> http::Response<Cow<'static, [u8]>> {
    http::Response::builder()
        .header("Content-Type", content_type)
        .body(body)
        .unwrap_or_else(|_| http::Response::new(Cow::Borrowed(b"{}")))
}

fn is_http_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://")) && !is_internal_url(&lower)
}

#[cfg(target_os = "windows")]
fn is_offline_web_error(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> bool {
    matches!(
        status,
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
            | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
            | COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
            | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE
            | COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT
            | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
    )
}

fn fallback_title_from_url(url: &str, lang: Language) -> String {
    if is_settings_url(url) {
        return lang.settings_title().to_string();
    }
    if is_history_url(url) {
        return lang.history_title().to_string();
    }
    if is_downloads_url(url) {
        return lang.downloads_title().to_string();
    }
    if is_passwords_url(url) {
        return lang.passwords_title().to_string();
    }
    if is_offline_url(url) {
        return lang.offline_title().to_string();
    }
    if is_newtab_url(url) {
        return lang.new_tab_title().to_string();
    }

    if url.trim().to_ascii_lowercase().starts_with("file://") {
        let stripped = url
            .trim()
            .split(['?', '#'])
            .next()
            .unwrap_or(url)
            .trim_end_matches('/');
        if let Some(last) = stripped.rsplit('/').next() {
            let decoded = percent_decode_path(last);
            if !decoded.trim().is_empty() {
                return decoded;
            }
        }
    }

    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();

    if host.is_empty() {
        lang.new_tab_title().to_string()
    } else {
        host.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::{
        DOWNLOADS_INTERNAL_URL, HISTORY_INTERNAL_URL, NEWTAB_INTERNAL_URL, NEWTAB_URL,
        PASSWORDS_INTERNAL_URL, SETTINGS_INTERNAL_URL,
    };

    fn manager_with_mock_tabs(base_time: Instant) -> TabManager {
        let dir = std::env::temp_dir().join(format!("nere_tm_test_{}", std::process::id()));
        let history = Arc::new(Mutex::new(HistoryStore::open_in_memory().unwrap()));
        let downloads = Arc::new(Mutex::new(DownloadStore::load_from(dir.join("dl.json"))));
        let vault = Arc::new(Mutex::new(VaultManager::new_for_test(
            dir.join("vcfg.json"),
            dir.join("vault.nere"),
        )));
        let scripts = Arc::new(Mutex::new(UserscriptManager::load_from(
            dir.join("scripts"),
            dir.join("scripts_state.json"),
        )));
        let weather = Arc::new(Mutex::new(WeatherService::new()));
        let language = Arc::new(Mutex::new(LanguageManager::load_from(
            dir.join("prefs.json"),
        )));
        let updater = Arc::new(Mutex::new(UpdateManager::new()));
        let mut manager = TabManager::new(
            Arc::new(AdBlocker::new()),
            history,
            downloads,
            vault,
            scripts,
            weather,
            language,
            updater,
            WebContext::new(None),
            #[cfg(target_os = "windows")]
            None,
        );
        manager.tabs.push(Tab {
            id: 1,
            title: "Active Tab".to_string(),
            url: NEWTAB_URL.to_string(),
            webview: None,
            last_active: base_time,
            is_discarded: false,
            keep_awake: false,
            is_loading: false,
            zoom_level: 1.0,
            retry_url: None,
            last_attempted_url: None,
            offline_check_seq: 0,
            last_auto_retry: None,
        });
        manager.tabs.push(Tab {
            id: 2,
            title: "Idle Tab 1".to_string(),
            url: "https://rust-lang.org".to_string(),
            webview: None,
            last_active: base_time,
            is_discarded: false,
            keep_awake: false,
            is_loading: true,
            zoom_level: 1.0,
            retry_url: None,
            last_attempted_url: Some("https://rust-lang.org".to_string()),
            offline_check_seq: 0,
            last_auto_retry: None,
        });
        manager.tabs.push(Tab {
            id: 3,
            title: "YouTube Music".to_string(),
            url: "https://www.youtube.com".to_string(),
            webview: None,
            last_active: base_time,
            is_discarded: false,
            keep_awake: true,
            is_loading: false,
            zoom_level: 1.0,
            retry_url: None,
            last_attempted_url: Some("https://www.youtube.com".to_string()),
            offline_check_seq: 0,
            last_auto_retry: None,
        });
        manager.active_tab_id = Some(1);
        manager.next_tab_id = 4;
        manager
    }

    #[test]
    fn respects_keep_awake_and_clears_loading_on_discard() {
        let t0 = Instant::now();
        let timeout = Duration::from_secs(TAB_DISCARD_TIMEOUT_SECS);
        let mut manager = manager_with_mock_tabs(t0);

        assert_eq!(
            manager.discard_idle_tabs_at(t0 + Duration::from_secs(59), timeout),
            0
        );

        assert_eq!(manager.discard_idle_tabs_at(t0 + timeout, timeout), 1);
        assert!(!manager.tabs[0].is_discarded);
        assert!(manager.tabs[1].is_discarded);
        assert!(!manager.tabs[1].is_loading);
        assert!(!manager.tabs[2].is_discarded);

        assert_eq!(manager.discard_all_inactive_tabs(), 0);
        assert!(manager.toggle_keep_awake(3));
        assert_eq!(manager.discard_all_inactive_tabs(), 1);
        assert!(manager.tabs[2].is_discarded);
    }

    #[test]
    fn tracks_spa_url_and_loading_state_transitions() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        assert!(manager.update_load_state(
            3,
            true,
            "https://www.youtube.com/watch?v=abc123".to_string()
        ));
        assert!(manager.tabs[2].is_loading);
        assert_eq!(manager.tabs[2].url, "https://www.youtube.com/watch?v=abc123");

        assert!(manager.update_load_state(
            3,
            false,
            "https://www.youtube.com/watch?v=abc123".to_string()
        ));
        assert!(!manager.tabs[2].is_loading);

        assert!(manager.update_url(
            3,
            "https://www.youtube.com/watch?v=xyz789".to_string()
        ));
        assert_eq!(manager.tabs[2].url, "https://www.youtube.com/watch?v=xyz789");
    }

    #[test]
    fn toolbar_and_menu_state_expose_flags_and_internal_url_normalization() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        manager.update_url(1, NEWTAB_INTERNAL_URL.to_string());
        manager.update_url(2, SETTINGS_INTERNAL_URL.to_string());
        let state = manager.toolbar_state();

        assert_eq!(state.active_url, NEWTAB_URL);
        assert_eq!(state.tabs[1].url, SETTINGS_URL);
        assert!(state.tabs[1].is_loading);
        assert!(state.adblock_enabled);
        assert!(!state.vault_unlocked);
        assert!(state.tabs[2].keep_awake);
        assert_eq!(fallback_title_from_url(SETTINGS_URL, Language::En), "Settings");
        assert_eq!(fallback_title_from_url(HISTORY_INTERNAL_URL, Language::En), "History");
        assert_eq!(
            fallback_title_from_url(DOWNLOADS_INTERNAL_URL, Language::En),
            "Downloads"
        );
        assert_eq!(
            fallback_title_from_url(PASSWORDS_INTERNAL_URL, Language::En),
            "Password Vault"
        );
        assert_eq!(fallback_title_from_url(SETTINGS_URL, Language::Tr), "Ayarlar");
    }

    #[test]
    fn exports_session_and_computes_adjacent_tab_wrapping() {
        let t0 = Instant::now();
        let manager = manager_with_mock_tabs(t0);

        let exported = manager.export_session();
        assert_eq!(exported.active_index, 0);
        assert_eq!(exported.tabs.len(), 3);
        assert_eq!(exported.tabs[0].url, NEWTAB_URL);
        assert_eq!(exported.tabs[2].url, "https://www.youtube.com");
        assert!(exported.tabs[2].keep_awake);

        assert_eq!(manager.adjacent_tab_id(1), Some(2));
        assert_eq!(manager.adjacent_tab_id(-1), Some(3));
    }

    #[test]
    fn clamps_and_resets_per_tab_zoom_level() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        assert_eq!(manager.adjust_active_zoom(1), Some(1.1));
        assert_eq!(manager.adjust_active_zoom(1), Some(1.2));
        assert_eq!(manager.reset_active_zoom(), Some(1.0));

        for _ in 0..10 {
            manager.adjust_active_zoom(-1);
        }
        assert_eq!(manager.tabs[0].zoom_level, ZOOM_MIN);

        for _ in 0..40 {
            manager.adjust_active_zoom(1);
        }
        assert_eq!(manager.tabs[0].zoom_level, ZOOM_MAX);
    }

    #[test]
    fn reorders_tabs_preserving_active_tab_and_clamping() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);
        manager.active_tab_id = Some(2);

        // Move tab 3 to index 0: [3, 1, 2]
        assert!(manager.reorder_tab(3, 0));
        let ids: Vec<u64> = manager.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![3, 1, 2]);
        assert_eq!(manager.active_tab_id, Some(2));

        // Move tab 3 to out-of-bounds index 99 -> clamped to end: [1, 2, 3]
        assert!(manager.reorder_tab(3, 99));
        let ids: Vec<u64> = manager.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
        assert_eq!(manager.active_tab_id, Some(2));

        // Moving to same index returns false.
        assert!(!manager.reorder_tab(2, 1));
    }

    #[test]
    fn formats_file_pdf_titles_and_tracks_offline_retry_url() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        assert_eq!(
            fallback_title_from_url(
                "file:///C:/Users/musab/%C3%96rnek%20Belge.pdf",
                Language::En
            ),
            "Örnek Belge.pdf"
        );
        assert_eq!(
            fallback_title_from_url(crate::ipc::OFFLINE_URL, Language::En),
            "Offline"
        );
        assert_eq!(
            fallback_title_from_url(crate::ipc::OFFLINE_URL, Language::Tr),
            "Çevrimdışı"
        );

        assert!(manager.show_offline_for_tab(2, "https://example.com/news".to_string()));
        assert_eq!(manager.tabs[1].url, crate::ipc::OFFLINE_URL);
        assert_eq!(
            manager.tabs[1].retry_url.as_deref(),
            Some("https://example.com/news")
        );
        assert!(!manager.tabs[1].is_loading);
    }

    #[test]
    fn offline_check_skips_local_and_external_protocols_and_drops_stale_results() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        // Local/internal and external app protocols must never enter offline check.
        assert!(manager.begin_offline_check(1, "nere://newtab".to_string()).is_none());
        assert!(manager.begin_offline_check(1, "file:///C:/doc.pdf".to_string()).is_none());
        assert!(manager.begin_offline_check(1, "about:blank".to_string()).is_none());
        assert!(manager.begin_offline_check(1, "data:text/html,hi".to_string()).is_none());
        assert!(manager.begin_offline_check(2, "zoommtg://zoom.us/join?confno=1".to_string()).is_none());
        assert!(manager.begin_offline_check(2, "mailto:test@example.com".to_string()).is_none());

        // Real HTTP(S) failure schedules a check with a monotonic seq.
        let (seq, target) = manager
            .begin_offline_check(2, "https://rust-lang.org".to_string())
            .expect("http url should schedule offline verification");
        assert_eq!(target, "https://rust-lang.org");

        // If the page finishes loading before the background check returns, stale result is ignored.
        manager.update_load_state(2, false, "https://rust-lang.org".to_string());
        assert!(!manager.handle_offline_check_result(2, seq, target.clone(), false));
        assert_eq!(manager.tabs[1].url, "https://rust-lang.org");

        // Fresh check returning is_online=true performs at most one auto-retry, not offline page.
        let (seq2, target2) = manager
            .begin_offline_check(2, "https://rust-lang.org".to_string())
            .unwrap();
        assert!(manager.handle_offline_check_result(2, seq2, target2.clone(), true));
        assert_eq!(manager.tabs[1].url, "https://rust-lang.org");
        assert!(manager.tabs[1].last_auto_retry.is_some());

        // Fresh check returning is_online=false transitions to nere://offline.
        let (seq3, target3) = manager
            .begin_offline_check(2, "https://rust-lang.org".to_string())
            .unwrap();
        assert!(manager.handle_offline_check_result(2, seq3, target3, false));
        assert_eq!(manager.tabs[1].url, crate::ipc::OFFLINE_URL);
    }

    #[test]
    fn parses_probe_host_and_port_for_connectivity_checks() {
        assert_eq!(
            extract_probe_host_port("https://www.google.com/search?q=rust"),
            Some(("www.google.com".to_string(), 443))
        );
        assert_eq!(
            extract_probe_host_port("http://example.com:8080/path"),
            Some(("example.com".to_string(), 8080))
        );
        assert_eq!(
            extract_probe_host_port("http://[::1]:3000/test"),
            Some(("::1".to_string(), 3000))
        );
        assert_eq!(extract_probe_host_port("file:///C:/test.pdf"), None);
        assert_eq!(extract_probe_host_port("zoommtg://zoom.us/join"), None);
    }

    #[test]
    fn formats_window_title_based_on_preference_and_tab_status() {
        let t0 = Instant::now();
        let mut manager = manager_with_mock_tabs(t0);

        // Default off -> always "Nere".
        assert_eq!(manager.format_window_title(), "Nere");

        // Enable window title option.
        manager.language.lock().unwrap().set_show_tab_title_in_window(true);
        assert_eq!(manager.format_window_title(), "Active Tab — Nere");

        // Switch active tab to loading tab 2.
        manager.active_tab_id = Some(2);
        assert_eq!(manager.format_window_title(), "Idle Tab 1 (Loading...) — Nere");

        // Switch active tab to pinned tab 3.
        manager.active_tab_id = Some(3);
        assert_eq!(manager.format_window_title(), "\u{1F4CC} YouTube Music — Nere");

        // Disable again -> back to "Nere".
        manager.language.lock().unwrap().set_show_tab_title_in_window(false);
        assert_eq!(manager.format_window_title(), "Nere");
    }
}
