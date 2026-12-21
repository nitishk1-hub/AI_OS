//! Web/browser automation tool — the OS's automated browsing surface.
//!
//! Legal design is HARDCODED, not configurable-away:
//!   * robots.txt is fetched and enforced per host (Disallow blocks the fetch)
//!   * http/https only; no exotic schemes, no file://, no gopher://
//!   * honest User-Agent identifying AivonOS
//!   * hard response size + time caps (no resource abuse)
//!
//! Browser semantics: one persistent ureq Agent => cookies survive across
//! calls, so the agent can log in, navigate, and submit forms like a user
//! would — always within the robots + capability policy above.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

use aivon_core::{clip, Capability, Tool, ToolError, ToolManifest};

const UA: &str = "AivonOS-Web/1.0 (autonomous OS agent; honors robots.txt)";
const DEFAULT_MAX_BYTES: usize = 262_144; // 256 KiB
const MAX_BYTES_CEILING: usize = 1_048_576; // 1 MiB hard cap
const TIMEOUT_MS: u64 = 10_000;

pub struct WebTool {
    /// Mutex so op=reset can swap in a fresh agent (cleared cookie jar)
    /// through &self. ureq::Agent is cloneable; clone out per request.
    agent: Mutex<ureq::Agent>,
    /// host -> parsed Disallow prefixes from robots.txt (None = not fetched/none)
    robots: Mutex<HashMap<String, Option<Vec<String>>>>,
    allow_private: bool,
}

impl WebTool {
    pub fn new(allow_private: bool) -> WebTool {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_millis(TIMEOUT_MS))
            .user_agent(UA)
            .build();
        WebTool { agent: Mutex::new(agent), robots: Mutex::new(HashMap::new()), allow_private }
    }

    fn agent(&self) -> ureq::Agent {
        self.agent.lock().unwrap().clone()
    }

    fn reset_session(&self) {
        self.robots.lock().unwrap().clear();
        *self.agent.lock().unwrap() = ureq::AgentBuilder::new()
            .timeout(Duration::from_millis(TIMEOUT_MS))
            .user_agent(UA)
            .build();
    }
}

fn split_url(url: &str) -> Option<(String, String, u16, String)> {
    // returns (scheme, host, port, path-with-query)
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(authority_end);
    let path = if path.is_empty() { "/" } else { path };
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            (h.to_string(), p.parse::<u16>().unwrap_or(80))
        }
        _ => (authority.to_string(), if scheme == "https" { 443 } else { 80 }),
    };
    Some((scheme, host.to_ascii_lowercase(), port, path.to_string()))
}

