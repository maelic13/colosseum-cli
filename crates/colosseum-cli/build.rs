//! Record which source the binary is built from: the commit, and whether the
//! files that make up the binary differed from it. `--version`,
//! `capabilities` and every run record read them, so a build checked before a
//! release names the commit it came from.
//!
//! A build without git, or outside a checkout (a source archive), records
//! neither and says so; nothing fails.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    let version = std::env::var("CARGO_PKG_VERSION").expect("set by Cargo");
    let workspace = manifest
        .ancestors()
        .nth(2)
        .expect("the crate is two levels below the workspace root")
        .to_path_buf();
    let sources = sources(&workspace);
    for source in &sources {
        println!("cargo:rerun-if-changed={}", source.display());
    }

    let revision = git(&workspace, &["rev-parse", "--verify", "HEAD"])
        .filter(|revision| revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()));
    let dirty = revision.as_ref().and_then(|_| {
        let mut arguments = vec!["status", "--porcelain", "--untracked-files=all", "--"];
        let relative = sources
            .iter()
            .filter_map(|source| source.strip_prefix(&workspace).ok())
            .filter_map(Path::to_str)
            .map(|path| path.replace('\\', "/"))
            .collect::<Vec<_>>();
        arguments.extend(relative.iter().map(String::as_str));
        git(&workspace, &arguments).map(|changes| !changes.is_empty())
    });
    // What moves the commit: HEAD, the branch it names and packed refs.
    for name in ["HEAD", "packed-refs"] {
        rerun_if_git_path(&workspace, name);
    }
    if let Some(branch) = git(&workspace, &["symbolic-ref", "-q", "HEAD"]) {
        rerun_if_git_path(&workspace, &branch);
    }

    let text = match (&revision, dirty) {
        (Some(revision), Some(true)) => format!("{version} ({revision}, dirty)"),
        (Some(revision), _) => format!("{version} ({revision})"),
        (None, _) => version,
    };
    println!(
        "cargo:rustc-env=COLOSSEUM_BUILD_REVISION={}",
        revision.unwrap_or_default()
    );
    println!(
        "cargo:rustc-env=COLOSSEUM_BUILD_DIRTY={}",
        match dirty {
            Some(true) => "1",
            Some(false) => "0",
            None => "",
        }
    );
    println!("cargo:rustc-env=COLOSSEUM_BUILD_VERSION_TEXT={text}");
}

/// The files whose contents make up the binary: the workspace manifest, lock
/// and toolchain, and each workspace crate's manifest, build script and
/// sources. Their changes rerun this script and count as dirty; a change to
/// documentation or tests does neither.
fn sources(workspace: &Path) -> Vec<PathBuf> {
    let mut sources = ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]
        .into_iter()
        .map(|name| workspace.join(name))
        .filter(|path| path.exists())
        .collect::<Vec<_>>();
    let mut crates = std::fs::read_dir(workspace.join("crates"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    crates.sort();
    for directory in crates {
        for name in ["Cargo.toml", "build.rs", "src"] {
            let path = directory.join(name);
            if path.exists() {
                sources.push(path);
            }
        }
    }
    sources
}

/// Rerun when a file in git's own directory changes; a path that does not
/// exist is skipped, because Cargo would rerun on every build for it.
fn rerun_if_git_path(workspace: &Path, name: &str) {
    if let Some(path) = git(workspace, &["rev-parse", "--git-path", name]) {
        let path = workspace.join(path);
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn git(workspace: &Path, arguments: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(arguments)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
