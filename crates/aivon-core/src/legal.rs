//! aivon-core::legal — hardcoded legal-compliance policy for AivonOS.
//!
//! These rules are deliberately NOT configurable. The owner intends to
//! open-source and/or commercially distribute AivonOS; this module encodes the
//! constraints that keep that safe, and `aivond legal` audits the repo
//! against them so a violation is caught before release, not after.
//!
//! Scope note: this is engineering-grade hygiene, not legal advice. A
//! qualified lawyer should review before any commercial launch.

/// The policy, hardcoded. Shipped to users via `aivond legal`.
pub const LEGAL_POLICY: &str = "\
AivonOS LEGAL POLICY (hardcoded — not configurable)

1. LICENSING OF AivonOS CODE
   - AivonOS code is MIT (see LICENSE). MIT permits use, modification, and sale.
   - Every direct dependency must be permissively licensed (MIT/Apache-2.0/BSD/ISC).
   - Copyleft (GPL/AGPL/LGPL) dependencies are FORBIDDEN in shipped code.
     The Linux kernel is GPL: AivonOS never bundles or redistributes a kernel;
     VM/boot tests use kernels the operator supplies on their own hardware.

2. AI MODEL LICENSING
   - Bundled/recommended models must carry permissive licenses
     (e.g. Qwen2.5 series: Apache-2.0; see MODEL_CARD.md + THIRD-PARTY-attributions.txt).
   - Model license texts and attributions must ship with distributions.
   - Do not ship weights whose license forbids redistribution or commercial use.

3. ATTRIBUTION IS NON-NEGOTIABLE
   - LICENSE, THIRD-PARTY-attributions.txt, and MODEL_CARD.md must exist in
     every distribution. Removing or editing them to hide origin is prohibited.

4. AUTOMATED BROWSING / WEB ACCESS (hardcoded in the web tool)
   - robots.txt Disallow rules are always enforced; there is no override flag.
   - Honest User-Agent; no spoofing of identity.
   - No bypassing paywalls, logins, rate limits, or access controls.
   - No collection of personal data while browsing; data minimization applies
     (see notes/DATA_MINIMIZATION.md).

4b. RUNTIME PACKAGE INSTALLATION (pkg tool)
   - Packages (.deb) are fetched at runtime from the operator-configured
     repository (default: Kali). AivonOS never redistributes them; the
     operator's repo choice and local law are theirs to manage.
   - Every install reports the package's license from its metadata.
   - No maintainer scripts are executed (data files only) — reduces
     supply-chain risk by design.

5. PRIVACY / CHILD SAFETY
   - No telemetry, no phone-home, no tracking identifiers. Audio capture is
     local-only and off by default where possible (COPPA_ADDENDUM.md).
   - AivonOS is not designed for children under 13; deployments involving minors
     must enable the protections described in COPPA_ADDENDUM.md.

6. LIABILITY & WARRANTY
   - Software is provided AS-IS, without warranty of any kind (MIT LICENSE).
   - AI outputs are probabilistic; operators are responsible for their use.
   - High-risk uses (medical, legal, aviation, weapons) are out of scope.

7. EXPORT & SANCTIONS COMMON SENSE
   - Do not deploy in violation of applicable export-control or sanctions law.
";

/// Direct dependencies and their licenses. Anything not listed here is
/// flagged for human review before release (deny-by-default posture).
const PERMISSIVE_DEPS: &[(&str, &str)] = &[
    ("serde", "MIT OR Apache-2.0"),
    ("serde_json", "MIT OR Apache-2.0"),
    ("thiserror", "MIT OR Apache-2.0"),
    ("libc", "MIT OR Apache-2.0"),
    ("ureq", "MIT OR Apache-2.0"),
    ("toml", "MIT OR Apache-2.0"),
    ("sha2", "MIT OR Apache-2.0"),
    // brain/inference stack
    ("llama-cpp-2", "MIT"),
    ("llama-cpp-sys-2", "MIT"),
    // agent/memory/services transitive-but-direct users
    ("chrono", "MIT OR Apache-2.0"),
    ("uuid", "Apache-2.0 OR MIT"),
    // pkg tool: pure-Rust decompression + tar extraction
    ("flate2", "MIT OR Apache-2.0"),
    ("tar", "MIT OR Apache-2.0"),
];

const REQUIRED_FILES: &[&str] = &[
    "LICENSE",
    "THIRD-PARTY-attributions.txt",
    "MODEL_CARD.md",
    "COPPA_ADDENDUM.md",
    "notes/DATA_MINIMIZATION.md",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warn,
    /// Blocks distribution until resolved.
    Violation,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
}

fn severity_tag(s: &Severity) -> &'static str {
    match s {
        Severity::Ok => "OK",
        Severity::Warn => "WARN",
        Severity::Violation => "VIOLATION",
    }
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}", severity_tag(&self.severity), self.message)
    }
}

/// Audit a repo root against the hardcoded policy. Returns findings;
/// any Violation means "do not ship".
pub fn audit(root: &std::path::Path) -> Vec<Finding> {
    let mut out = Vec::new();

    // 1. Required attribution files.
    for f in REQUIRED_FILES {
        let p = root.join(f);
        if p.exists() && std::fs::metadata(&p).map(|m| m.len() > 0).unwrap_or(false) {
            out.push(Finding { severity: Severity::Ok, message: format!("{f} present") });
        } else {
            out.push(Finding {
                severity: Severity::Violation,
                message: format!("{f} missing or empty — attribution files must ship with AivonOS"),
            });
        }
    }

    // 2. Dependency license allowlist (workspace + crate manifests).
    let mut manifests = vec![root.join("Cargo.toml")];
    if let Ok(crates) = std::fs::read_dir(root.join("crates")) {
        for c in crates.flatten() {
            let m = c.path().join("Cargo.toml");
            if m.exists() {
                manifests.push(m);
            }
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    for m in &manifests {
        let Ok(text) = std::fs::read_to_string(m) else { continue };
        // Only lines inside a *dependencies* section count as deps.
        let mut in_deps = false;
        for line in text.lines() {
            let t = line.trim();
            if t.starts_with('[') {
                in_deps = t.contains("dependencies");
                continue;
            }
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if !in_deps {
                continue;
            }
            let Some((name, _)) = t.split_once('=') else { continue };
            // `serde.workspace = true` style: the dep is the part before the dot
            let name = name.trim().split('.').next().unwrap_or("").trim().to_string();
            if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                continue;
            }
            if name.starts_with("aivon-") {
                continue; // first-party
            }
            if !seen.insert(name.clone()) {
                continue;
            }
            match PERMISSIVE_DEPS.iter().find(|(n, _)| *n == name) {
                Some((_, lic)) => out.push(Finding {
                    severity: Severity::Ok,
                    message: format!("dep {name}: {lic} (allowlisted)"),
                }),
                None => out.push(Finding {
                    severity: Severity::Warn,
                    message: format!("dep {name}: not on the permissive allowlist — verify license before release"),
                }),
            }
        }
    }

    out
}

/// True when the audit has no violations (safe to distribute).
pub fn is_distributable(findings: &[Finding]) -> bool {
    !findings.iter().any(|f| f.severity == Severity::Violation)
}