fn is_private_host(host: &str) -> bool {
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    let octets: Vec<u32> = host.split('.').filter_map(|p| p.parse().ok()).collect();
    if octets.len() != 4 {
        return false;
    }
    let [a, b, ..] = [octets[0], octets[1]];
    a == 10 || a == 127 || (a == 0) || (a == 100 && (192..=199).contains(&b)) || (a == 169 && b == 254)
        || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

impl Tool for WebTool {
    fn manifest(&self) -> ToolManifest {
        ToolManifest {
            name: "web".into(),
            description: "Automated browsing: fetch pages (cookies persist across calls), list links/forms, submit forms, check robots. http/https only, robots.txt enforced, size-capped. Legal: this tool must never be used to bypass access controls, scrape against robots.txt, or collect personal data.".into(),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "op": {"enum": ["fetch","links","forms","submit","robots","reset"]},
                    "url": {"type": "string", "description": "http(s) URL"},
                    "fields": {"type": "object", "description": "form fields for op=submit"},
                    "max_bytes": {"type": "integer"}
                },
                "required": ["op"]
            }),
            max_use: vec![Capability::Device { what: "web".into() }],
        }
    }

    fn required_for(&self, _args: &Value) -> Result<Vec<Capability>, ToolError> {
        Ok(vec![Capability::Device { what: "web".into() }])
    }

    fn invoke(&self, args: Value) -> Result<Value, ToolError> {
        let op = args.get("op").and_then(Value::as_str).unwrap_or("fetch");
        if op == "reset" {
            self.reset_session();
            return Ok(json!({"ok": true, "session": "cleared"}));
        }
        let url = args.get("url").and_then(Value::as_str).ok_or_else(|| ToolError::Denied("url required".into()))?;

        let (scheme, host, port, path) = split_url(url).ok_or_else(|| ToolError::Denied("only http/https URLs allowed".into()))?;
        if !self.allow_private && is_private_host(&host) {
            return Err(ToolError::Denied("private/loopback hosts blocked by policy".into()));
        }
        if !(80..=65535).contains(&port) {
            return Err(ToolError::Denied("invalid port".into()));
        }

        // --- hardcoded legal gate: robots.txt ---
        if !self.robots_allow(&host, port, &path)? {
            return Err(ToolError::Denied(format!(
                "robots.txt disallows {path} for {host} — AivonOS honors robots.txt by policy; do not retry"
            )));
        }

        let max_bytes = args
            .get("max_bytes")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(MAX_BYTES_CEILING))
            .unwrap_or(DEFAULT_MAX_BYTES);

        let ps = port_spec(port);
        let full = format!("{scheme}://{host}{ps}{path}");
        let agent = self.agent();
        let send = |req: ureq::Request| -> Result<(u16, String, String), ToolError> {
            let resp = req.call().map_err(|e| ToolError::Denied(format!("request failed: {}", clip(e.to_string(), 160))))?;
            let status = resp.status();
            let ctype = resp.header("content-type").unwrap_or("").to_string();
            let mut buf = Vec::new();
            resp.into_reader().take(max_bytes as u64).read_to_end(&mut buf)
                .map_err(|e| ToolError::Denied(format!("read failed: {e}")))?;
            Ok((status, ctype, String::from_utf8_lossy(&buf).to_string()))
        };

        match op {
            "fetch" => {
                let (status, ctype, body) = send(agent.get(&full))?;
                Ok(json!({
                    "status": status,
                    "url": full,
                    "content_type": ctype,
                    "bytes": body.len(),
                    "text": extract_text(&body),
                }))
            }
            "links" => {
                let (_status, _ctype, body) = send(agent.get(&full))?;
                Ok(json!({"url": full, "links": extract_links(&body)}))
            }
            "forms" => {
                let (_status, _ctype, body) = send(agent.get(&full))?;
                Ok(json!({"url": full, "forms": extract_forms(&body)}))
            }
            "submit" => {
                let fields = args.get("fields").and_then(Value::as_object).ok_or_else(|| ToolError::Denied("fields object required".into()))?;
                let form: Vec<String> = fields.iter().map(|(k, v)| format!("{k}={}", url_encode(&v.to_string()))).collect();
                let payload = form.join("&");
                let req = agent.post(&full).set("Content-Type", "application/x-www-form-urlencoded");
                let (status, ctype, body) = match req.send_string(&payload) {
                    Ok(resp) => {
                        let status = resp.status();
                        let ctype = resp.header("content-type").unwrap_or("").to_string();
                        let text: String = resp.into_string().unwrap_or_default();
                        let text = clip(text, max_bytes);
                        (status, ctype, text)
                    }
                    Err(e) => return Err(ToolError::Denied(format!("submit failed: {}", clip(e.to_string(), 160)))),
                };
                Ok(json!({"status": status, "url": full, "content_type": ctype, "text": extract_text(&body)}))
            }
            "robots" => {
                let rules = self.robots_allow(&host, port, &path)?;
                Ok(json!({"host": host, "port": port, "path": path, "allowed": rules}))
            }
            other => Err(ToolError::Denied(format!("unknown op: {other}"))),
        }
    }
}

