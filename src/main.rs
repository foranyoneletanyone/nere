#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adblock;
mod downloads;
mod history;
mod i18n;
mod ipc;
mod session;
mod single_instance;
mod suggestions;
mod tab_manager;
mod updater;
mod userscripts;
mod vault;
mod weather;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use tao::{
    dpi::{LogicalSize, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    window::{Fullscreen, Icon, Theme as WindowTheme, Window, WindowBuilder},
};
#[cfg(target_os = "windows")]
use webview2_com::{
    AcceleratorKeyPressedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    },
};
#[cfg(target_os = "windows")]
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_MENU, VK_SHIFT},
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            HWND_TOP, SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
        },
    },
};
#[cfg(target_os = "windows")]
use windows_core::{HSTRING, PCWSTR, w};
#[cfg(target_os = "windows")]
use wry::{Theme as WebViewTheme, WebViewBuilderExtWindows, WebViewExtWindows};
use wry::{
    PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
    dpi::{PhysicalPosition, PhysicalSize as WryPhysicalSize},
};

use crate::{
    adblock::AdBlocker,
    downloads::{DownloadStore, show_in_folder},
    history::{HistoryStore, extract_domain},
    i18n::{Language, LanguageManager, TabLayout},
    ipc::{
        DEFAULT_HOME_URL, IpcCommand, build_context_menu_script,
        build_save_password_prompt_script, build_sidebar_expanded_script,
        build_sync_sidebar_script, build_sync_toolbar_script, is_external_app_protocol,
        parse_ipc_message, resolve_cli_arg_to_url, resolve_navigation_target,
    },
    suggestions::{
        SuggestionItem, SuggestionsPopupState, build_suggestions_script, collect_suggestions,
    },
    tab_manager::{TabManager, verify_connectivity_with_retry},
    updater::{
        CURRENT_VERSION, UpdateInfo, UpdateManager, check_latest_release,
        download_and_replace_executable,
    },
    userscripts::{UserscriptManager, open_scripts_folder},
    vault::VaultManager,
    weather::WeatherService,
};

const WINDOW_TITLE: &str = "Nere";
const INITIAL_WINDOW_WIDTH: f64 = 1280.0;
const INITIAL_WINDOW_HEIGHT: f64 = 800.0;
const TOOLBAR_HEIGHT_LOGICAL: f64 = 42.0;
const SIDEBAR_COLLAPSED_WIDTH_LOGICAL: f64 = 48.0;
const SIDEBAR_EXPANDED_WIDTH_LOGICAL: f64 = 230.0;
const MENU_WIDTH_LOGICAL: f64 = 212.0;
const MENU_HEIGHT_LOGICAL: f64 = 112.0;
const SAVE_PROMPT_WIDTH_LOGICAL: f64 = 336.0;
const SAVE_PROMPT_HEIGHT_LOGICAL: f64 = 104.0;
const SUGGEST_ROW_HEIGHT_LOGICAL: f64 = 38.0;
const SUGGEST_PADDING_LOGICAL: f64 = 10.0;
const IDLE_CHECK_INTERVAL_SECS: u64 = 15;
const TOOLBAR_HTML: &str = include_str!("../assets/toolbar.html");
const SIDEBAR_HTML: &str = include_str!("../assets/sidebar.html");
const CONTEXT_MENU_HTML: &str = include_str!("../assets/context_menu.html");
const SUGGESTIONS_HTML: &str = include_str!("../assets/suggestions.html");
const SAVE_PROMPT_HTML: &str = include_str!("../assets/save_password_prompt.html");
const WINDOW_ICON_RGBA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/window_icon.rgba"));
const TOOLBAR_BG_COLOR: (u8, u8, u8, u8) = (0x18, 0x18, 0x1b, 0xff);
const SIDEBAR_BG_COLOR: (u8, u8, u8, u8) = (0x14, 0x14, 0x18, 0xff);
const POPUP_BG_COLOR: (u8, u8, u8, u8) = (0x1c, 0x1c, 0x22, 0xff);

#[derive(Debug, Clone, Copy)]
pub enum ShortcutAction {
    NewTabFocusUrl,
    CloseActiveTab,
    FocusAddressBar,
    ReloadActiveTab,
    NextTab,
    PrevTab,
    OpenHistory,
    OpenDownloads,
    OpenPasswords,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    ToggleFullscreen,
}

#[derive(Debug, Clone)]
struct PendingCredential {
    origin: String,
    domain: String,
    username: String,
    password: String,
}

#[derive(Debug)]
pub enum AppEvent {
    Ipc(IpcCommand),
    Shortcut(ShortcutAction),
    ToolbarReady,
    SidebarReady,
    CheckIdleTabs,
    SetFullscreen {
        enabled: bool,
    },
    SetLanguage {
        lang: String,
    },
    SetTabLayout {
        mode: String,
    },
    SetShowTabTitleInWindow {
        enabled: bool,
    },
    TabTitleChanged {
        tab_id: u64,
        title: String,
    },
    TabUrlChanged {
        tab_id: u64,
        url: String,
    },
    TabLoadStateChanged {
        tab_id: u64,
        is_loading: bool,
        url: String,
    },
    TabNavigationFailed {
        tab_id: u64,
        failed_url: String,
    },
    OfflineCheckResult {
        tab_id: u64,
        seq: u64,
        target_url: String,
        is_online: bool,
    },
    LaunchExternalProtocol {
        url: String,
    },
    ExternalOpen {
        urls: Vec<String>,
    },
    TabZoom {
        tab_id: u64,
        delta: i32,
    },
    OpenInNewTab {
        url: String,
    },
    ToggleAdblock,
    OpenPasswords,
    PromptSavePassword {
        origin: String,
        username: String,
        password: String,
    },
    SuggestionsReady {
        request_id: u64,
        items: Vec<SuggestionItem>,
    },
    DownloadStarted {
        url: String,
        file_name: String,
        target_path: String,
    },
    DownloadCompleted {
        url: String,
        target_path: Option<PathBuf>,
        success: bool,
    },
    DeleteHistoryItem {
        tab_id: u64,
        id: i64,
    },
    ExportHistory {
        tab_id: u64,
        format: String,
    },
    ShowInFolder {
        path: String,
    },
    VaultCreate {
        master_password: String,
    },
    VaultUnlock {
        master_password: String,
    },
    VaultLock,
    VaultSaveEntry {
        id: Option<u64>,
        site_url: String,
        username: String,
        password: String,
    },
    VaultDeleteEntry {
        id: u64,
    },
    VaultSetPath {
        path: String,
    },
    ToggleUserscript {
        file_name: String,
        enabled: bool,
    },
    ReloadUserscripts,
    OpenScriptsDir,
    CheckForUpdates {
        manual: bool,
    },
    UpdateCheckFinished {
        manual: bool,
        result: Result<Option<UpdateInfo>, String>,
    },
    InstallUpdate,
    UpdateInstallFinished {
        result: Result<PathBuf, String>,
    },
}

struct SuggestionsUiState {
    request_id: u64,
    items: Vec<SuggestionItem>,
    selected_index: i32,
    anchor_x: f64,
    anchor_width: f64,
    visible: bool,
}

impl SuggestionsUiState {
    fn new() -> Self {
        Self {
            request_id: 0,
            items: Vec::new(),
            selected_index: -1,
            anchor_x: 96.0,
            anchor_width: 360.0,
            visible: false,
        }
    }

    fn hide(&mut self, webview: &WebView) {
        self.request_id = self.request_id.wrapping_add(1);
        self.items.clear();
        self.selected_index = -1;
        if self.visible {
            self.visible = false;
            let _ = webview.set_visible(false);
        }
    }
}

fn toolbar_height_physical(scale_factor: f64) -> u32 {
    (TOOLBAR_HEIGHT_LOGICAL * scale_factor).round() as u32
}

