//! `cargo xtask build cli`: compile the product.

use std::path::{Path, PathBuf};

use crate::product::Product;
use crate::util::{Result, run};

/// Compile the product for one target and return the binary's path. `--target`
/// is passed even for the host, so the output is always in
/// `target/<triple>/<profile>/`. `--locked` builds from the committed lock
/// file.
pub fn build(root: &Path, product: Product, target: &str, profile: &str) -> Result<PathBuf> {
    run(
        "cargo",
        &[
            "build",
            "--locked",
            "--profile",
            profile,
            "-p",
            product.package(),
            "--bin",
            product.binary(),
            "--target",
            target,
        ],
        root,
    )?;
    let binary = binary_path(root, product, target, profile);
    if !binary.is_file() {
        return Err(format!(
            "cargo reported success but {} does not exist",
            binary.display()
        ));
    }
    Ok(binary)
}

/// Where cargo puts the binary.
#[must_use]
pub fn binary_path(root: &Path, product: Product, target: &str, profile: &str) -> PathBuf {
    let suffix = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    root.join("target")
        .join(target)
        .join(profile)
        .join(format!("{}{suffix}", product.binary()))
}
