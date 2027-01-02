//! Pure-Rust local ad/tracker Shields engine, URL hygiene, pop-up/redirect
//! policy, fail-closed WebView proxy policy, and authorized unencrypted stream
//! sniffer for IntClip Mobile (Android & iOS).
//!
//! Zero telemetry, zero cloud lookups, zero OS-specific dependencies.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const BUNDLED_FILTER_LIST: &str = include_str!("../filters/default_easylist_privacy.txt");

/// Minimal JS snippet injected into the isolated browser WebView to block WebRTC
/// local/egress IP leaks.
pub const WEBRTC_GUARD_JS: &str = r#"(function(){
  try {
    const blocked = function(){ throw new Error("WebRTC disabled by IntClip privacy guard"); };
    for (const key of ["RTCPeerConnection","webkitRTCPeerConnection","mozRTCPeerConnection","RTCDataChannel"]) {
      if (key in window) {
        Object.defineProperty(window, key, { value: blocked, configurable: false, writable: false });
      }
    }
    if (navigator.mediaDevices && typeof navigator.mediaDevices.getUserMedia === "function") {
      navigator.mediaDevices.getUserMedia = function(){ return Promise.reject(new Error("Blocked by IntClip privacy guard")); };
    }
  } catch (_) {}
})();"#;

