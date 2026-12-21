//! aivond update — repository-aware update management.
//!
//! Design rule: the AI/OS manages everything (fetch, diff, build, install,
//! rollback), but NO update is applied without explicit user approval.
//!
//!   aivond update check   -> fetch remote, show what's new
//!   aivond update apply   -> show changes, ask user, then pull + build + install
//!
//! For daily automated checking, schedule: `aivond update check` via cron/systemd
//! (read-only; it never installs anything on its own).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::workspace;

#[derive(Debug)]
pub struct UpdateStatus {
    pub remote: String,
    pub branch: String,
    pub up_to_date: bool,
    pub behind: u32,
    pub ahead: u32,
    pub dirty: bool,
    pub commits: Vec<String>,
    pub files: Vec<String>,
}

fn git(args: &[&str]) -> Result<String, String> {
    let root = workspace();
    let out = Command::new("git")
        .args(["-C", root.to_str().unwrap_or(".")])
        .args(args)
        .output()
        .map_err(|e| format!("git not runnable: {}", e))?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Detect the tracked upstream branch, e.g. "origin/main".
fn upstream() -> Result<(String, String), String> {
    // Prefer the actually-tracked branch; fall back to common names.
    if let Ok(u) = git(&["rev-parse", "--abbrev-ref", "@{u}"]) {
        if let Some((remote, branch)) = u.split_once('/') {
            return Ok((remote.to_string(), branch.to_string()));
        }
    }
    for (remote, branch) in [("origin", "main"), ("origin", "master")] {
        if git(&["rev-parse", "--verify", &format!("{}/{}", remote, branch)]).is_ok() {
            return Ok((remote.to_string(), branch.to_string()));
        }
    }
    Err("no remote configured (add one with: git remote add origin <url>)".to_string())
}

fn has_remote() -> bool {
    git(&["remote"]).map(|s| !s.is_empty()).unwrap_or(false)
}

fn local_dirty() -> bool {
    git(&["status", "--porcelain"]).map(|s| !s.is_empty()).unwrap_or(true)
}

/// Fetch + compare. Read-only: never modifies the working tree.
pub fn check() -> Result<UpdateStatus, String> {
    if !has_remote() {
        return Err("no update remote configured".into());
    }
    let (remote, branch) = upstream()?;
    let upref = format!("{}/{}", remote, branch);

    git(&["fetch", &remote, "--quiet"])?;
    let behind: u32 = git(&["rev-list", "--count", &format!("HEAD..{}", upref)])?.parse().unwrap_or(0);
    let ahead: u32 = git(&["rev-list", "--count", &format!("{}..HEAD", upref)])?.parse().unwrap_or(0);

    let commits = if behind > 0 {
        git(&["log", "--oneline", &format!("HEAD..{}", upref)])?
            .lines()
            .map(|l| l.to_string())
            .collect()
    } else {
        Vec::new()
    };
    let files = if behind > 0 {
        git(&["diff", "--stat", &format!("HEAD..{}", upref)])?
            .lines()
            .map(|l| l.to_string())
            .collect()
    } else {
        Vec::new()
    };

    Ok(UpdateStatus {
        remote,
        branch,
        up_to_date: behind == 0 && ahead == 0,
        behind,
        ahead,
        dirty: local_dirty(),
        commits,
        files,
    })
}

pub fn print_status(s: &UpdateStatus) {
    println!("update source : {} ({})", s.remote, s.branch);
    if s.up_to_date {
        println!("status        : up to date");
    } else {
        println!("status        : {} new commit(s) available, {} local commit(s) ahead", s.behind, s.ahead);
        for c in &s.commits {
            println!("  + {}", c);
        }
        if !s.files.is_empty() {
            println!("files changed:");
            for f in &s.files {
                println!("  {}", f);
            }
        }
    }
    if s.dirty {
        println!("warning       : local uncommitted changes present (update apply will refuse)");
    }
}

/// Apply an update: user approval -> ff-pull -> rebuild -> swap binary with backup.
/// Returns Ok(true) if applied, Ok(false) if user declined.
pub fn apply(assume_yes: bool) -> Result<bool, String> {
    let status = check()?;
    print_status(&status);

    if status.up_to_date {
        return Ok(false);
    }
    if status.ahead > 0 {
        return Err(format!(
            "local repo has {} unpushed commit(s); resolve before applying updates",
            status.ahead
        ));
    }
    if status.dirty {
        return Err("working tree is dirty; commit or stash your changes first".into());
    }

    if !assume_yes {
        print!("\nApply this update? Builds and installs the new aivond. [y/N] ");
        std::io::stdout().flush().ok();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).map_err(|e| e.to_string())?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("Update declined. Nothing was changed.");
            return Ok(false);
        }
    }

    let (remote, branch) = (status.remote.clone(), status.branch.clone());
    let upref = format!("{}/{}", remote, branch);

    // 1. Back up the current binary so we can roll back.
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let backup_dir = workspace().join("var/backups");
    std::fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
    let stamp = format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    );
    let backup = backup_dir.join(format!("aivond.backup-{}", stamp));
    std::fs::copy(&current, &backup).map_err(|e| e.to_string())?;
    println!("backup        : {} -> {}", current.display(), backup.display());

    // 2. Fast-forward the repo.
    println!("pulling {} ...", upref);
    git(&["merge", "--ff-only", &upref])?;

    // 3. Rebuild. If the build fails the old binary is still in place.
    println!("building release (this may take a few minutes) ...");
    let build = Command::new("cargo")
        .args(["build", "--release", "-p", "aivond"])
        .current_dir(workspace())
        .status()
        .map_err(|e| format!("cargo not runnable: {}", e))?;
    if !build.success() {
        return Err("build failed; the previous binary is untouched. Fix and retry `aivond update apply`".into());
    }

    // 4. Sanity-check the new binary before declaring success.
    let new_bin = workspace().join("target/release/aivond");
    if !new_bin.exists() {
        return Err(format!("expected new binary missing at {}", new_bin.display()));
    }
    println!("update applied. Rollback point: {}", backup.display());
    println!("Restart aivond to run the new version.");
    Ok(true)
}