//! Isolated Privacy Media Browser state controller for IntClip Mobile.
//!
//! Enforces tracking parameter stripping, local EasyList/EasyPrivacy blocking,
//! pop-up and external redirect blocking, fail-closed WebView proxy policy,
//! ephemeral session wipe (1-tap Burn), and authorized unencrypted stream capture.

use intclip_shields::{
    BlockDecision, DetectedStream, NavigationDecision, ProxyEnforcementConfig, RequestContext,
    ResourceType, ShieldsEngine, check_navigation_policy, check_webview_proxy_policy,
    detect_media_stream, sanitize_navigation_url,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserSnapshot {
    pub current_url: String,
    pub current_host: String,
    pub page_title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub global_shields_enabled: bool,
    pub site_shields_enabled: bool,
    pub blocked_count: u64,
    pub https_upgrade_warning: bool,
    pub stripped_params_last: Vec<String>,
    pub detected_streams: Vec<DetectedStream>,
    pub proxy_blocked_reason: Option<String>,
    pub cosmetic_css: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedNavigation {
    pub allowed: bool,
    pub sanitized_url: Option<String>,
    pub reason: Option<String>,
    pub https_upgrade_warning: bool,
    pub cosmetic_css: String,
    pub snapshot: BrowserSnapshot,
}

pub struct MobileBrowserState {
    inner: Mutex<BrowserInner>,
}

struct BrowserInner {
    shields: ShieldsEngine,
    history: Vec<String>,
    history_idx: Option<usize>,
    current_url: String,
    current_host: String,
    page_title: String,
    https_upgrade_warning: bool,
    stripped_params_last: Vec<String>,
    detected_streams: Vec<DetectedStream>,
    proxy_blocked_reason: Option<String>,
}

impl Default for MobileBrowserState {
    fn default() -> Self {
        Self::new()
    }
}

impl MobileBrowserState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(BrowserInner {
                shields: ShieldsEngine::with_bundled_lists(),
                history: Vec::new(),
                history_idx: None,
                current_url: "about:blank".to_owned(),
                current_host: String::new(),
                page_title: String::new(),
                https_upgrade_warning: false,
                stripped_params_last: Vec::new(),
                detected_streams: Vec::new(),
                proxy_blocked_reason: None,
            }),
        }
    }

    pub fn snapshot(&self) -> BrowserSnapshot {
        let g = self.inner.lock().unwrap();
        build_snapshot(&g)
    }

    pub fn prepare_navigation(
        &self,
        raw_url: &str,
        is_new_window: bool,
        proxy_cfg: &ProxyEnforcementConfig,
    ) -> PreparedNavigation {
        let mut g = self.inner.lock().unwrap();

        if let Err(proxy_err) = check_webview_proxy_policy(proxy_cfg) {
            g.proxy_blocked_reason = Some(proxy_err.clone());
            return PreparedNavigation {
                allowed: false,
                sanitized_url: None,
                reason: Some(proxy_err),
                https_upgrade_warning: false,
                cosmetic_css: String::new(),
                snapshot: build_snapshot(&g),
            };
        }
        g.proxy_blocked_reason = None;

        let shields_for_current = if g.current_host.is_empty() {
            g.shields.is_global_enabled()
        } else {
            g.shields.is_shields_enabled_for_host(&g.current_host)
        };
        let nav_policy: NavigationDecision =
            check_navigation_policy(raw_url, is_new_window, shields_for_current);
        if !nav_policy.allowed {
            return PreparedNavigation {
                allowed: false,
                sanitized_url: None,
                reason: nav_policy.reason,
                https_upgrade_warning: false,
                cosmetic_css: String::new(),
                snapshot: build_snapshot(&g),
            };
        }

        let sanitized = match sanitize_navigation_url(raw_url) {
            Ok(s) => s,
            Err(err) => {
                return PreparedNavigation {
                    allowed: false,
                    sanitized_url: None,
                    reason: Some(err),
                    https_upgrade_warning: false,
                    cosmetic_css: String::new(),
                    snapshot: build_snapshot(&g),
                };
            }
        };

        // Reset per-page counters and detected streams when navigating to a new page.
        if sanitized.url != g.current_url {
            g.shields.reset_page_stats();
            g.detected_streams.clear();
            g.page_title.clear();
        }
        g.current_url = sanitized.url.clone();
        g.current_host = sanitized.host.clone();
        g.https_upgrade_warning = sanitized.https_upgrade_warning;
        g.stripped_params_last = sanitized.stripped_params.clone();

        if sanitized.url != "about:blank" {
            let truncate_to = g.history_idx.map(|i| i + 1).unwrap_or(0);
            g.history.truncate(truncate_to);
            if g.history.last().map(String::as_str) != Some(&sanitized.url) {
                g.history.push(sanitized.url.clone());
            }
            g.history_idx = Some(g.history.len().saturating_sub(1));
        }

        let cosmetic_css = g.shields.cosmetic_css_for_host(&g.current_host);
        let snapshot = build_snapshot(&g);
        PreparedNavigation {
            allowed: true,
            sanitized_url: Some(sanitized.url),
            reason: None,
            https_upgrade_warning: sanitized.https_upgrade_warning,
            cosmetic_css,
            snapshot,
        }
    }

    pub fn evaluate_subresource(
        &self,
        url: &str,
        resource_type: ResourceType,
    ) -> BlockDecision {
        let mut g = self.inner.lock().unwrap();
        let doc_url = g.current_url.clone();
        g.shields.evaluate_request(&RequestContext {
            url,
            document_url: &doc_url,
            resource_type,
        })
    }

    pub fn record_detected_stream(
        &self,
        url: &str,
        content_type: Option<&str>,
        content_length: Option<u64>,
        page_title: Option<&str>,
        headers: HashMap<String, String>,
    ) -> Option<DetectedStream> {
        let mut g = self.inner.lock().unwrap();
        let effective_title = page_title
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let t = g.page_title.trim();
                if t.is_empty() { None } else { Some(t) }
            });
        let stream = detect_media_stream(url, content_type, content_length, effective_title, headers)?;
        if let Some(existing) = g.detected_streams.iter_mut().find(|s| s.url == stream.url) {
            if stream.title.is_some() && existing.title.is_none() {
                existing.title = stream.title.clone();
            }
            if !stream.headers.is_empty() {
                existing.headers = stream.headers.clone();
            }
            return Some(existing.clone());
        }
        g.detected_streams.insert(0, stream.clone());
        if g.detected_streams.len() > 25 {
            g.detected_streams.truncate(25);
        }
        Some(stream)
    }

    pub fn get_detected_streams(&self) -> Vec<DetectedStream> {
        self.inner.lock().unwrap().detected_streams.clone()
    }

    pub fn set_page_title(&self, title: &str) {
        let mut g = self.inner.lock().unwrap();
        g.page_title = title.trim().to_owned();
    }

    pub fn toggle_site_shields(&self, host: &str, enabled: bool) -> BrowserSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.shields.set_site_shields_enabled(host, enabled);
        build_snapshot(&g)
    }

    pub fn set_global_shields(&self, enabled: bool) -> BrowserSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.shields.set_global_enabled(enabled);
        build_snapshot(&g)
    }

    pub fn export_ios_content_rules(&self) -> String {
        self.inner
            .lock()
            .unwrap()
            .shields
            .to_webkit_content_rule_list_json()
    }

    /// 1-tap Burn / Clear Session: wipes navigation history, detected streams,
    /// memory-only session headers, and blocked counters, returning to `about:blank`.
    pub fn burn_session(&self) -> BrowserSnapshot {
        let mut g = self.inner.lock().unwrap();
        g.shields.reset_page_stats();
        g.history.clear();
        g.history_idx = None;
        g.current_url = "about:blank".to_owned();
        g.current_host.clear();
        g.page_title.clear();
        g.https_upgrade_warning = false;
        g.stripped_params_last.clear();
        g.detected_streams.clear();
        g.proxy_blocked_reason = None;
        build_snapshot(&g)
    }
}

fn build_snapshot(g: &BrowserInner) -> BrowserSnapshot {
    let site_shields_enabled = if g.current_host.is_empty() {
        g.shields.is_global_enabled()
    } else {
        g.shields.is_shields_enabled_for_host(&g.current_host)
    };
    let can_go_back = g.history_idx.is_some_and(|i| i > 0);
    let can_go_forward = g
        .history_idx
        .is_some_and(|i| i + 1 < g.history.len());
    let cosmetic_css = if g.current_host.is_empty() {
        String::new()
    } else {
        g.shields.cosmetic_css_for_host(&g.current_host)
    };
    BrowserSnapshot {
        current_url: g.current_url.clone(),
        current_host: g.current_host.clone(),
        page_title: g.page_title.clone(),
        can_go_back,
        can_go_forward,
        global_shields_enabled: g.shields.is_global_enabled(),
        site_shields_enabled,
        blocked_count: g.shields.blocked_count(),
        https_upgrade_warning: g.https_upgrade_warning,
        stripped_params_last: g.stripped_params_last.clone(),
        detected_streams: g.detected_streams.clone(),
        proxy_blocked_reason: g.proxy_blocked_reason.clone(),
        cosmetic_css,
    }
}
