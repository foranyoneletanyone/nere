use std::{
    collections::HashSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[cfg(target_os = "windows")]
use std::sync::Arc;

#[cfg(target_os = "windows")]
use webview2_com::{
    Microsoft::Web::WebView2::Win32::COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    WebResourceRequestedEventHandler, take_pwstr,
};
#[cfg(target_os = "windows")]
use windows_core::{HSTRING, PWSTR};
#[cfg(target_os = "windows")]
use wry::{WebView, WebViewExtWindows};

const BLOCKED_DOMAINS: &[&str] = &[
    // Google Ads & Analytics
    "doubleclick.net",
    "googlesyndication.com",
    "googleadservices.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "adservice.google.com",
    "ads.google.com",
    // Social Trackers & Ads
    "connect.facebook.net",
    "pixel.facebook.com",
    "an.facebook.com",
    "ads.twitter.com",
    "analytics.twitter.com",
    "ads-twitter.com",
    "ads.linkedin.com",
    "px.ads.linkedin.com",
    "analytics.tiktok.com",
    "ads.tiktok.com",
    "tr.snapchat.com",
    "ct.pinterest.com",
    // Major Ad Networks & Programmatic
    "amazon-adsystem.com",
    "taboola.com",
    "outbrain.com",
    "criteo.com",
    "criteo.net",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "adnxs.com",
    "adsrvr.org",
    "casalemedia.com",
    "indexww.com",
    "smartadserver.com",
    "media.net",
    "mgid.com",
    "revcontent.com",
    "adroll.com",
    "bidswitch.net",
    "sharethrough.com",
    "triplelift.com",
    "yieldmo.com",
    "zemanta.com",
    "popads.net",
    "propellerads.com",
    // Analytics, Telemetry & Session Replay
    "scorecardresearch.com",
    "quantserve.com",
    "hotjar.com",
    "hotjar.io",
    "clarity.ms",
    "mixpanel.com",
    "segment.io",
    "amplitude.com",
    "fullstory.com",
    "newrelic.com",
    "nr-data.net",
    "chartbeat.com",
    "chartbeat.net",
    "omtrdc.net",
    "demdex.net",
    "krxd.net",
    "bluekai.com",
    "tapad.com",
    "bat.bing.com",
    "mc.yandex.ru",
];

pub struct AdBlocker {
    blocked_domains: HashSet<&'static str>,
    enabled: AtomicBool,
}

impl AdBlocker {
    pub fn new() -> Self {
        let blocked_domains: HashSet<&'static str> = BLOCKED_DOMAINS.iter().copied().collect();
        Self {
            blocked_domains,
            enabled: AtomicBool::new(true),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn toggle(&self) -> bool {
        let next = !self.is_enabled();
        self.enabled.store(next, Ordering::Relaxed);
        next
    }

    pub fn is_blocked_url(&self, url: &str) -> bool {
        if !self.is_enabled() {
            return false;
        }
        let Some(host) = extract_host(url) else {
            return false;
        };
        self.is_blocked_host(host)
    }

    pub fn is_blocked_host(&self, host: &str) -> bool {
        let normalized = host.trim().trim_end_matches('.').to_ascii_lowercase();
        if normalized.is_empty() {
            return false;
        }

        let mut candidate = normalized.as_str();
        loop {
            if self.blocked_domains.contains(candidate) {
                return true;
            }
            match candidate.split_once('.') {
                Some((_, parent)) if !parent.is_empty() => candidate = parent,
                _ => return false,
            }
        }
    }

    pub fn init_script(&self) -> String {
        build_init_script(BLOCKED_DOMAINS, self.is_enabled())
    }

    pub fn toggle_script(enabled: bool) -> String {
        format!(
            "window.__nereSetAdblockEnabled && window.__nereSetAdblockEnabled({});",
            if enabled { "true" } else { "false" }
        )
    }

    #[cfg(target_os = "windows")]
    pub fn attach_network_filter(self: &Arc<Self>, webview: &WebView) {
        let core_webview = webview.webview();
        let env = webview.environment();

        for &domain in BLOCKED_DOMAINS {
            let exact_filter = HSTRING::from(format!("*://{domain}/*"));
            let sub_filter = HSTRING::from(format!("*://*.{domain}/*"));
            unsafe {
                let _ = core_webview.AddWebResourceRequestedFilter(
                    &exact_filter,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                );
                let _ = core_webview.AddWebResourceRequestedFilter(
                    &sub_filter,
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                );
            }
        }

        let blocker = Arc::clone(self);
        let mut token = 0i64;
        let handler = WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
            if !blocker.is_enabled() {
                return Ok(());
            }

            let Some(args) = args else {
                return Ok(());
            };

            let uri = unsafe {
                let request = args.Request()?;
                let mut uri_pwstr = PWSTR::null();
                request.Uri(&mut uri_pwstr)?;
                take_pwstr(uri_pwstr)
            };

            if blocker.is_blocked_url(&uri) {
                let status = HSTRING::from("No Content");
                let headers = HSTRING::from("Content-Type: text/plain");
                if let Ok(response) =
                    unsafe { env.CreateWebResourceResponse(None, 204, &status, &headers) }
                {
                    let _ = unsafe { args.SetResponse(&response) };
                }
            }

            Ok(())
        }));

        let _ = unsafe { core_webview.add_WebResourceRequested(&handler, &mut token) };
    }
}