fn sidebar_width_physical(scale_factor: f64, expanded: bool) -> u32 {
    let logical = if expanded {
        SIDEBAR_EXPANDED_WIDTH_LOGICAL
    } else {
        SIDEBAR_COLLAPSED_WIDTH_LOGICAL
    };
    (logical * scale_factor).round() as u32
}

fn compute_toolbar_bounds(inner_size: PhysicalSize<u32>, scale_factor: f64) -> Rect {
    let toolbar_height = toolbar_height_physical(scale_factor).min(inner_size.height);

    Rect {
        position: PhysicalPosition::new(0, 0).into(),
        size: WryPhysicalSize::new(inner_size.width, toolbar_height).into(),
    }
}

fn compute_sidebar_bounds(
    inner_size: PhysicalSize<u32>,
    scale_factor: f64,
    expanded: bool,
) -> Rect {
    let toolbar_height = toolbar_height_physical(scale_factor);
    let content_height = inner_size.height.saturating_sub(toolbar_height);
    let width = sidebar_width_physical(scale_factor, expanded).min(inner_size.width);

    Rect {
        position: PhysicalPosition::new(0, toolbar_height as i32).into(),
        size: WryPhysicalSize::new(width, content_height).into(),
    }
}

fn compute_content_bounds(
    inner_size: PhysicalSize<u32>,
    scale_factor: f64,
    tab_layout: TabLayout,
) -> Rect {
    let toolbar_height = toolbar_height_physical(scale_factor);
    let content_height = inner_size.height.saturating_sub(toolbar_height);
    let left_offset = match tab_layout {
        TabLayout::Horizontal => 0,
        TabLayout::Vertical => sidebar_width_physical(scale_factor, false).min(inner_size.width),
    };
    let content_width = inner_size.width.saturating_sub(left_offset);

    Rect {
        position: PhysicalPosition::new(left_offset as i32, toolbar_height as i32).into(),
        size: WryPhysicalSize::new(content_width, content_height).into(),
    }
}

fn compute_fullscreen_bounds(inner_size: PhysicalSize<u32>) -> Rect {
    Rect {
        position: PhysicalPosition::new(0, 0).into(),
        size: WryPhysicalSize::new(inner_size.width, inner_size.height).into(),
    }
}

fn compute_active_content_bounds(
    inner_size: PhysicalSize<u32>,
    scale_factor: f64,
    is_fullscreen: bool,
    tab_layout: TabLayout,
) -> Rect {
    if is_fullscreen {
        compute_fullscreen_bounds(inner_size)
    } else {
        compute_content_bounds(inner_size, scale_factor, tab_layout)
    }
}

fn compute_context_menu_bounds(
    inner_size: PhysicalSize<u32>,
    scale_factor: f64,
    click_x_logical: f64,
    click_y_logical: Option<f64>,
) -> Rect {
    let width_phys = (MENU_WIDTH_LOGICAL * scale_factor).round() as u32;
    let height_phys = (MENU_HEIGHT_LOGICAL * scale_factor).round() as u32;
    let toolbar_phys = toolbar_height_physical(scale_factor) as i32;
    let margin_phys = (8.0 * scale_factor).round() as i32;

    let desired_x = (click_x_logical * scale_factor).round() as i32;
    let max_x = (inner_size.width as i32 - width_phys as i32 - margin_phys).max(margin_phys);
    let clamped_x = desired_x.clamp(margin_phys, max_x);

    let y_phys = match click_y_logical {
        Some(y_in_sidebar) => {
            let desired_y =
                ((TOOLBAR_HEIGHT_LOGICAL + y_in_sidebar) * scale_factor).round() as i32;
            let max_y =
                (inner_size.height as i32 - height_phys as i32 - margin_phys).max(toolbar_phys);
            desired_y.clamp(toolbar_phys, max_y)
        }
        None => toolbar_phys,
    };

    Rect {
        position: PhysicalPosition::new(clamped_x, y_phys).into(),
        size: WryPhysicalSize::new(width_phys, height_phys).into(),
    }
}

fn compute_suggestions_bounds(
    inner_size: PhysicalSize<u32>,
    scale_factor: f64,
    anchor_x_logical: f64,
    anchor_width_logical: f64,
    item_count: usize,
) -> Rect {
    let width_logical = anchor_width_logical.max(240.0);
    let height_logical =
        (item_count.clamp(1, 3) as f64) * SUGGEST_ROW_HEIGHT_LOGICAL + SUGGEST_PADDING_LOGICAL;

    let width_phys = (width_logical * scale_factor)
        .round()
        .min((inner_size.width as f64 - 16.0).max(120.0)) as u32;
    let height_phys = (height_logical * scale_factor).round() as u32;
    let y_phys = toolbar_height_physical(scale_factor) as i32;
    let margin_phys = (8.0 * scale_factor).round() as i32;

    let desired_x = (anchor_x_logical * scale_factor).round() as i32;
    let max_x = (inner_size.width as i32 - width_phys as i32 - margin_phys).max(margin_phys);
    let clamped_x = desired_x.clamp(margin_phys, max_x);

    Rect {
        position: PhysicalPosition::new(clamped_x, y_phys).into(),
        size: WryPhysicalSize::new(width_phys, height_phys).into(),
    }
}

fn compute_save_prompt_bounds(inner_size: PhysicalSize<u32>, scale_factor: f64) -> Rect {
    let width_phys = (SAVE_PROMPT_WIDTH_LOGICAL * scale_factor).round() as u32;
    let height_phys = (SAVE_PROMPT_HEIGHT_LOGICAL * scale_factor).round() as u32;
    let margin_phys = (12.0 * scale_factor).round() as i32;
    let y_phys = toolbar_height_physical(scale_factor) as i32 + (8.0 * scale_factor).round() as i32;
    let x_phys = (inner_size.width as i32 - width_phys as i32 - margin_phys).max(margin_phys);

    Rect {
        position: PhysicalPosition::new(x_phys, y_phys).into(),
        size: WryPhysicalSize::new(width_phys, height_phys).into(),
    }
}

#[cfg(target_os = "windows")]
fn bring_webview_to_top(webview: &WebView) {
    let controller = webview.controller();
    let mut hwnd = HWND::default();
    if unsafe { controller.ParentWindow(&mut hwnd) }.is_ok() && !hwnd.is_invalid() {
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    }
}

#[cfg(not(target_os = "windows"))]
fn bring_webview_to_top(_webview: &WebView) {}