/// Lightweight isolated `<video>` / `<source>` / `fetch` / `XHR` stream sniffer
/// injected ONLY into the isolated browser WebView. Communicates exclusively
/// through a read-only `IntClipStreamBridge` message channel (never Tauri IPC).
pub const STREAM_SNIFFER_USER_SCRIPT: &str = r#"(function(){
  if (window.__intclipSnifferInstalled) return;
  window.__intclipSnifferInstalled = true;
  const emit = (url, kindHint) => {
    try {
      if (!url || typeof url !== "string") return;
      if (!/^https?:/i.test(url)) return;
      const lower = url.toLowerCase();
      if (lower.includes(".m3u8") || /\.(mp4|webm|m4v|mov|mkv)(?:$|[?#])/i.test(lower) || kindHint === "media") {
        const msg = JSON.stringify({ url: url, title: document.title || "" });
        if (window.IntClipStreamBridge && typeof window.IntClipStreamBridge.postMessage === "function") {
          window.IntClipStreamBridge.postMessage(msg);
        } else if (window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.intclipStreamBridge) {
          window.webkit.messageHandlers.intclipStreamBridge.postMessage(msg);
        }
      }
    } catch (_) {}
  };
  const scanMedia = () => {
    document.querySelectorAll("video, video source").forEach(el => {
      const src = el.currentSrc || el.src || el.getAttribute("src");
      if (src) emit(src, "media");
    });
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", scanMedia, { once: true });
  } else {
    scanMedia();
  }
  const origFetch = window.fetch;
  if (typeof origFetch === "function") {
    window.fetch = function(input) {
      try {
        const u = typeof input === "string" ? input : (input && input.url);
        if (u) emit(u, "");
      } catch (_) {}
      return origFetch.apply(this, arguments);
    };
  }
  const origOpen = XMLHttpRequest.prototype.open;
  XMLHttpRequest.prototype.open = function(_method, url) {
    try { if (typeof url === "string") emit(url, ""); } catch (_) {}
    return origOpen.apply(this, arguments);
  };
})();"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceType {
    Document,
    Subdocument,
    Script,
    Image,
    Stylesheet,
    XmlHttpRequest,
    Media,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestContext<'a> {
    pub url: &'a str,
    pub document_url: &'a str,
    pub resource_type: ResourceType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockDecision {
    pub blocked: bool,
    pub matched_rule: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NetworkRule {
    raw: String,
    is_exception: bool,
    domain: Option<String>,
    path_prefix: Option<String>,
    third_party_only: Option<bool>,
    resource_filter: Option<Vec<ResourceType>>,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CosmeticRule {
    selector: String,
    is_exception: bool,
    domains: Vec<String>,
    excluded_domains: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ShieldsEngine {
    global_enabled: bool,
    site_overrides: HashMap<String, bool>,
    domain_block_rules: HashMap<String, Vec<NetworkRule>>,
    domain_exception_rules: HashMap<String, Vec<NetworkRule>>,
    generic_block_rules: Vec<NetworkRule>,
    generic_exception_rules: Vec<NetworkRule>,
    cosmetic_rules: Vec<CosmeticRule>,
    blocked_count: u64,
    blocked_domains: HashMap<String, u64>,
}

impl Default for ShieldsEngine {
    fn default() -> Self {
        Self::with_bundled_lists()
    }
}

impl ShieldsEngine {
    /// Builds a [`ShieldsEngine`] preloaded with the bundled local EasyList + EasyPrivacy subset.
    pub fn with_bundled_lists() -> Self {
        Self::from_filter_text(BUNDLED_FILTER_LIST)
    }

    pub fn from_filter_text(text: &str) -> Self {
        let mut engine = Self {
            global_enabled: true,
            site_overrides: HashMap::new(),
            domain_block_rules: HashMap::new(),
            domain_exception_rules: HashMap::new(),
            generic_block_rules: Vec::new(),
            generic_exception_rules: Vec::new(),
            cosmetic_rules: Vec::new(),
            blocked_count: 0,
            blocked_domains: HashMap::new(),
        };
        engine.load_custom_rules(text);
        engine
    }

    pub fn load_custom_rules(&mut self, text: &str) {
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
                continue;
            }
            if let Some(cosmetic) = parse_cosmetic_rule(line) {
                self.cosmetic_rules.push(cosmetic);
                continue;
            }
            if let Some(rule) = parse_network_rule(line) {
                match (&rule.domain, rule.is_exception) {
                    (Some(dom), true) => self
                        .domain_exception_rules
                        .entry(dom.clone())
                        .or_default()
                        .push(rule),
                    (Some(dom), false) => self
                        .domain_block_rules
                        .entry(dom.clone())
                        .or_default()
                        .push(rule),
                    (None, true) => self.generic_exception_rules.push(rule),
                    (None, false) => self.generic_block_rules.push(rule),
                }
            }
        }
    }

    pub fn is_global_enabled(&self) -> bool {
        self.global_enabled
    }

    pub fn set_global_enabled(&mut self, enabled: bool) {
        self.global_enabled = enabled;
    }

    pub fn is_shields_enabled_for_host(&self, host: &str) -> bool {
        let clean = normalize_host(host);
        if let Some(&override_val) = self.site_overrides.get(&clean) {
            return override_val;
        }
        self.global_enabled
    }

    pub fn set_site_shields_enabled(&mut self, host: &str, enabled: bool) {
        let clean = normalize_host(host);
        if !clean.is_empty() {
            self.site_overrides.insert(clean, enabled);
        }
    }

    pub fn clear_site_override(&mut self, host: &str) {
        self.site_overrides.remove(&normalize_host(host));
    }

    pub fn blocked_count(&self) -> u64 {
        self.blocked_count
    }

    pub fn blocked_domains(&self) -> &HashMap<String, u64> {
        &self.blocked_domains
    }

    pub fn reset_page_stats(&mut self) {
        self.blocked_count = 0;
        self.blocked_domains.clear();
    }

    pub fn evaluate_request(&mut self, ctx: &RequestContext<'_>) -> BlockDecision {
        let doc_host = extract_host(ctx.document_url).unwrap_or_default();
        if !doc_host.is_empty() && !self.is_shields_enabled_for_host(&doc_host) {
            return BlockDecision {
                blocked: false,
                matched_rule: None,
                reason: None,
            };
        }
        if doc_host.is_empty() && !self.global_enabled {
            return BlockDecision {
                blocked: false,
                matched_rule: None,
                reason: None,
            };
        }
        let Some(req_host) = extract_host(ctx.url) else {
            return BlockDecision {
                blocked: false,
                matched_rule: None,
                reason: None,
            };
        };
        let req_path = extract_path_and_query(ctx.url);
        let is_third_party = !doc_host.is_empty() && !same_site_host(&req_host, &doc_host);

        // 1. Check exception rules (`@@`) first.
        for candidate in domain_suffixes(&req_host) {
            if let Some(rules) = self.domain_exception_rules.get(candidate) {
                for r in rules {
                    if rule_matches(r, &req_host, req_path, &doc_host, is_third_party, ctx.resource_type) {
                        return BlockDecision {
                            blocked: false,
                            matched_rule: Some(r.raw.clone()),
                            reason: Some("Allowed by exception rule".to_owned()),
                        };
                    }
                }
            }
        }
        for r in &self.generic_exception_rules {
            if rule_matches(r, &req_host, req_path, &doc_host, is_third_party, ctx.resource_type) {
                return BlockDecision {
                    blocked: false,
                    matched_rule: Some(r.raw.clone()),
                    reason: Some("Allowed by exception rule".to_owned()),
                };
            }
        }

        // 2. Check domain-indexed and generic block rules.
        for candidate in domain_suffixes(&req_host) {
            if let Some(rules) = self.domain_block_rules.get(candidate) {
                for r in rules {
                    if rule_matches(r, &req_host, req_path, &doc_host, is_third_party, ctx.resource_type) {
                        self.blocked_count += 1;
                        *self.blocked_domains.entry(req_host.clone()).or_insert(0) += 1;
                        return BlockDecision {
                            blocked: true,
                            matched_rule: Some(r.raw.clone()),
                            reason: Some(format!("Blocked tracker/ad domain: {req_host}")),
                        };
                    }
                }
            }
        }
        for r in &self.generic_block_rules {
            if rule_matches(r, &req_host, req_path, &doc_host, is_third_party, ctx.resource_type) {
                self.blocked_count += 1;
                *self.blocked_domains.entry(req_host.clone()).or_insert(0) += 1;
                return BlockDecision {
                    blocked: true,
                    matched_rule: Some(r.raw.clone()),
                    reason: Some(format!("Blocked ad/tracker resource: {req_host}")),
                };
            }
        }

        BlockDecision {
            blocked: false,
            matched_rule: None,
            reason: None,
        }
    }

    /// Generates local cosmetic CSS hiding ad slots for `host`, honoring `#@#` exceptions.
    pub fn cosmetic_css_for_host(&self, host: &str) -> String {
        let clean = normalize_host(host);
        if !self.is_shields_enabled_for_host(&clean) {
            return String::new();
        }
        let mut exceptions = HashSet::new();
        for rule in &self.cosmetic_rules {
            if rule.is_exception && cosmetic_applies_to_host(rule, &clean) {
                exceptions.insert(rule.selector.as_str());
            }
        }
        let mut selectors = Vec::new();
        let mut seen = HashSet::new();
        for rule in &self.cosmetic_rules {
            if !rule.is_exception
                && !exceptions.contains(rule.selector.as_str())
                && cosmetic_applies_to_host(rule, &clean)
                && seen.insert(rule.selector.as_str())
            {
                selectors.push(rule.selector.as_str());
            }
        }
        if selectors.is_empty() {
            return String::new();
        }
        format!("{} {{ display: none !important; }}", selectors.join(", "))
    }

    /// Compiles active network & cosmetic rules into Safari / iOS `WKContentRuleList` JSON.
    pub fn to_webkit_content_rule_list_json(&self) -> String {
        let mut out: Vec<Value> = Vec::new();
        for rules in self.domain_block_rules.values() {
            for rule in rules {
                if let Some(dom) = &rule.domain {
                    let escaped = dom.replace('.', "\\.");
                    let mut trigger = json!({
                        "url-filter": format!("^https?://([^/]+\\.)?{escaped}([:/]|$)")
                    });
                    if let Some(true) = rule.third_party_only {
                        trigger["load-type"] = json!(["third-party"]);
                    }
                    out.push(json!({
                        "trigger": trigger,
                        "action": { "type": "block" }
                    }));
                }
            }
        }
        let mut generic_selectors = Vec::new();
        for rule in &self.cosmetic_rules {
            if !rule.is_exception && rule.domains.is_empty() {
                generic_selectors.push(rule.selector.as_str());
            }
        }
        if !generic_selectors.is_empty() {
            out.push(json!({
                "trigger": { "url-filter": ".*" },
                "action": {
                    "type": "css-display-none",
                    "selector": generic_selectors.join(", ")
                }
            }));
        }
        serde_json::to_string(&out).unwrap_or_else(|_| "[]".to_owned())
    }
}

fn cosmetic_applies_to_host(rule: &CosmeticRule, host: &str) -> bool {
    if rule
        .excluded_domains
        .iter()
        .any(|d| host_matches_domain(host, d))
    {
        return false;
    }
    if rule.domains.is_empty() {
        return true;
    }
    rule.domains.iter().any(|d| host_matches_domain(host, d))
}

fn parse_cosmetic_rule(line: &str) -> Option<CosmeticRule> {
    let (is_exception, idx) = if let Some(pos) = line.find("#@#") {
        (true, pos)
    } else if let Some(pos) = line.find("##") {
        (false, pos)
    } else {
        return None;
    };
    let domain_part = line[..idx].trim();
    let sep_len = if is_exception { 3 } else { 2 };
    let selector = line[idx + sep_len..].trim();
    if selector.is_empty() {
        return None;
    }
    let mut domains = Vec::new();
    let mut excluded_domains = Vec::new();
    if !domain_part.is_empty() {
        for item in domain_part.split(',') {
            let trimmed = item.trim();
            if let Some(ex) = trimmed.strip_prefix('~') {
                excluded_domains.push(normalize_host(ex));
            } else if !trimmed.is_empty() {
                domains.push(normalize_host(trimmed));
            }
        }
    }
    Some(CosmeticRule {
        selector: selector.to_owned(),
        is_exception,
        domains,
        excluded_domains,
    })
}

fn parse_network_rule(raw_line: &str) -> Option<NetworkRule> {
    let (is_exception, body) = if let Some(rest) = raw_line.strip_prefix("@@") {
        (true, rest)
    } else {
        (false, raw_line)
    };
    let (pattern, opts) = match body.split_once('$') {
        Some((p, o)) => (p.trim(), Some(o.trim())),
        None => (body.trim(), None),
    };
    if pattern.is_empty() {
        return None;
    }

    let mut third_party_only = None;
    let mut resource_filter: Option<Vec<ResourceType>> = None;
    let mut include_domains = Vec::new();
    let mut exclude_domains = Vec::new();

    if let Some(opt_str) = opts {
        for opt in opt_str.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match opt {
                "third-party" | "3p" => third_party_only = Some(true),
                "~third-party" | "first-party" | "1p" => third_party_only = Some(false),
                "script" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::Script),
                "image" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::Image),
                "subdocument" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::Subdocument),
                "xmlhttprequest" | "xhr" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::XmlHttpRequest),
                "stylesheet" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::Stylesheet),
                "media" => resource_filter
                    .get_or_insert_with(Vec::new)
                    .push(ResourceType::Media),
                _ if opt.starts_with("domain=") => {
                    let list = &opt["domain=".len()..];
                    for d in list.split('|') {
                        let d = d.trim();
                        if let Some(ex) = d.strip_prefix('~') {
                            exclude_domains.push(normalize_host(ex));
                        } else if !d.is_empty() {
                            include_domains.push(normalize_host(d));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let clean_pat = pattern.trim_end_matches('^');
    if let Some(after_pipes) = clean_pat.strip_prefix("||") {
        if let Some(wildcard_path) = after_pipes.strip_prefix("*/") {
            return Some(NetworkRule {
                raw: raw_line.to_owned(),
                is_exception,
                domain: None,
                path_prefix: Some(format!("/{wildcard_path}")),
                third_party_only,
                resource_filter,
                include_domains,
                exclude_domains,
            });
        }
        let (dom, path) = match after_pipes.find('/') {
            Some(idx) => (&after_pipes[..idx], Some(after_pipes[idx..].to_owned())),
            None => (after_pipes, None),
        };
        let norm_dom = normalize_host(dom);
        if norm_dom.is_empty() || norm_dom.contains('*') {
            return None;
        }
        return Some(NetworkRule {
            raw: raw_line.to_owned(),
            is_exception,
            domain: Some(norm_dom),
            path_prefix: path,
            third_party_only,
            resource_filter,
            include_domains,
            exclude_domains,
        });
    }

    Some(NetworkRule {
        raw: raw_line.to_owned(),
        is_exception,
        domain: None,
        path_prefix: Some(clean_pat.to_owned()),
        third_party_only,
        resource_filter,
        include_domains,
        exclude_domains,
    })
}

fn rule_matches(
    rule: &NetworkRule,
    req_host: &str,
    req_path: &str,
    doc_host: &str,
    is_third_party: bool,
    resource_type: ResourceType,
) -> bool {
    if let Some(tp) = rule.third_party_only {
        if tp != is_third_party {
            return false;
        }
    }
    if let Some(types) = &rule.resource_filter {
        if !types.contains(&resource_type) {
            return false;
        }
    }
    if !rule.exclude_domains.is_empty()
        && !doc_host.is_empty()
        && rule
            .exclude_domains
            .iter()
            .any(|d| host_matches_domain(doc_host, d))
    {
        return false;
    }
    if !rule.include_domains.is_empty()
        && (doc_host.is_empty()
            || !rule
                .include_domains
                .iter()
                .any(|d| host_matches_domain(doc_host, d)))
    {
        return false;
    }
    if let Some(dom) = &rule.domain {
        if !host_matches_domain(req_host, dom) {
            return false;
        }
    }
    if let Some(prefix) = &rule.path_prefix {
        if !req_path.to_ascii_lowercase().contains(&prefix.to_ascii_lowercase()) {
            return false;
        }
    }
    true
}

fn normalize_host(host: &str) -> String {
    host.trim()
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

fn extract_host(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    let after_scheme = trimmed.split_once("://").map(|(_, rest)| rest)?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    let host = if host_port.starts_with('[') {
        host_port.split(']').next()?.trim_start_matches('[')
    } else {
        host_port.split(':').next()?
    };
    let clean = normalize_host(host);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

fn extract_path_and_query(raw_url: &str) -> &str {
    let Some((_, after_scheme)) = raw_url.trim().split_once("://") else {
        return "";
    };
    match after_scheme.find('/') {
        Some(idx) => &after_scheme[idx..],
        None => "/",
    }
}

fn domain_suffixes(host: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut current = host;
    loop {
        if !current.is_empty() {
            out.push(current);
        }
        match current.find('.') {
            Some(idx) => current = &current[idx + 1..],
            None => break,
        }
    }
    out
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    host == domain
        || (host.len() > domain.len()
            && host.ends_with(domain)
            && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
}

fn same_site_host(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    host_matches_domain(a, b) || host_matches_domain(b, a)
}

/// Result of sanitizing a browser navigation URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SanitizedUrl {
    pub url: String,
    pub host: String,
    pub stripped_params: Vec<String>,
    pub https_upgrade_warning: bool,
}

const TRACKING_EXACT_PARAMS: &[&str] = &[
    "fbclid",
    "gclid",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "igshid",
    "si",
    "mc_cid",
    "mc_eid",
    "yclid",
    "ref_src",
    "ref_url",
    "_hsenc",
    "_hsmi",
    "spm",
    "vero_id",
    "oly_enc_id",
    "oly_anon_id",
];

/// Strips common tracking query parameters and flags plaintext `http://` URLs.
pub fn sanitize_navigation_url(raw: &str) -> Result<SanitizedUrl, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("about:blank") {
        return Ok(SanitizedUrl {
            url: "about:blank".to_owned(),
            host: String::new(),
            stripped_params: Vec::new(),
            https_upgrade_warning: false,
        });
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let lower_scheme = with_scheme
        .split_once("://")
        .map(|(s, _)| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(lower_scheme.as_str(), "http" | "https") {
        return Err(format!("Unsupported URL scheme: {lower_scheme}"));
    }
    let host = extract_host(&with_scheme).ok_or_else(|| "URL must include a valid host.".to_owned())?;
    let https_upgrade_warning = lower_scheme == "http";

    let (without_frag, frag) = match with_scheme.split_once('#') {
        Some((pre, f)) => (pre, Some(f)),
        None => (with_scheme.as_str(), None),
    };
    let (base, query) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };

    let mut stripped = Vec::new();
    let mut kept = Vec::new();
    if let Some(q) = query {
        for pair in q.split('&').filter(|s| !s.is_empty()) {
            let key = pair.split('=').next().unwrap_or("");
            let key_lower = key.to_ascii_lowercase();
            let is_tracker = key_lower.starts_with("utm_")
                || TRACKING_EXACT_PARAMS.contains(&key_lower.as_str());
            if is_tracker {
                stripped.push(key.to_owned());
            } else {
                kept.push(pair);
            }
        }
    }

    let mut clean_url = base.to_owned();
    if !kept.is_empty() {
        clean_url.push('?');
        clean_url.push_str(&kept.join("&"));
    }
    if let Some(f) = frag {
        clean_url.push('#');
        clean_url.push_str(f);
    }

    Ok(SanitizedUrl {
        url: clean_url,
        host,
        stripped_params: stripped,
        https_upgrade_warning,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NavigationDecision {
    pub allowed: bool,
    pub reason: Option<String>,
}

const KNOWN_POPUNDER_REDIRECT_DOMAINS: &[&str] = &[
    "popads.net",
    "popcash.net",
    "propellerads.com",
    "adsterra.com",
    "hilltopads.net",
    "onclickalgo.com",
    "exoclick.com",
];

/// Enforces pop-up and external scheme redirect blocking (`intent://`, `market://`, etc.).
pub fn check_navigation_policy(
    raw_url: &str,
    is_new_window: bool,
    shields_enabled: bool,
) -> NavigationDecision {
    let trimmed = raw_url.trim();
    if is_new_window && shields_enabled {
        return NavigationDecision {
            allowed: false,
            reason: Some("Blocked pop-up / new window request.".to_owned()),
        };
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return NavigationDecision {
            allowed: true,
            reason: None,
        };
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return NavigationDecision {
            allowed: false,
            reason: Some("Blocked redirect to external/unsupported URL scheme.".to_owned()),
        };
    }
    if shields_enabled {
        if let Some(host) = extract_host(trimmed) {
            if KNOWN_POPUNDER_REDIRECT_DOMAINS
                .iter()
                .any(|d| host_matches_domain(&host, d))
            {
                return NavigationDecision {
                    allowed: false,
                    reason: Some(format!("Blocked ad-redirect domain: {host}")),
                };
            }
        }
    }
    NavigationDecision {
        allowed: true,
        reason: None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StreamKind {
    Hls,
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedStream {
    pub url: String,
    pub kind: StreamKind,
    pub title: Option<String>,
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    pub headers: HashMap<String, String>,
}

const MIN_DIRECT_SNIFF_BYTES: u64 = 262_144;

/// Detects authorized unencrypted HLS (`.m3u8`) or direct video streams while
/// rejecting DRM/license endpoints and tiny media segments.
pub fn detect_media_stream(
    url: &str,
    content_type: Option<&str>,
    content_length: Option<u64>,
    page_title: Option<&str>,
    headers: HashMap<String, String>,
) -> Option<DetectedStream> {
    let trimmed = url.trim();
    let lower_url = trimmed.to_ascii_lowercase();
    if !(lower_url.starts_with("https://") || lower_url.starts_with("http://")) {
        return None;
    }
    // Reject DRM / encrypted DASH / license endpoints.
    if lower_url.contains("widevine")
        || lower_url.contains("playready")
        || lower_url.contains("fairplay")
        || lower_url.contains("clearkey")
        || lower_url.contains("/license")
        || lower_url.contains("drm=")
        || lower_url.contains(".mpd")
    {
        return None;
    }

    let path_only = lower_url.split(['?', '#']).next().unwrap_or(&lower_url);
    if path_only.ends_with(".ts")
        || path_only.ends_with(".m4s")
        || path_only.ends_with(".cmfv")
        || path_only.ends_with(".cmfa")
        || path_only.ends_with(".vtt")
        || path_only.ends_with(".srt")
        || path_only.ends_with(".key")
    {
        return None;
    }

    let ct_lower = content_type
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase())
        .unwrap_or_default();

    let is_hls = path_only.ends_with(".m3u8")
        || ct_lower == "application/vnd.apple.mpegurl"
        || ct_lower == "application/x-mpegurl"
        || ct_lower == "audio/mpegurl";

    let is_direct_ext = path_only.ends_with(".mp4")
        || path_only.ends_with(".webm")
        || path_only.ends_with(".m4v")
        || path_only.ends_with(".mov")
        || path_only.ends_with(".mkv");
    let is_direct_mime = ct_lower.starts_with("video/");
    let is_direct = !is_hls && (is_direct_ext || is_direct_mime);

    if !is_hls && !is_direct {
        return None;
    }
    if is_direct {
        if let Some(len) = content_length {
            if len > 0 && len < MIN_DIRECT_SNIFF_BYTES {
                return None;
            }
        }
    }

    let title = page_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(DetectedStream {
        url: trimmed.to_owned(),
        kind: if is_hls { StreamKind::Hls } else { StreamKind::Direct },
        title,
        content_type: content_type.map(str::to_owned),
        content_length,
        headers,
    })
}

/// Returns `true` when an HLS manifest declares DRM or key encryption (`#EXT-X-KEY`
/// other than `METHOD=NONE`, or `#EXT-X-SESSION-KEY`).
pub fn manifest_contains_drm_or_encryption(m3u8_text: &str) -> bool {
    for raw in m3u8_text.lines() {
        let line = raw.trim();
        if line.starts_with("#EXT-X-SESSION-KEY:") {
            return true;
        }
        if let Some(attrs) = line.strip_prefix("#EXT-X-KEY:") {
            let upper = attrs.to_ascii_uppercase();
            if !upper.contains("METHOD=NONE") {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProxyEnforcementConfig {
    pub use_proxy: bool,
    pub proxy_url: Option<String>,
    pub webview_proxy_supported: bool,
}

/// Enforces fail-closed WebView proxy policy: if proxy mode is enabled but no valid
/// proxy URL is configured or the OS WebView cannot enforce proxies (e.g. Android
/// WebView without ProxyController or iOS < 17), browsing MUST be blocked.
pub fn check_webview_proxy_policy(cfg: &ProxyEnforcementConfig) -> Result<(), String> {
    if !cfg.use_proxy {
        return Ok(());
    }
    let raw = cfg
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "Proxy mode is enabled, but no proxy URL is configured. Browsing blocked to prevent IP leak."
                .to_owned()
        })?;
    let lower = raw.to_ascii_lowercase();
    if !(lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("socks5://")
        || lower.starts_with("socks5h://"))
    {
        return Err("Configured proxy URL uses an unsupported scheme. Browsing blocked.".to_owned());
    }
    if !cfg.webview_proxy_supported {
        return Err(
            "WebView proxy enforcement is unavailable on this OS/WebView version. Browsing blocked to prevent real IP leak."
                .to_owned(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_shields_blocks_trackers_honors_exceptions_and_site_toggle() {
        let mut engine = ShieldsEngine::with_bundled_lists();

        // Third-party tracker is blocked.
        let ad = engine.evaluate_request(&RequestContext {
            url: "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js",
            document_url: "https://example.org/watch",
            resource_type: ResourceType::Script,
        });
        assert!(ad.blocked);
        assert_eq!(engine.blocked_count(), 1);

        // First-party request to facebook.net is allowed because rule is $third-party,
        // while third-party connect.facebook.net is blocked.
        let fb_1p = engine.evaluate_request(&RequestContext {
            url: "https://facebook.net/sdk.js",
            document_url: "https://facebook.net/home",
            resource_type: ResourceType::Script,
        });
        assert!(!fb_1p.blocked);
        let fb_3p = engine.evaluate_request(&RequestContext {
            url: "https://connect.facebook.net/en_US/sdk.js",
            document_url: "https://example.org/article",
            resource_type: ResourceType::Script,
        });
        assert!(fb_3p.blocked);
        assert_eq!(engine.blocked_count(), 2);

        // Per-site toggle disables blocking on example.org without changing global state.
        engine.set_site_shields_enabled("example.org", false);
        let disabled = engine.evaluate_request(&RequestContext {
            url: "https://www.google-analytics.com/analytics.js",
            document_url: "https://example.org/watch",
            resource_type: ResourceType::Script,
        });
        assert!(!disabled.blocked);
        assert!(engine.is_global_enabled());

        // Exception rule overrides block rule.
        engine.load_custom_rules("@@||google-analytics.com^$domain=trusted.example");
        let excepted = engine.evaluate_request(&RequestContext {
            url: "https://www.google-analytics.com/analytics.js",
            document_url: "https://trusted.example/page",
            resource_type: ResourceType::Script,
        });
        assert!(!excepted.blocked);
    }

    #[test]
    fn cosmetic_css_and_ios_webkit_rule_export_work() {
        let mut engine = ShieldsEngine::with_bundled_lists();
        engine.load_custom_rules("example.org#@#.ad-banner");

        let css_other = engine.cosmetic_css_for_host("news.test");
        assert!(css_other.contains(".ad-banner"));
        assert!(css_other.contains("display: none !important;"));

        let css_exempt = engine.cosmetic_css_for_host("example.org");
        assert!(!css_exempt.contains(".ad-banner"));
        assert!(css_exempt.contains(".sticky-ad"));

        let webkit_json = engine.to_webkit_content_rule_list_json();
        let parsed: Value = serde_json::from_str(&webkit_json).unwrap();
        let arr = parsed.as_array().unwrap();
        assert!(!arr.is_empty());
        assert!(arr.iter().any(|r| r["action"]["type"] == "block"));
        assert!(arr.iter().any(|r| r["action"]["type"] == "css-display-none"));
    }

    #[test]
    fn url_hygiene_strips_trackers_and_blocks_popups_and_external_redirects() {
        let clean = sanitize_navigation_url(
            "http://example.com/watch?v=123&utm_source=x&fbclid=abc&si=xyz#t=10",
        )
        .unwrap();
        assert_eq!(clean.url, "http://example.com/watch?v=123#t=10");
        assert_eq!(clean.host, "example.com");
        assert_eq!(clean.stripped_params, vec!["utm_source", "fbclid", "si"]);
        assert!(clean.https_upgrade_warning);

        assert!(!check_navigation_policy("https://example.com/pop", true, true).allowed);
        assert!(!check_navigation_policy("intent://open/#Intent;end", false, true).allowed);
        assert!(!check_navigation_policy("market://details?id=x", false, true).allowed);
        assert!(!check_navigation_policy("https://track.popads.net/go", false, true).allowed);
        assert!(check_navigation_policy("https://cdn.example.com/video", false, true).allowed);
    }

    #[test]
    fn stream_sniffer_detects_hls_and_direct_and_rejects_drm() {
        let mut headers = HashMap::new();
        headers.insert("Referer".into(), "https://example.com/".into());

        let hls = detect_media_stream(
            "https://cdn.example.com/live/master.m3u8?token=abc",
            Some("application/vnd.apple.mpegurl"),
            None,
            Some("Sample Stream"),
            headers.clone(),
        )
        .unwrap();
        assert_eq!(hls.kind, StreamKind::Hls);

        let direct = detect_media_stream(
            "https://cdn.example.com/videoplayback?mime=video/mp4",
            Some("video/mp4"),
            Some(5_000_000),
            Some("Direct MP4"),
            headers.clone(),
        )
        .unwrap();
        assert_eq!(direct.kind, StreamKind::Direct);

        // Tiny preview or segment is ignored.
        assert!(
            detect_media_stream(
                "https://cdn.example.com/seg-01.ts",
                Some("video/mp2t"),
                Some(2_000_000),
                None,
                headers.clone(),
            )
            .is_none()
        );
        assert!(
            detect_media_stream(
                "https://cdn.example.com/preview.mp4",
                Some("video/mp4"),
                Some(50_000),
                None,
                headers.clone(),
            )
            .is_none()
        );

        // DRM / DASH / license endpoints are rejected.
        assert!(
            detect_media_stream(
                "https://drm.example.com/widevine/license",
                Some("application/octet-stream"),
                None,
                None,
                headers,
            )
            .is_none()
        );
        assert!(manifest_contains_drm_or_encryption(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"https://k.test/k\"\n"
        ));
        assert!(!manifest_contains_drm_or_encryption(
            "#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4.0,\n0.ts\n"
        ));
    }

    #[test]
    fn webview_proxy_policy_fails_closed() {
        assert!(check_webview_proxy_policy(&ProxyEnforcementConfig {
            use_proxy: false,
            proxy_url: None,
            webview_proxy_supported: false,
        })
        .is_ok());

        assert!(check_webview_proxy_policy(&ProxyEnforcementConfig {
            use_proxy: true,
            proxy_url: None,
            webview_proxy_supported: true,
        })
        .is_err());

        assert!(check_webview_proxy_policy(&ProxyEnforcementConfig {
            use_proxy: true,
            proxy_url: Some("socks5h://127.0.0.1:9050".into()),
            webview_proxy_supported: false,
        })
        .is_err());

        assert!(check_webview_proxy_policy(&ProxyEnforcementConfig {
            use_proxy: true,
            proxy_url: Some("http://127.0.0.1:8080".into()),
            webview_proxy_supported: true,
        })
        .is_ok());
    }
}