fn extract_host(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let rest = if let Some((scheme, after_scheme)) = trimmed.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http")
            && !scheme.eq_ignore_ascii_case("https")
            && !scheme.eq_ignore_ascii_case("ws")
            && !scheme.eq_ignore_ascii_case("wss")
        {
            return None;
        }
        after_scheme
    } else if let Some(after_slashes) = trimmed.strip_prefix("//") {
        after_slashes
    } else {
        return None;
    };

    let authority = rest.split(['/', '?', '#']).next()?;
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);

    if host_port.starts_with('[') {
        return None;
    }

    let host = host_port
        .split_once(':')
        .map(|(h, _)| h)
        .unwrap_or(host_port);

    if host.is_empty() { None } else { Some(host) }
}

fn build_init_script(domains: &[&str], initially_enabled: bool) -> String {
    let domain_list = serde_json::to_string(domains).unwrap_or_else(|_| "[]".to_string());
    let enabled_literal = if initially_enabled { "true" } else { "false" };
    format!(
        r##"(function () {{
  if (window.__nereAdblockInstalled) return;
  window.__nereAdblockInstalled = true;
  window.__nereAdblockEnabled = {enabled_literal};

  const BLOCKED = new Set({domain_list});
  const IS_YOUTUBE =
    location.hostname === "youtube.com" || location.hostname.endsWith(".youtube.com");

  function isBlockedHost(host) {{
    if (!host) return false;
    let h = host.toLowerCase().replace(/\.$/, "");
    while (h) {{
      if (BLOCKED.has(h)) return true;
      const dot = h.indexOf(".");
      if (dot === -1) return false;
      h = h.slice(dot + 1);
    }}
    return false;
  }}

  function isBlockedUrl(input) {{
    if (!window.__nereAdblockEnabled) return false;
    try {{
      const raw = typeof input === "string"
        ? input
        : (input && typeof input.url === "string" ? input.url : "");
      if (!raw) return false;
      const parsed = new URL(raw, location.href);
      return isBlockedHost(parsed.hostname);
    }} catch (_) {{
      return false;
    }}
  }}

  const origFetch = window.fetch;
  if (typeof origFetch === "function") {{
    window.fetch = function (input, init) {{
      if (isBlockedUrl(input)) {{
        return Promise.resolve(new Response("", {{ status: 204, statusText: "No Content" }}));
      }}
      return origFetch.apply(this, arguments);
    }};
  }}

  const origOpen = XMLHttpRequest.prototype.open;
  const origSend = XMLHttpRequest.prototype.send;
  XMLHttpRequest.prototype.open = function (method, url) {{
    this.__nereBlocked = isBlockedUrl(url);
    if (this.__nereBlocked) return;
    return origOpen.apply(this, arguments);
  }};
  XMLHttpRequest.prototype.send = function () {{
    if (this.__nereBlocked) return;
    return origSend.apply(this, arguments);
  }};

  if (navigator && typeof navigator.sendBeacon === "function") {{
    const origBeacon = navigator.sendBeacon.bind(navigator);
    navigator.sendBeacon = function (url, data) {{
      if (isBlockedUrl(url)) return true;
      return origBeacon(url, data);
    }};
  }}

  const GENERAL_COSMETIC_SELECTORS = [
    "ins.adsbygoogle",
    ".adsbygoogle",
    "[id^='google_ads_']",
    "[id^='div-gpt-ad']",
    "iframe[src*='doubleclick.net']",
    "iframe[src*='googlesyndication.com']",
    "[id^='taboola-']",
    ".OUTBRAIN"
  ];

  const YOUTUBE_COSMETIC_SELECTORS = [
    "ytd-ad-slot-renderer",
    "#player-ads",
    "ytd-promoted-sparkles-web-renderer",
    "ytd-display-ad-renderer",
    ".ytp-ad-overlay-container",
    ".ytp-ad-message-container"
  ];

  const COSMETIC_CSS = (IS_YOUTUBE
    ? GENERAL_COSMETIC_SELECTORS.concat(YOUTUBE_COSMETIC_SELECTORS)
    : GENERAL_COSMETIC_SELECTORS
  ).join(",") + "{{display:none!important;}}";

  function syncCosmeticStyle() {{
    const existing = document.getElementById("__nere_adblock_css");
    if (!window.__nereAdblockEnabled) {{
      if (existing) existing.remove();
      return;
    }}
    if (existing) return;
    const parent = document.head || document.documentElement;
    if (!parent) return;
    const style = document.createElement("style");
    style.id = "__nere_adblock_css";
    style.textContent = COSMETIC_CSS;
    parent.appendChild(style);
  }}

  let ytInAd = false;
  let ytPriorMuted = null;

  function handleYouTubeAds() {{
    if (!IS_YOUTUBE || !window.__nereAdblockEnabled) return;
    const player = document.querySelector(".html5-video-player");
    if (!player) return;

    const adActive =
      player.classList.contains("ad-showing") ||
      player.classList.contains("ad-interrupting");
    const video = player.querySelector("video.html5-main-video") || player.querySelector("video");

    if (adActive) {{
      if (video) {{
        if (!ytInAd) {{
          ytPriorMuted = video.muted;
          ytInAd = true;
        }}
        video.muted = true;
        if (Number.isFinite(video.duration) && video.duration > 0) {{
          video.currentTime = video.duration;
        }} else {{
          video.playbackRate = 16;
        }}
      }}
      const skipBtn = document.querySelector(
        ".ytp-ad-skip-button, .ytp-skip-ad-button, .ytp-ad-skip-button-modern"
      );
      if (skipBtn && typeof skipBtn.click === "function") {{
        skipBtn.click();
      }}
    }} else if (ytInAd) {{
      if (video) {{
        if (ytPriorMuted !== null) {{
          video.muted = ytPriorMuted;
        }}
        video.playbackRate = 1;
      }}
      ytInAd = false;
      ytPriorMuted = null;
    }}
  }}

  function startYouTubeSkipper() {{
    if (!IS_YOUTUBE) return;
    handleYouTubeAds();
    const root = document.documentElement || document.body;
    if (root && typeof MutationObserver === "function") {{
      const observer = new MutationObserver(handleYouTubeAds);
      observer.observe(root, {{
        subtree: true,
        childList: true,
        attributes: true,
        attributeFilter: ["class"]
      }});
    }}
    window.setInterval(handleYouTubeAds, 350);
  }}

  window.__nereSetAdblockEnabled = function (enabled) {{
    window.__nereAdblockEnabled = Boolean(enabled);
    syncCosmeticStyle();
    if (window.__nereAdblockEnabled) {{
      handleYouTubeAds();
    }}
  }};

  function initDomHooks() {{
    syncCosmeticStyle();
    startYouTubeSkipper();
  }}

  if (document.readyState === "loading") {{
    document.addEventListener("DOMContentLoaded", initDomHooks, {{ once: true }});
  }} else {{
    initDomHooks();
  }}
}})();"##
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_exact_and_subdomain_ad_hosts() {
        let blocker = AdBlocker::new();

        assert!(blocker.is_blocked_url("https://doubleclick.net/pixel"));
        assert!(blocker.is_blocked_url(
            "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js"
        ));
        assert!(blocker.is_blocked_url("https://www.google-analytics.com/g/collect?v=2"));
        assert!(blocker.is_blocked_url("https://TAGS.TABOOLA.COM/libtrc/loader.js"));
        assert!(blocker.is_blocked_url("//connect.facebook.net/en_US/fbevents.js"));
        assert!(blocker.is_blocked_url("http://ads.twitter.com:443/uwt.js"));
    }

    #[test]
    fn allows_normal_and_lookalike_hosts() {
        let blocker = AdBlocker::new();

        assert!(!blocker.is_blocked_url("https://duckduckgo.com/?q=rust"));
        assert!(!blocker.is_blocked_url("https://www.rust-lang.org/learn"));
        assert!(!blocker.is_blocked_url("https://notdoubleclick.net/app.js"));
        assert!(!blocker.is_blocked_url("https://example.com/googlesyndication.com"));
        assert!(!blocker.is_blocked_url("about:blank"));
        assert!(!blocker.is_blocked_url("data:text/plain;base64,SGVsbG8="));
    }

    #[test]
    fn toggling_adblock_disables_and_reenables_filtering() {
        let blocker = AdBlocker::new();

        assert!(blocker.is_enabled());
        assert!(blocker.is_blocked_url("https://doubleclick.net/ad.js"));

        assert!(!blocker.toggle());
        assert!(!blocker.is_enabled());
        assert!(!blocker.is_blocked_url("https://doubleclick.net/ad.js"));

        assert!(blocker.toggle());
        assert!(blocker.is_enabled());
        assert!(blocker.is_blocked_url("https://doubleclick.net/ad.js"));
    }

    #[test]
    fn init_script_contains_filter_cosmetic_and_youtube_rules() {
        let blocker = AdBlocker::new();
        let script = blocker.init_script();

        assert!(script.contains("doubleclick.net"));
        assert!(script.contains("window.fetch"));
        assert!(script.contains("XMLHttpRequest.prototype.open"));
        assert!(script.contains("ins.adsbygoogle"));
        assert!(script.contains("youtube.com"));
        assert!(script.contains("ad-showing"));
        assert!(script.contains(".ytp-ad-skip-button"));
        assert!(script.contains(".ytp-skip-ad-button"));
        assert!(script.contains("ytd-ad-slot-renderer"));
        assert!(script.contains("#player-ads"));
    }
}