#[cfg(target_os = "windows")]
pub fn attach_shortcut_handler(webview: &WebView, proxy: EventLoopProxy<AppEvent>) {
    let controller = webview.controller();
    let mut token = 0i64;

    let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
        let Some(args) = args else {
            return Ok(());
        };

        let (kind, vk) = unsafe {
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            let mut vk = 0u32;
            args.KeyEventKind(&mut kind)?;
            args.VirtualKey(&mut vk)?;
            (kind, vk)
        };

        if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
            && kind != COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
        {
            return Ok(());
        }

        let (ctrl, shift, alt) = unsafe {
            (
                GetKeyState(VK_CONTROL.0 as i32) < 0,
                GetKeyState(VK_SHIFT.0 as i32) < 0,
                GetKeyState(VK_MENU.0 as i32) < 0,
            )
        };

        let action = match (ctrl, alt, shift, vk) {
            (true, false, false, 0x54) => Some(ShortcutAction::NewTabFocusUrl), // Ctrl+T
            (true, false, false, 0x57) => Some(ShortcutAction::CloseActiveTab), // Ctrl+W
            (true, false, false, 0x4C) => Some(ShortcutAction::FocusAddressBar), // Ctrl+L
            (true, false, false, 0x52) => Some(ShortcutAction::ReloadActiveTab), // Ctrl+R
            (false, false, false, 0x74) => Some(ShortcutAction::ReloadActiveTab), // F5
            (true, false, false, 0x09) => Some(ShortcutAction::NextTab),        // Ctrl+Tab
            (true, false, true, 0x09) => Some(ShortcutAction::PrevTab),         // Ctrl+Shift+Tab
            (true, false, false, 0x48) => Some(ShortcutAction::OpenHistory),    // Ctrl+H
            (true, false, false, 0x4A) => Some(ShortcutAction::OpenDownloads),  // Ctrl+J
            (true, false, true, 0x50) => Some(ShortcutAction::OpenPasswords),   // Ctrl+Shift+P
            (true, false, false, 0x30) | (true, false, false, 0x60) => {
                Some(ShortcutAction::ZoomReset) // Ctrl+0 / Ctrl+Num0
            }
            (true, false, false, 0xBB) | (true, false, false, 0x6B) => Some(ShortcutAction::ZoomIn), // Ctrl+= / Ctrl+Num+
            (true, false, false, 0xBD) | (true, false, false, 0x6D) => {
                Some(ShortcutAction::ZoomOut) // Ctrl+- / Ctrl+Num-
            }
            (false, false, false, 0x7A) => Some(ShortcutAction::ToggleFullscreen), // F11
            _ => None,
        };

        if let Some(shortcut) = action {
            let _ = unsafe { args.SetHandled(true) };
            let _ = proxy.send_event(AppEvent::Shortcut(shortcut));
        }

        Ok(())
    }));

    let _ = unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) };
}

#[cfg(not(target_os = "windows"))]
pub fn attach_shortcut_handler(_webview: &WebView, _proxy: EventLoopProxy<AppEvent>) {}

fn focus_address_bar(toolbar_webview: &WebView) {
    let _ = toolbar_webview.focus();
    let _ = toolbar_webview.evaluate_script("window.focusUrlBar && window.focusUrlBar();");
}

