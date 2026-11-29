//! Records the Git commit, release version, and update channel of the build
//! in a leaf crate, separate from `qrow-thrift`, `qrow-test-support`, and the
//! Windows resource build script.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=QROW_COMMIT");
    println!("cargo:rerun-if-env-changed=QROW_RELEASE_VERSION");

    let release_version = std::env::var("QROW_RELEASE_VERSION")
        .ok()
        .filter(|version| !version.trim().is_empty())
        .or_else(|| std::env::var("CARGO_PKG_VERSION").ok())
        .unwrap_or_default();
    println!(
        "cargo:rustc-env=QROW_RELEASE_VERSION={}",
        release_version.trim()
    );
    // Only builds with an explicit release version, such as those of the
    // release workflow, check for updates. They follow the channel of that
    // version.
    let update_channel = match std::env::var("QROW_RELEASE_VERSION") {
        Ok(version) if version.trim().contains("-nightly.") => "nightly",
        Ok(version) if !version.trim().is_empty() => "stable",
        _ => "",
    };
    println!("cargo:rustc-env=QROW_UPDATE_CHANNEL={update_channel}");

    // A packager without Git history supplies the commit through the
    // environment. A checkout resolves it here.
    let commit = std::env::var("QROW_COMMIT")
        .ok()
        .filter(|commit| !commit.trim().is_empty())
        .or_else(commit_from_git)
        .unwrap_or_default();
    println!("cargo:rustc-env=QROW_COMMIT={}", commit.trim());
}

/// The short commit of `HEAD`, or `None` outside a Git checkout.
fn commit_from_git() -> Option<String> {
    // Watch only HEAD, its active symbolic ref (or the deepest existing parent
    // directory when the ref is currently packed), and packed-refs so fetches
    // or commits on unrelated branches/worktrees do not invalidate the crate.
    if let Some(head_path) = git(&["rev-parse", "--git-path", "HEAD"])
        && Path::new(&head_path).exists()
    {
        println!("cargo:rerun-if-changed={head_path}");
        if let Ok(head) = std::fs::read_to_string(&head_path)
            && let Some(reference) = head.trim().strip_prefix("ref:")
        {
            let reference = reference.trim();
            if !reference.is_empty()
                && let Some(ref_path) = git(&["rev-parse", "--git-path", reference])
            {
                let mut watch = Path::new(&ref_path);
                while !watch.exists() {
                    let Some(parent) = watch.parent() else {
                        break;
                    };
                    watch = parent;
                }
                if watch.exists() {
                    println!("cargo:rerun-if-changed={}", watch.display());
                }
            }
        }
    }
    if let Some(packed) = git(&["rev-parse", "--git-path", "packed-refs"])
        && Path::new(&packed).exists()
    {
        println!("cargo:rerun-if-changed={packed}");
    }
    git(&["rev-parse", "--short=12", "HEAD"])
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}