fn port_spec(port: u16) -> String {
    if port == 80 { String::new() } else { format!(":{port}") }
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Fetch + cache robots.txt; enforce Disallow for the wildcard UA group.
/// Hardcoded: there is no config flag to disable this.
impl WebTool {
    fn robots_allow(&self, host: &str, port: u16, path: &str) -> Result<bool, ToolError> {
        let cache_key = format!("{host}:{port}");
        let cached = self.robots.lock().unwrap().get(&cache_key).cloned();
        let disallows: Option<Vec<String>> = match cached {
            Some(v) => v,
            None => {
                let ps = port_spec(port);
                let scheme = if port == 443 { "https" } else { "http" };
                let url = format!("{scheme}://{host}{ps}/robots.txt");
                let rules = match self.agent().get(&url).call() {
                    Ok(resp) => {
                        let mut buf = Vec::new();
                        let _ = resp.into_reader().take(65_536).read_to_end(&mut buf);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        Some(parse_robots_disallow(&text))
                    }
                    Err(_) => None, // no robots.txt (or unreachable) => allowed, standard practice
                };
                self.robots.lock().unwrap().insert(cache_key, rules.clone());
                rules
            }
        };
        let Some(rules) = disallows else { return Ok(true) };
        for d in &rules {
            if !d.is_empty() && path.starts_with(d.as_str()) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn parse_robots_disallow(text: &str) -> Vec<String> {
    let mut in_wildcard = false;
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let Some((k, v)) = line.split_once(':') else { continue };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_string();
        if key == "user-agent" {
            in_wildcard = val == "*";
        } else if key == "disallow" && in_wildcard && !val.is_empty() {
            out.push(val);
        }
    }
    out
}

/// Crude but dependency-free HTML -> readable text.
fn extract_text(html: &str) -> String {
    let mut s = html.to_string();
    for tag in ["script", "style", "noscript", "svg", "head"] {
        s = strip_block(&s, tag);
    }
    // comments
    while let (Some(a), Some(b)) = (s.find("<!--"), s.find("-->")) {
        if b > a {
            s = format!("{}{}", &s[..a], &s[b + 3..]);
        } else {
            break;
        }
    }
    // tags
    let mut out = String::with_capacity(s.len() / 2);
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");
    let mut collapsed = String::with_capacity(out.len());
    let mut last_space = true;
    for c in out.chars() {
        if c.is_whitespace() {
            if !last_space {
                collapsed.push(' ');
                last_space = true;
            }
        } else {
            collapsed.push(c);
            last_space = false;
        }
    }
    clip(collapsed.trim().to_string(), 20_000)
}

fn strip_block(s: &str, tag: &str) -> String {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let Some(start) = find_tag_start(rest, &open) else { out.push_str(rest); break };
        out.push_str(&rest[..start]);
        rest = &rest[start + open.len()..];
        // skip to closing '>'
        if let Some(gt) = rest.find('>') {
            rest = &rest[gt + 1..];
        } else {
            break;
        }
        // find matching close (non-nested; good enough for script/style)
        if let Some(end) = find_case_insensitive(rest, &close) {
            rest = &rest[end + close.len()..];
        }
    }
    out
}

fn find_tag_start(hay: &str, needle: &str) -> Option<usize> {
    find_case_insensitive(hay, needle)
}

fn find_case_insensitive(hay: &str, needle: &str) -> Option<usize> {
    let h = hay.to_ascii_lowercase();
    let n = needle.to_ascii_lowercase();
    h.find(&n)
}

/// Extract <a href> pairs.
fn extract_links(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while pos < lower.len() {
        let Some(rel) = lower[pos..].find("<a") else { break };
        let a = pos + rel;
        let Some(gt) = lower[a..].find('>') else { break };
        let Some(close) = lower[a..].find("</a>") else { break };
        let tag = &lower[a..a + gt];
        let href = attr(tag, "href").unwrap_or_default();
        if href.is_empty() || href.starts_with('#') || href.starts_with("javascript:") {
            pos = a + gt + 1;
            continue;
        }
        let text = extract_text(&html[a + gt + 1..a + close]);
        out.push(json!({"href": href, "text": clip(text, 120)}));
        pos = a + close + 4;
        if out.len() >= 100 {
            break;
        }
    }
    out
}

/// Extract <form> descriptors for automation.
fn extract_forms(html: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while pos < lower.len() {
        let Some(rel) = lower[pos..].find("<form") else { break };
        let f = pos + rel;
        let Some(gt) = lower[f..].find('>') else { break };
        let tag = &lower[f..f + gt];
        let action = attr(tag, "action").unwrap_or_default();
        let method = attr(tag, "method").unwrap_or_else(|| "get".into());
        let Some(end) = lower[f..].find("</form>") else { break };
        let inner = &lower[f..f + end];
        let mut fields = Vec::new();
        let mut ipos = 0;
        while let Some(i) = inner[ipos..].find("<input") {
            let at = ipos + i;
            let Some(igt) = inner[at..].find('>') else { break };
            let itag = &inner[at..at + igt];
            if let Some(name) = attr(itag, "name") {
                fields.push(name);
            }
            ipos = at + 5;
        }
        out.push(json!({"action": action, "method": method, "fields": fields}));
        pos = f + end + 7;
        if out.len() >= 20 {
            break;
        }
    }
    out
}

fn attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)? + 1;
        Some(rest[1..end].to_string())
    } else {
        let end = rest.find(|c: char| c.is_whitespace()).unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