fn launch_external_protocol(url: &str) {
    let trimmed = url.trim();
    if !is_external_app_protocol(trimmed) {
        return;
    }

    let uri = trimmed.to_string();
    std::thread::spawn(move || {
        #[cfg(target_os = "windows")]
        {
            let uri_h = HSTRING::from(&uri);
            unsafe {
                let _ = ShellExecuteW(
                    None,
                    w!("open"),
                    &uri_h,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    SW_SHOWNORMAL,
                );
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = uri;
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn sync_chrome(
    window: &Window,
    toolbar_webview: &WebView,
    sidebar_webview: &WebView,
    tab_manager: &TabManager,
    tab_layout: TabLayout,
    sidebar_expanded: bool,
    is_fullscreen: bool,
) {
    let state = tab_manager.toolbar_state();
    if let Ok(script) = build_sync_toolbar_script(&state) {
        let _ = toolbar_webview.evaluate_script(&script);
    }
    if let Ok(script) = build_sync_sidebar_script(&state) {
        let _ = sidebar_webview.evaluate_script(&script);
    }
    if tab_layout == TabLayout::Vertical && sidebar_expanded && !is_fullscreen {
        bring_webview_to_top(sidebar_webview);
    }
    window.set_title(&tab_manager.format_window_title());
}

fn sync_suggestions_popup(
    window: &Window,
    suggestions_webview: &WebView,
    state: &mut SuggestionsUiState,
) {
    if state.items.is_empty() {
        if state.visible {
            state.visible = false;
            let _ = suggestions_webview.set_visible(false);
        }
        return;
    }

    let popup_state = SuggestionsPopupState {
        items: state.items.clone(),
        selected_index: state.selected_index,
    };
    if let Ok(script) = build_suggestions_script(&popup_state) {
        let _ = suggestions_webview.evaluate_script(&script);
    }

    let bounds = compute_suggestions_bounds(
        window.inner_size(),
        window.scale_factor(),
        state.anchor_x,
        state.anchor_width,
        state.items.len(),
    );
    let _ = suggestions_webview.set_bounds(bounds);
    let _ = suggestions_webview.set_visible(true);
    bring_webview_to_top(suggestions_webview);
    state.visible = true;
}

fn main() -> wry::Result<()> {
    let startup_urls: Vec<String> = std::env::args()
        .skip(1)
        .filter_map(|arg| resolve_cli_arg_to_url(&arg))
        .collect();

    if single_instance::try_forward_to_existing(&startup_urls) {
        return Ok(());
    }

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let mut single_instance_guard = single_instance::start_listener(proxy.clone());

    let window_icon = Icon::from_rgba(WINDOW_ICON_RGBA.to_vec(), 64, 64).ok();

    let window = WindowBuilder::new()
        .with_title(WINDOW_TITLE)
        .with_theme(Some(WindowTheme::Dark))
        .with_window_icon(window_icon)
        .with_inner_size(LogicalSize::new(INITIAL_WINDOW_WIDTH, INITIAL_WINDOW_HEIGHT))
        .build(&event_loop)
        .expect("Failed to create main window");

    let language = Arc::new(Mutex::new(LanguageManager::load_default()));
    let mut tab_layout = language
        .lock()
        .map(|l| l.tab_layout())
        .unwrap_or(TabLayout::Horizontal);
    let mut sidebar_expanded = false;
    let mut is_fullscreen = false;

    let initial_size = window.inner_size();
    let initial_scale = window.scale_factor();
    let toolbar_bounds = compute_toolbar_bounds(initial_size, initial_scale);
    let initial_sidebar_bounds = compute_sidebar_bounds(initial_size, initial_scale, false);
    let content_bounds = compute_content_bounds(initial_size, initial_scale, tab_layout);
    let initial_menu_bounds = compute_context_menu_bounds(initial_size, initial_scale, 8.0, None);
    let initial_suggest_bounds =
        compute_suggestions_bounds(initial_size, initial_scale, 96.0, 360.0, 1);
    let initial_save_prompt_bounds = compute_save_prompt_bounds(initial_size, initial_scale);

    let mut web_context = WebContext::new(None);
    let ipc_proxy = proxy.clone();
    let ready_proxy = proxy.clone();

    let mut toolbar_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(TOOLBAR_HTML)
        .with_background_color(TOOLBAR_BG_COLOR)
        .with_bounds(toolbar_bounds)
        .with_ipc_handler(move |request| {
            if let Ok(command) = parse_ipc_message(request.body()) {
                let _ = ipc_proxy.send_event(AppEvent::Ipc(command));
            }
        })
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = ready_proxy.send_event(AppEvent::ToolbarReady);
            }
        });

    #[cfg(target_os = "windows")]
    {
        toolbar_builder = toolbar_builder.with_theme(WebViewTheme::Dark);
    }

    let toolbar_webview = toolbar_builder.build_as_child(&window)?;
    attach_shortcut_handler(&toolbar_webview, proxy.clone());

    #[cfg(target_os = "windows")]
    let shared_env = Some(toolbar_webview.environment());

    let sidebar_ipc_proxy = proxy.clone();
    let sidebar_ready_proxy = proxy.clone();
    let mut sidebar_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(SIDEBAR_HTML)
        .with_background_color(SIDEBAR_BG_COLOR)
        .with_bounds(initial_sidebar_bounds)
        .with_ipc_handler(move |request| {
            if let Ok(command) = parse_ipc_message(request.body()) {
                let _ = sidebar_ipc_proxy.send_event(AppEvent::Ipc(command));
            }
        })
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Finished) {
                let _ = sidebar_ready_proxy.send_event(AppEvent::SidebarReady);
            }
        });

    #[cfg(target_os = "windows")]
    {
        sidebar_builder = sidebar_builder.with_theme(WebViewTheme::Dark);
        if let Some(env) = &shared_env {
            sidebar_builder = sidebar_builder.with_environment(env.clone());
        }
    }

    let sidebar_webview = sidebar_builder.build_as_child(&window)?;
    attach_shortcut_handler(&sidebar_webview, proxy.clone());
    let _ = sidebar_webview.set_visible(tab_layout == TabLayout::Vertical);

    let menu_ipc_proxy = proxy.clone();
    let mut menu_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(CONTEXT_MENU_HTML)
        .with_background_color(POPUP_BG_COLOR)
        .with_bounds(initial_menu_bounds)
        .with_ipc_handler(move |request| {
            if let Ok(command) = parse_ipc_message(request.body()) {
                let _ = menu_ipc_proxy.send_event(AppEvent::Ipc(command));
            }
        });

    #[cfg(target_os = "windows")]
    {
        menu_builder = menu_builder.with_theme(WebViewTheme::Dark);
        if let Some(env) = &shared_env {
            menu_builder = menu_builder.with_environment(env.clone());
        }
    }

    let context_menu_webview = menu_builder.build_as_child(&window)?;
    let _ = context_menu_webview.set_visible(false);

    let suggest_ipc_proxy = proxy.clone();
    let mut suggest_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(SUGGESTIONS_HTML)
        .with_background_color(POPUP_BG_COLOR)
        .with_bounds(initial_suggest_bounds)
        .with_ipc_handler(move |request| {
            if let Ok(command) = parse_ipc_message(request.body()) {
                let _ = suggest_ipc_proxy.send_event(AppEvent::Ipc(command));
            }
        });

    #[cfg(target_os = "windows")]
    {
        suggest_builder = suggest_builder.with_theme(WebViewTheme::Dark);
        if let Some(env) = &shared_env {
            suggest_builder = suggest_builder.with_environment(env.clone());
        }
    }

    let suggestions_webview = suggest_builder.build_as_child(&window)?;
    let _ = suggestions_webview.set_visible(false);
    let mut suggestions_state = SuggestionsUiState::new();

    let save_prompt_ipc_proxy = proxy.clone();
    let mut save_prompt_builder = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(SAVE_PROMPT_HTML)
        .with_background_color(POPUP_BG_COLOR)
        .with_bounds(initial_save_prompt_bounds)
        .with_ipc_handler(move |request| {
            if let Ok(command) = parse_ipc_message(request.body()) {
                let _ = save_prompt_ipc_proxy.send_event(AppEvent::Ipc(command));
            }
        });

    #[cfg(target_os = "windows")]
    {
        save_prompt_builder = save_prompt_builder.with_theme(WebViewTheme::Dark);
        if let Some(env) = &shared_env {
            save_prompt_builder = save_prompt_builder.with_environment(env.clone());
        }
    }

    let save_prompt_webview = save_prompt_builder.build_as_child(&window)?;
    let _ = save_prompt_webview.set_visible(false);
    let mut pending_prompt_cred: Option<PendingCredential> = None;
    let mut deferred_save_cred: Option<PendingCredential> = None;

    let adblocker = Arc::new(AdBlocker::new());
    let history_store = HistoryStore::open_default()
        .or_else(|_| HistoryStore::open_in_memory())
        .expect("Failed to initialize history store");
    let history = Arc::new(Mutex::new(history_store));
    let downloads = Arc::new(Mutex::new(DownloadStore::load_default()));
    let vault = Arc::new(Mutex::new(VaultManager::load_default()));
    let userscripts = Arc::new(Mutex::new(UserscriptManager::load_default()));
    let weather = Arc::new(Mutex::new(WeatherService::new()));
    let updater = Arc::new(Mutex::new(UpdateManager::new()));

    let mut tab_manager = TabManager::new(
        Arc::clone(&adblocker),
        Arc::clone(&history),
        Arc::clone(&downloads),
        Arc::clone(&vault),
        Arc::clone(&userscripts),
        Arc::clone(&weather),
        Arc::clone(&language),
        Arc::clone(&updater),
        web_context,
        #[cfg(target_os = "windows")]
        shared_env,
    );

    if let Some(saved_session) = session::load_session() {
        tab_manager.restore_session(
            saved_session,
            &startup_urls,
            &window,
            content_bounds,
            proxy.clone(),
        )?;
    } else if !startup_urls.is_empty() {
        tab_manager.restore_session(
            session::SessionData {
                active_index: 0,
                tabs: Vec::new(),
            },
            &startup_urls,
            &window,
            content_bounds,
            proxy.clone(),
        )?;
    } else {
        tab_manager.create_tab(&window, DEFAULT_HOME_URL, content_bounds, proxy.clone())?;
    }
    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);

    let timer_proxy = proxy.clone();
    std::thread::spawn(move || {
        let interval = Duration::from_secs(IDLE_CHECK_INTERVAL_SECS);
        loop {
            std::thread::sleep(interval);
            if timer_proxy.send_event(AppEvent::CheckIdleTabs).is_err() {
                break;
            }
        }
    });

    // Silent background update check on startup (never blocks main thread or UI).
    let startup_update_proxy = proxy.clone();
    let startup_update_lang = language
        .lock()
        .map(|l| l.current())
        .unwrap_or(Language::En);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let result = check_latest_release(CURRENT_VERSION, startup_update_lang);
        let _ = startup_update_proxy.send_event(AppEvent::UpdateCheckFinished {
            manual: false,
            result,
        });
    });

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::UserEvent(app_event) => match app_event {
                AppEvent::ToolbarReady | AppEvent::SidebarReady => {
                    sync_chrome(
                        &window,
                        &toolbar_webview,
                        &sidebar_webview,
                        &tab_manager,
                        tab_layout,
                        sidebar_expanded,
                        is_fullscreen,
                    );
                }
                AppEvent::CheckIdleTabs => {
                    if tab_manager.discard_idle_tabs() > 0 {
                        sync_chrome(
                            &window,
                            &toolbar_webview,
                            &sidebar_webview,
                            &tab_manager,
                            tab_layout,
                            sidebar_expanded,
                            is_fullscreen,
                        );
                    }
                }
                AppEvent::SetFullscreen { enabled } => {
                    if is_fullscreen != enabled {
                        is_fullscreen = enabled;
                        if enabled {
                            let _ = context_menu_webview.set_visible(false);
                            suggestions_state.hide(&suggestions_webview);
                            pending_prompt_cred = None;
                            let _ = save_prompt_webview.set_visible(false);
                            sidebar_expanded = false;
                            let _ = sidebar_webview
                                .evaluate_script(&build_sidebar_expanded_script(false));
                            let _ = sidebar_webview.set_visible(false);
                            let _ = toolbar_webview.set_visible(false);
                            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                            tab_manager.resize_all(compute_fullscreen_bounds(window.inner_size()));
                        } else {
                            window.set_fullscreen(None);
                            let size = window.inner_size();
                            let scale = window.scale_factor();
                            let _ =
                                toolbar_webview.set_bounds(compute_toolbar_bounds(size, scale));
                            let _ = toolbar_webview.set_visible(true);
                            sidebar_expanded = false;
                            let _ = sidebar_webview
                                .set_bounds(compute_sidebar_bounds(size, scale, false));
                            let _ =
                                sidebar_webview.set_visible(tab_layout == TabLayout::Vertical);
                            tab_manager.resize_all(compute_content_bounds(size, scale, tab_layout));
                        }
                    } else if enabled {
                        tab_manager.resize_all(compute_fullscreen_bounds(window.inner_size()));
                    }
                }
                AppEvent::SetLanguage { lang } => {
                    let parsed = Language::from_code(&lang);
                    if let Ok(mut mgr) = language.lock() {
                        mgr.set_language(parsed);
                    }
                    tab_manager.apply_language_update(parsed);
                    sync_chrome(
                        &window,
                        &toolbar_webview,
                        &sidebar_webview,
                        &tab_manager,
                        tab_layout,
                        sidebar_expanded,
                        is_fullscreen,
                    );
                }
                AppEvent::SetTabLayout { mode } => {
                    let next_layout = TabLayout::from_mode(&mode);
                    if let Ok(mut mgr) = language.lock() {
                        mgr.set_tab_layout(next_layout);
                    }
                    tab_layout = next_layout;
                    sidebar_expanded = false;
                    let _ = context_menu_webview.set_visible(false);
                    suggestions_state.hide(&suggestions_webview);
                    let _ =
                        sidebar_webview.evaluate_script(&build_sidebar_expanded_script(false));
                    if !is_fullscreen {
                        let size = window.inner_size();
                        let scale = window.scale_factor();
                        let _ = sidebar_webview
                            .set_bounds(compute_sidebar_bounds(size, scale, false));
                        let _ = sidebar_webview.set_visible(tab_layout == TabLayout::Vertical);
                        tab_manager.resize_all(compute_content_bounds(size, scale, tab_layout));
                    }
                    sync_chrome(
                        &window,
                        &toolbar_webview,
                        &sidebar_webview,
                        &tab_manager,
                        tab_layout,
                        sidebar_expanded,
                        is_fullscreen,
                    );
                }
                AppEvent::SetShowTabTitleInWindow { enabled } => {
                    if let Ok(mut mgr) = language.lock() {
                        mgr.set_show_tab_title_in_window(enabled);
                    }
                    window.set_title(&tab_manager.format_window_title());
                }
                AppEvent::TabTitleChanged { tab_id, title } => {
                    if tab_manager.update_title(tab_id, title) {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::TabUrlChanged { tab_id, url } => {
                    if tab_manager.update_url(tab_id, url) {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::TabLoadStateChanged {
                    tab_id,
                    is_loading,
                    url,
                } => {
                    if tab_manager.update_load_state(tab_id, is_loading, url) {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::TabNavigationFailed { tab_id, failed_url } => {
                    if let Some((seq, target_url)) =
                        tab_manager.begin_offline_check(tab_id, failed_url)
                    {
                        let check_proxy = proxy.clone();
                        std::thread::spawn(move || {
                            let is_online = verify_connectivity_with_retry(&target_url);
                            let _ = check_proxy.send_event(AppEvent::OfflineCheckResult {
                                tab_id,
                                seq,
                                target_url,
                                is_online,
                            });
                        });
                    }
                }
                AppEvent::OfflineCheckResult {
                    tab_id,
                    seq,
                    target_url,
                    is_online,
                } => {
                    if tab_manager.handle_offline_check_result(tab_id, seq, target_url, is_online) {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::LaunchExternalProtocol { url } => {
                    launch_external_protocol(&url);
                }
                AppEvent::ExternalOpen { urls } => {
                    window.set_minimized(false);
                    window.set_focus();
                    if !urls.is_empty() {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        let mut opened_any = false;
                        for url in urls {
                            if tab_manager
                                .create_tab(&window, &url, bounds, proxy.clone())
                                .is_ok()
                            {
                                opened_any = true;
                            }
                        }
                        if opened_any {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                }
                AppEvent::TabZoom { tab_id, delta } => {
                    let _ = tab_manager.adjust_zoom(tab_id, delta);
                }
                AppEvent::OpenInNewTab { url } => {
                    let _ = context_menu_webview.set_visible(false);
                    suggestions_state.hide(&suggestions_webview);
                    let bounds = compute_active_content_bounds(
                        window.inner_size(),
                        window.scale_factor(),
                        is_fullscreen,
                        tab_layout,
                    );
                    if tab_manager
                        .create_tab(&window, &url, bounds, proxy.clone())
                        .is_ok()
                    {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::ToggleAdblock => {
                    let enabled = adblocker.toggle();
                    tab_manager.sync_adblock_state(enabled);
                    tab_manager.refresh_settings_tabs(None, None);
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::OpenPasswords => {
                    let _ = context_menu_webview.set_visible(false);
                    suggestions_state.hide(&suggestions_webview);
                    let bounds = compute_active_content_bounds(
                        window.inner_size(),
                        window.scale_factor(),
                        is_fullscreen,
                        tab_layout,
                    );
                    if matches!(
                        tab_manager.open_passwords_tab(&window, bounds, proxy.clone()),
                        Ok(true)
                    ) {
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                }
                AppEvent::PromptSavePassword {
                    origin,
                    username,
                    password,
                } => {
                    let (already_saved, vault_unlocked) = vault
                        .lock()
                        .ok()
                        .map(|v| {
                            (
                                v.has_exact_credential(&origin, &username, &password),
                                v.is_unlocked(),
                            )
                        })
                        .unwrap_or((false, false));

                    if !already_saved && !is_fullscreen {
                        let domain = extract_domain(&origin);
                        let lang_code = tab_manager.current_language().code();
                        let script = build_save_password_prompt_script(
                            &domain,
                            &username,
                            vault_unlocked,
                            lang_code,
                        );
                        let bounds =
                            compute_save_prompt_bounds(window.inner_size(), window.scale_factor());
                        let _ = save_prompt_webview.evaluate_script(&script);
                        let _ = save_prompt_webview.set_bounds(bounds);
                        let _ = save_prompt_webview.set_visible(true);
                        bring_webview_to_top(&save_prompt_webview);
                        pending_prompt_cred = Some(PendingCredential {
                            origin,
                            domain,
                            username,
                            password,
                        });
                    }
                }
                AppEvent::SuggestionsReady { request_id, items } => {
                    if request_id == suggestions_state.request_id {
                        suggestions_state.items = items;
                        suggestions_state.selected_index = -1;
                        sync_suggestions_popup(
                            &window,
                            &suggestions_webview,
                            &mut suggestions_state,
                        );
                    }
                }
                AppEvent::DownloadStarted {
                    url,
                    file_name,
                    target_path,
                } => {
                    if let Ok(mut store) = downloads.lock() {
                        store.record_started(url, file_name, target_path);
                    }
                    tab_manager.refresh_downloads_tabs();
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::DownloadCompleted {
                    url,
                    target_path,
                    success,
                } => {
                    if let Ok(mut store) = downloads.lock() {
                        store.record_completed(&url, target_path.as_deref(), success);
                    }
                    tab_manager.refresh_downloads_tabs();
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::DeleteHistoryItem { tab_id: _, id } => {
                    if let Ok(mut store) = history.lock() {
                        let _ = store.delete_visit(id);
                    }
                    tab_manager.refresh_history_tabs();
                }
                AppEvent::ExportHistory { tab_id, format } => {
                    let lang = tab_manager.current_language();
                    let result = history
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock history store.".to_string(),
                            Language::Tr => "Geçmiş kilidi alınamadı.".to_string(),
                        })
                        .and_then(|store| store.export_to_downloads(&format));
                    tab_manager.notify_history_export(tab_id, result);
                }
                AppEvent::ShowInFolder { path } => {
                    show_in_folder(&path);
                }
                AppEvent::VaultCreate { master_password } => {
                    let lang = tab_manager.current_language();
                    let res = vault
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock vault.".to_string(),
                            Language::Tr => "Kasa kilidi alınamadı.".to_string(),
                        })
                        .and_then(|mut v| v.create_vault(&master_password));
                    match res {
                        Ok(()) => {
                            let mut msg = match lang {
                                Language::En => "Password vault created and unlocked.".to_string(),
                                Language::Tr => "Şifre kasası oluşturuldu ve açıldı.".to_string(),
                            };
                            if let Some(cred) = deferred_save_cred.take() {
                                if let Ok(mut v) = vault.lock() {
                                    if v.upsert_entry(
                                        None,
                                        cred.origin,
                                        cred.username,
                                        cred.password,
                                    )
                                    .is_ok()
                                    {
                                        msg = match lang {
                                            Language::En => format!(
                                                "Vault created and password saved for {}.",
                                                cred.domain
                                            ),
                                            Language::Tr => format!(
                                                "Kasa oluşturuldu ve {} şifresi kaydedildi.",
                                                cred.domain
                                            ),
                                        };
                                    }
                                }
                            }
                            tab_manager.refresh_password_tabs(Some(&msg), None, true);
                        }
                        Err(err) => {
                            tab_manager.refresh_password_tabs(None, Some(&err), false);
                        }
                    }
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::VaultUnlock { master_password } => {
                    let lang = tab_manager.current_language();
                    let res = vault
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock vault.".to_string(),
                            Language::Tr => "Kasa kilidi alınamadı.".to_string(),
                        })
                        .and_then(|mut v| v.unlock(&master_password));
                    match res {
                        Ok(()) => {
                            let mut msg = match lang {
                                Language::En => "Vault unlocked.".to_string(),
                                Language::Tr => "Kasa kilidi açıldı.".to_string(),
                            };
                            if let Some(cred) = deferred_save_cred.take() {
                                if let Ok(mut v) = vault.lock() {
                                    if v.upsert_entry(
                                        None,
                                        cred.origin,
                                        cred.username,
                                        cred.password,
                                    )
                                    .is_ok()
                                    {
                                        msg = match lang {
                                            Language::En => format!(
                                                "Vault unlocked and password saved for {}.",
                                                cred.domain
                                            ),
                                            Language::Tr => format!(
                                                "Kasa açıldı ve {} şifresi otomatik kaydedildi.",
                                                cred.domain
                                            ),
                                        };
                                    }
                                }
                            }
                            tab_manager.refresh_password_tabs(Some(&msg), None, true);
                        }
                        Err(err) => {
                            tab_manager.refresh_password_tabs(None, Some(&err), false);
                        }
                    }
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::VaultLock => {
                    let lang = tab_manager.current_language();
                    if let Ok(mut v) = vault.lock() {
                        v.lock();
                    }
                    let msg = match lang {
                        Language::En => "Vault locked.",
                        Language::Tr => "Kasa kilitlendi.",
                    };
                    tab_manager.refresh_password_tabs(Some(msg), None, true);
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::VaultSaveEntry {
                    id,
                    site_url,
                    username,
                    password,
                } => {
                    let lang = tab_manager.current_language();
                    let res = vault
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock vault.".to_string(),
                            Language::Tr => "Kasa kilidi alınamadı.".to_string(),
                        })
                        .and_then(|mut v| v.upsert_entry(id, site_url, username, password));
                    match res {
                        Ok(_) => {
                            let msg = match (lang, id.is_some()) {
                                (Language::En, true) => "Password entry updated.",
                                (Language::En, false) => "Password added to vault.",
                                (Language::Tr, true) => "Şifre kaydı güncellendi.",
                                (Language::Tr, false) => "Şifre kasaya eklendi.",
                            };
                            tab_manager.refresh_password_tabs(Some(msg), None, true);
                        }
                        Err(err) => {
                            tab_manager.refresh_password_tabs(None, Some(&err), false);
                        }
                    }
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::VaultDeleteEntry { id } => {
                    let lang = tab_manager.current_language();
                    let res = vault
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock vault.".to_string(),
                            Language::Tr => "Kasa kilidi alınamadı.".to_string(),
                        })
                        .and_then(|mut v| v.delete_entry(id));
                    match res {
                        Ok(_) => {
                            let msg = match lang {
                                Language::En => "Entry deleted.",
                                Language::Tr => "Kayıt silindi.",
                            };
                            tab_manager.refresh_password_tabs(Some(msg), None, false);
                        }
                        Err(err) => {
                            tab_manager.refresh_password_tabs(None, Some(&err), false);
                        }
                    }
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::VaultSetPath { path } => {
                    let lang = tab_manager.current_language();
                    let res = vault
                        .lock()
                        .map_err(|_| match lang {
                            Language::En => "Failed to lock vault.".to_string(),
                            Language::Tr => "Kasa kilidi alınamadı.".to_string(),
                        })
                        .and_then(|mut v| v.set_vault_path(&path));
                    match res {
                        Ok(_) => {
                            let msg = match lang {
                                Language::En => "Vault file path updated.",
                                Language::Tr => "Kasa dosya yolu güncellendi.",
                            };
                            tab_manager.refresh_settings_tabs(Some(msg), None);
                            tab_manager.refresh_password_tabs(None, None, true);
                        }
                        Err(err) => {
                            tab_manager.refresh_settings_tabs(None, Some(&err));
                        }
                    }
                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                }
                AppEvent::ToggleUserscript { file_name, enabled } => {
                    if let Ok(mut mgr) = userscripts.lock() {
                        mgr.set_enabled(&file_name, enabled);
                    }
                    tab_manager.refresh_settings_tabs(None, None);
                }
                AppEvent::ReloadUserscripts => {
                    if let Ok(mut mgr) = userscripts.lock() {
                        mgr.reload();
                    }
                    tab_manager.refresh_settings_tabs(None, None);
                }
                AppEvent::OpenScriptsDir => {
                    if let Ok(mgr) = userscripts.lock() {
                        let dir = PathBuf::from(mgr.scripts_dir_string());
                        open_scripts_folder(&dir);
                    }
                }
                AppEvent::CheckForUpdates { manual } => {
                    let should_start = updater
                        .lock()
                        .ok()
                        .map(|mut u| {
                            if u.is_busy() {
                                false
                            } else {
                                if manual {
                                    u.set_checking();
                                }
                                true
                            }
                        })
                        .unwrap_or(false);

                    if should_start {
                        if manual {
                            tab_manager.refresh_update_in_settings_tabs();
                        }
                        let check_proxy = proxy.clone();
                        let check_lang = tab_manager.current_language();
                        std::thread::spawn(move || {
                            let result = check_latest_release(CURRENT_VERSION, check_lang);
                            let _ = check_proxy.send_event(AppEvent::UpdateCheckFinished {
                                manual,
                                result,
                            });
                        });
                    }
                }
                AppEvent::UpdateCheckFinished { manual, result } => {
                    let mut should_sync = false;
                    if let Ok(mut u) = updater.lock() {
                        match result {
                            Ok(Some(info)) => {
                                u.set_available(info);
                                should_sync = true;
                            }
                            Ok(None) => {
                                if manual {
                                    u.set_up_to_date();
                                    should_sync = true;
                                }
                            }
                            Err(msg) => {
                                if manual {
                                    u.set_error(msg);
                                    should_sync = true;
                                }
                            }
                        }
                    }
                    if should_sync {
                        tab_manager.refresh_update_in_settings_tabs();
                        sync_chrome(
                            &window,
                            &toolbar_webview,
                            &sidebar_webview,
                            &tab_manager,
                            tab_layout,
                            sidebar_expanded,
                            is_fullscreen,
                        );
                    }
                }
                AppEvent::InstallUpdate => {
                    let maybe_info = updater.lock().ok().and_then(|mut u| {
                        if u.is_downloading() {
                            return None;
                        }
                        let info = u.available_update()?;
                        u.set_downloading(info.tag_name.clone());
                        Some(info)
                    });

                    if let Some(info) = maybe_info {
                        tab_manager.refresh_update_in_settings_tabs();
                        sync_chrome(
                            &window,
                            &toolbar_webview,
                            &sidebar_webview,
                            &tab_manager,
                            tab_layout,
                            sidebar_expanded,
                            is_fullscreen,
                        );

                        let install_proxy = proxy.clone();
                        let install_lang = tab_manager.current_language();
                        std::thread::spawn(move || {
                            let result =
                                download_and_replace_executable(&info.download_url, install_lang);
                            let _ = install_proxy
                                .send_event(AppEvent::UpdateInstallFinished { result });
                        });
                    }
                }
                AppEvent::UpdateInstallFinished { result } => match result {
                    Ok(exe_path) => {
                        tab_manager.finish_history_tracking();
                        let _ = session::save_session(&tab_manager.export_session());
                        single_instance_guard.take();
                        let _ = std::process::Command::new(&exe_path).spawn();
                        *control_flow = ControlFlow::Exit;
                    }
                    Err(err) => {
                        if let Ok(mut u) = updater.lock() {
                            u.set_error(err);
                        }
                        tab_manager.refresh_update_in_settings_tabs();
                        sync_chrome(
                            &window,
                            &toolbar_webview,
                            &sidebar_webview,
                            &tab_manager,
                            tab_layout,
                            sidebar_expanded,
                            is_fullscreen,
                        );
                    }
                },
                AppEvent::Shortcut(action) => {
                    let _ = context_menu_webview.set_visible(false);
                    suggestions_state.hide(&suggestions_webview);
                    match action {
                        ShortcutAction::NewTabFocusUrl => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if tab_manager
                                .create_tab(&window, DEFAULT_HOME_URL, bounds, proxy.clone())
                                .is_ok()
                            {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                                if !is_fullscreen {
                                    focus_address_bar(&toolbar_webview);
                                }
                            }
                        }
                        ShortcutAction::CloseActiveTab => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.close_active_tab(&window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::FocusAddressBar => {
                            if !is_fullscreen {
                                focus_address_bar(&toolbar_webview);
                            }
                        }
                        ShortcutAction::ReloadActiveTab => {
                            if tab_manager.reload_active() {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::NextTab => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.switch_adjacent_tab(1, &window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::PrevTab => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.switch_adjacent_tab(
                                    -1,
                                    &window,
                                    bounds,
                                    proxy.clone()
                                ),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::OpenHistory => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.open_history_tab(&window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::OpenDownloads => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.open_downloads_tab(&window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::OpenPasswords => {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.open_passwords_tab(&window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                        ShortcutAction::ZoomIn => {
                            let _ = tab_manager.adjust_active_zoom(1);
                        }
                        ShortcutAction::ZoomOut => {
                            let _ = tab_manager.adjust_active_zoom(-1);
                        }
                        ShortcutAction::ZoomReset => {
                            let _ = tab_manager.reset_active_zoom();
                        }
                        ShortcutAction::ToggleFullscreen => {
                            let next_fs = !is_fullscreen;
                            is_fullscreen = next_fs;
                            if next_fs {
                                let _ = context_menu_webview.set_visible(false);
                                suggestions_state.hide(&suggestions_webview);
                                pending_prompt_cred = None;
                                let _ = save_prompt_webview.set_visible(false);
                                sidebar_expanded = false;
                                let _ = sidebar_webview
                                    .evaluate_script(&build_sidebar_expanded_script(false));
                                let _ = sidebar_webview.set_visible(false);
                                let _ = toolbar_webview.set_visible(false);
                                window.set_fullscreen(Some(Fullscreen::Borderless(None)));
                                tab_manager
                                    .resize_all(compute_fullscreen_bounds(window.inner_size()));
                            } else {
                                tab_manager.exit_dom_fullscreen_active();
                                window.set_fullscreen(None);
                                let size = window.inner_size();
                                let scale = window.scale_factor();
                                let _ = toolbar_webview
                                    .set_bounds(compute_toolbar_bounds(size, scale));
                                let _ = toolbar_webview.set_visible(true);
                                sidebar_expanded = false;
                                let _ = sidebar_webview
                                    .set_bounds(compute_sidebar_bounds(size, scale, false));
                                let _ = sidebar_webview
                                    .set_visible(tab_layout == TabLayout::Vertical);
                                tab_manager
                                    .resize_all(compute_content_bounds(size, scale, tab_layout));
                            }
                        }
                    }
                }
                AppEvent::Ipc(command) => match command {
                    IpcCommand::QuerySuggestions { query, x, width } => {
                        let _ = context_menu_webview.set_visible(false);
                        let trimmed = query.trim().to_string();
                        if trimmed.is_empty() {
                            suggestions_state.hide(&suggestions_webview);
                        } else {
                            suggestions_state.request_id =
                                suggestions_state.request_id.wrapping_add(1);
                            let req_id = suggestions_state.request_id;
                            suggestions_state.anchor_x = x;
                            suggestions_state.anchor_width = width;
                            let history_bg = Arc::clone(&history);
                            let bg_proxy = proxy.clone();
                            let current_lang = tab_manager.current_language();
                            std::thread::spawn(move || {
                                let items = collect_suggestions(&history_bg, &trimmed, current_lang);
                                let _ = bg_proxy.send_event(AppEvent::SuggestionsReady {
                                    request_id: req_id,
                                    items,
                                });
                            });
                        }
                    }
                    IpcCommand::MoveSuggestion { delta } => {
                        if suggestions_state.visible && !suggestions_state.items.is_empty() {
                            let len = suggestions_state.items.len() as i32;
                            let next = if suggestions_state.selected_index < 0 {
                                if delta > 0 { 0 } else { len - 1 }
                            } else {
                                (suggestions_state.selected_index + delta).rem_euclid(len)
                            };
                            suggestions_state.selected_index = next;
                            sync_suggestions_popup(
                                &window,
                                &suggestions_webview,
                                &mut suggestions_state,
                            );
                        }
                    }
                    IpcCommand::PickSuggestion { index } => {
                        let picked = suggestions_state
                            .items
                            .get(index)
                            .map(|item| item.value.clone());
                        suggestions_state.hide(&suggestions_webview);
                        if let Some(raw) = picked {
                            let target_url = resolve_navigation_target(&raw);
                            if is_external_app_protocol(&target_url) {
                                launch_external_protocol(&target_url);
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            } else if tab_manager.navigate_active(&target_url) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                    }
                    IpcCommand::CloseSuggestions => {
                        suggestions_state.hide(&suggestions_webview);
                    }
                    IpcCommand::ConfirmSavePassword => {
                        let _ = save_prompt_webview.set_visible(false);
                        if let Some(cred) = pending_prompt_cred.take() {
                            let is_unlocked = vault
                                .lock()
                                .map(|v| v.is_unlocked())
                                .unwrap_or(false);
                            if is_unlocked {
                                if let Ok(mut v) = vault.lock() {
                                    let _ = v.upsert_entry(
                                        None,
                                        cred.origin,
                                        cred.username,
                                        cred.password,
                                    );
                                }
                                let lang = tab_manager.current_language();
                                let saved_msg = match lang {
                                    Language::En => {
                                        format!("Password saved to vault for {}.", cred.domain)
                                    }
                                    Language::Tr => {
                                        format!("{} şifresi kasaya kaydedildi.", cred.domain)
                                    }
                                };
                                tab_manager.refresh_password_tabs(Some(&saved_msg), None, false);
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            } else {
                                let lang = tab_manager.current_language();
                                let domain_msg = match lang {
                                    Language::En => format!(
                                        "Unlock the vault to save password for {}.",
                                        cred.domain
                                    ),
                                    Language::Tr => format!(
                                        "{} şifresini kaydetmek için kasanın kilidini açın.",
                                        cred.domain
                                    ),
                                };
                                deferred_save_cred = Some(cred);
                                let bounds = compute_active_content_bounds(
                                    window.inner_size(),
                                    window.scale_factor(),
                                    is_fullscreen,
                                    tab_layout,
                                );
                                if matches!(
                                    tab_manager.open_passwords_tab(&window, bounds, proxy.clone()),
                                    Ok(true)
                                ) {
                                    tab_manager.refresh_password_tabs(
                                        Some(&domain_msg),
                                        None,
                                        false,
                                    );
                                    sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                                }
                            }
                        }
                    }
                    IpcCommand::DismissSavePassword => {
                        pending_prompt_cred = None;
                        let _ = save_prompt_webview.set_visible(false);
                    }
                    IpcCommand::ConfirmAddressInput { input } => {
                        let chosen = if suggestions_state.visible
                            && suggestions_state.selected_index >= 0
                        {
                            suggestions_state
                                .items
                                .get(suggestions_state.selected_index as usize)
                                .map(|item| item.value.clone())
                                .unwrap_or(input)
                        } else {
                            input
                        };
                        suggestions_state.hide(&suggestions_webview);
                        let target_url = resolve_navigation_target(&chosen);
                        if is_external_app_protocol(&target_url) {
                            launch_external_protocol(&target_url);
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        } else if tab_manager.navigate_active(&target_url) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::OpenTabMenu { id, x, y } => {
                        suggestions_state.hide(&suggestions_webview);
                        if let Some(menu_state) = tab_manager.tab_menu_state(id) {
                            let bounds = compute_context_menu_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                x,
                                y,
                            );
                            if let Ok(script) = build_context_menu_script(&menu_state) {
                                let _ = context_menu_webview.evaluate_script(&script);
                            }
                            let _ = context_menu_webview.set_bounds(bounds);
                            let _ = context_menu_webview.set_visible(true);
                            bring_webview_to_top(&context_menu_webview);
                            let _ = context_menu_webview.focus();
                        }
                    }
                    IpcCommand::CloseTabMenu => {
                        let _ = context_menu_webview.set_visible(false);
                    }
                    IpcCommand::SetSidebarExpanded { expanded } => {
                        let should_expand =
                            expanded && tab_layout == TabLayout::Vertical && !is_fullscreen;
                        sidebar_expanded = should_expand;
                        if tab_layout == TabLayout::Vertical && !is_fullscreen {
                            let bounds = compute_sidebar_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                should_expand,
                            );
                            let _ = sidebar_webview.set_bounds(bounds);
                            if should_expand {
                                bring_webview_to_top(&sidebar_webview);
                            }
                        }
                    }
                    IpcCommand::DiscardTab { id } => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.discard_tab(id, &window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::ToggleKeepAwake { id } => {
                        let _ = context_menu_webview.set_visible(false);
                        if tab_manager.toggle_keep_awake(id) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::OpenSettings => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.open_settings_tab(&window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::OpenDownloads => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.open_downloads_tab(&window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::OpenPasswords => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.open_passwords_tab(&window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::AutofillActiveTab => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        if !tab_manager.autofill_active_tab() {
                            let bounds = compute_active_content_bounds(
                                window.inner_size(),
                                window.scale_factor(),
                                is_fullscreen,
                                tab_layout,
                            );
                            if matches!(
                                tab_manager.open_passwords_tab(&window, bounds, proxy.clone()),
                                Ok(true)
                            ) {
                                sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                            }
                        }
                    }
                    IpcCommand::NewTab => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if tab_manager
                            .create_tab(&window, DEFAULT_HOME_URL, bounds, proxy.clone())
                            .is_ok()
                        {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::SwitchTab { id } => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.switch_tab(id, &window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::CloseTab { id } => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let bounds = compute_active_content_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            is_fullscreen,
                            tab_layout,
                        );
                        if matches!(
                            tab_manager.close_tab(id, &window, bounds, proxy.clone()),
                            Ok(true)
                        ) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::ReorderTab {
                        tab_id,
                        target_index,
                    } => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        if tab_manager.reorder_tab(tab_id, target_index) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::Navigate { input } => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let target_url = resolve_navigation_target(&input);
                        if is_external_app_protocol(&target_url) {
                            launch_external_protocol(&target_url);
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        } else if tab_manager.navigate_active(&target_url) {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::GoBack => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        tab_manager.go_back_active();
                    }
                    IpcCommand::GoForward => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        tab_manager.go_forward_active();
                    }
                    IpcCommand::Reload => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        if tab_manager.reload_active() {
                            sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                        }
                    }
                    IpcCommand::ToggleAdblock => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let enabled = adblocker.toggle();
                        tab_manager.sync_adblock_state(enabled);
                        sync_chrome(&window, &toolbar_webview, &sidebar_webview, &tab_manager, tab_layout, sidebar_expanded, is_fullscreen);
                    }
                    IpcCommand::SleepInactiveTabs => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        if tab_manager.discard_all_inactive_tabs() > 0 {
                            sync_chrome(
                                &window,
                                &toolbar_webview,
                                &sidebar_webview,
                                &tab_manager,
                                tab_layout,
                                sidebar_expanded,
                                is_fullscreen,
                            );
                        }
                    }
                    IpcCommand::InstallUpdate => {
                        let _ = context_menu_webview.set_visible(false);
                        suggestions_state.hide(&suggestions_webview);
                        let _ = proxy.send_event(AppEvent::InstallUpdate);
                    }
                },
            },
            Event::WindowEvent {
                event: WindowEvent::Resized(new_size),
                ..
            } => {
                let _ = context_menu_webview.set_visible(false);
                suggestions_state.hide(&suggestions_webview);
                let scale_factor = window.scale_factor();
                if is_fullscreen {
                    tab_manager.resize_all(compute_fullscreen_bounds(new_size));
                } else {
                    let _ = toolbar_webview
                        .set_bounds(compute_toolbar_bounds(new_size, scale_factor));
                    let _ = sidebar_webview.set_bounds(compute_sidebar_bounds(
                        new_size,
                        scale_factor,
                        sidebar_expanded,
                    ));
                    tab_manager
                        .resize_all(compute_content_bounds(new_size, scale_factor, tab_layout));
                    if tab_layout == TabLayout::Vertical && sidebar_expanded {
                        bring_webview_to_top(&sidebar_webview);
                    }
                    if pending_prompt_cred.is_some() {
                        let _ = save_prompt_webview
                            .set_bounds(compute_save_prompt_bounds(new_size, scale_factor));
                    }
                }
            }
            Event::WindowEvent {
                event:
                    WindowEvent::ScaleFactorChanged {
                        scale_factor,
                        new_inner_size,
                    },
                ..
            } => {
                let _ = context_menu_webview.set_visible(false);
                suggestions_state.hide(&suggestions_webview);
                if is_fullscreen {
                    tab_manager.resize_all(compute_fullscreen_bounds(*new_inner_size));
                } else {
                    let _ = toolbar_webview
                        .set_bounds(compute_toolbar_bounds(*new_inner_size, scale_factor));
                    let _ = sidebar_webview.set_bounds(compute_sidebar_bounds(
                        *new_inner_size,
                        scale_factor,
                        sidebar_expanded,
                    ));
                    tab_manager.resize_all(compute_content_bounds(
                        *new_inner_size,
                        scale_factor,
                        tab_layout,
                    ));
                    if tab_layout == TabLayout::Vertical && sidebar_expanded {
                        bring_webview_to_top(&sidebar_webview);
                    }
                    if pending_prompt_cred.is_some() {
                        let _ = save_prompt_webview
                            .set_bounds(compute_save_prompt_bounds(*new_inner_size, scale_factor));
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::Focused(false),
                ..
            } => {
                let _ = context_menu_webview.set_visible(false);
                suggestions_state.hide(&suggestions_webview);
                if sidebar_expanded {
                    sidebar_expanded = false;
                    let _ =
                        sidebar_webview.evaluate_script(&build_sidebar_expanded_script(false));
                    if tab_layout == TabLayout::Vertical && !is_fullscreen {
                        let _ = sidebar_webview.set_bounds(compute_sidebar_bounds(
                            window.inner_size(),
                            window.scale_factor(),
                            false,
                        ));
                    }
                }
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                tab_manager.finish_history_tracking();
                let _ = session::save_session(&tab_manager.export_session());
                single_instance_guard.take();
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}
