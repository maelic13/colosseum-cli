//! `cargo xtask release-check <tag>`: what must hold before a tag.

use std::path::Path;

use crate::util::{Result, run};

/// Check the tag, the package version and the changelog section against each
/// other, that the generated command reference is current, and that uncommitted
/// changes have no whitespace errors.
pub fn release_check(root: &Path, tag: &str) -> Result<()> {
    let metadata = colosseum_release::validate(root, tag).map_err(|error| error.to_string())?;
    println!(
        "{tag}: {} {} — manifest and {} agree",
        metadata.package, metadata.version, metadata.changelog
    );

    run(
        "cargo",
        &[
            "run",
            "--locked",
            "-q",
            "-p",
            "colosseum-docs",
            "--",
            "--check",
        ],
        root,
    )?;
    run("git", &["diff", "--check"], root)?;

    println!("release check passed for {tag}");
    Ok(())
}
