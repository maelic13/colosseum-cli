//! `cargo xtask package cli`: build, stage, archive and smoke the release
//! artifacts. They are written to `target/dist/` as
//! `<product>-<version>-<platform>-<arch>.<ext>`, each with its SHA-256
//! printed.

use std::path::{Path, PathBuf};

use crate::archive;
use crate::build;
use crate::product::{Format, Product};
use crate::util::{Result, powershell, run, sha256};

pub struct Request {
    pub product: Product,
    pub target: String,
    pub formats: Vec<Format>,
    pub smoke: bool,
}

pub fn package(root: &Path, request: &Request) -> Result<Vec<PathBuf>> {
    let (platform, arch) =
        colosseum_release::target_platform(&request.target).map_err(|error| error.to_string())?;
    let metadata = colosseum_release::candidate(root, request.product.release_name())
        .map_err(|error| error.to_string())?;
    let version = metadata.version;
    // `<product>-<version>`, with the version from the product's own manifest.
    let name = format!("{}-{platform}-{arch}", metadata.artifact_stem);

    for format in &request.formats {
        if !format.applies_to(request.product, platform, arch) {
            return Err(format!(
                "the {} cannot be packaged as {format} on {platform}-{arch}",
                request.product
            ));
        }
    }

    // Always the release profile, which is the one that ships.
    let binary = build::build(root, request.product, &request.target, "release")?;

    let dist = root.join("target").join("dist");
    std::fs::create_dir_all(&dist)
        .map_err(|error| format!("could not create {}: {error}", dist.display()))?;

    let mut produced = Vec::new();
    for &format in &request.formats {
        let destination = dist.join(format!("{name}.{}", format.extension()));
        if destination.exists() {
            std::fs::remove_file(&destination)
                .map_err(|error| format!("could not replace {}: {error}", destination.display()))?;
        }
        println!("packaging {}", destination.display());
        let stage = stage(root, request.product, &version, platform, arch, &binary)?;
        match format {
            Format::Zip => archive::zip(&stage, &name, &destination)?,
            Format::TarGz => archive::tar_gz(&stage, &name, &destination)?,
        }
        if !destination.is_file() {
            return Err(format!("{} was not produced", destination.display()));
        }
        println!("  {}  {}", sha256(&destination)?, destination.display());
        produced.push(destination);
    }

    if request.smoke {
        for artifact in &produced {
            smoke(root, request.product, artifact, &version, platform, arch)?;
        }
    }

    // The workflow uploads `target/dist`, so only artifacts may stay in it.
    let staging = dist.join("staging");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .map_err(|error| format!("could not clear {}: {error}", staging.display()))?;
    }
    Ok(produced)
}

/// Stage the files that go into the archive: binary, licence, readme and guide.
fn stage(
    root: &Path,
    product: Product,
    version: &str,
    platform: &str,
    arch: &str,
    binary: &Path,
) -> Result<PathBuf> {
    let staging = root.join("target").join("dist").join("staging");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)
            .map_err(|error| format!("could not clear {}: {error}", staging.display()))?;
    }
    std::fs::create_dir_all(&staging)
        .map_err(|error| format!("could not create {}: {error}", staging.display()))?;

    match product {
        Product::Cli => {
            colosseum_release::stage_cli(root, version, platform, arch, binary, &staging)
                .map_err(|error| error.to_string())
        }
    }
}

/// Run the smoke script on the finished archive.
fn smoke(
    root: &Path,
    product: Product,
    archive: &Path,
    version: &str,
    platform: &str,
    arch: &str,
) -> Result<()> {
    println!("smoking {}", archive.display());
    run(
        powershell()?,
        &[
            "-NoProfile",
            "-File",
            product.smoke_script(),
            "-Archive",
            &archive.display().to_string(),
            "-Version",
            version,
            "-Platform",
            platform,
            "-Architecture",
            arch,
        ],
        root,
    )
}
