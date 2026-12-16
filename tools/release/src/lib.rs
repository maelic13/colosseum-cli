use std::fs;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::Serialize;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseMetadata {
    pub validation: &'static str,
    pub product: &'static str,
    pub package: &'static str,
    pub version: String,
    pub tag: String,
    pub changelog: &'static str,
    pub artifact_stem: String,
    pub prerelease: bool,
}

#[derive(Debug, Clone, Copy)]
struct Product {
    name: &'static str,
    package: &'static str,
    manifest: &'static str,
    changelog: &'static str,
    artifact_name: &'static str,
    tag_prefix: &'static str,
}

#[derive(Debug, Error)]
pub enum MetadataError {
    #[error("tag must be vX.Y.Z")]
    TagPrefix,
    #[error("invalid release semantic version: {0}")]
    Semver(#[from] semver::Error),
    #[error("release versions must not contain build metadata")]
    BuildMetadata,
    #[error("Colosseum CLI publishes stable versions only")]
    CliPrerelease,
    #[error("could not read {path}: {source}")]
    Read {
        path: String,
        source: std::io::Error,
    },
    #[error("invalid package manifest {path}: {source}")]
    Manifest {
        path: String,
        source: toml::de::Error,
    },
    #[error("package {package} has version {actual}, tag requests {requested}")]
    VersionMismatch {
        package: &'static str,
        actual: String,
        requested: Version,
    },
    #[error("{changelog} has no release heading for {version}")]
    MissingNotes {
        changelog: &'static str,
        version: Version,
    },
    #[error(
        "{changelog}'s heading for {version} is not dated: write `## [{version}] — YYYY-MM-DD`"
    )]
    UndatedNotes {
        changelog: &'static str,
        version: Version,
    },
    #[error("{changelog}'s section for {version} has no summary before its first `###` heading")]
    MissingSummary {
        changelog: &'static str,
        version: Version,
    },
    #[error(
        "{changelog}'s section for {version} has no `{HIGHLIGHTS}` list: the release page shows the summary and the highlights"
    )]
    MissingHighlights {
        changelog: &'static str,
        version: Version,
    },
    #[error("product must be cli")]
    Product,
    #[error("invalid CLI artifact platform/architecture pair: {platform}/{arch}")]
    Platform { platform: String, arch: String },
    #[error("unsupported target triple: {0}")]
    Target(String),
    #[error("CLI artifact version {requested} does not match package version {actual}")]
    ArtifactVersion { requested: Version, actual: String },
    #[error("artifact staging directory already exists: {0}")]
    StageExists(String),
    #[error("could not copy {path}: {source}")]
    Copy {
        path: String,
        source: std::io::Error,
    },
}

pub fn validate(root: &Path, tag: &str) -> Result<ReleaseMetadata, MetadataError> {
    let Some(raw_version) = tag.strip_prefix('v') else {
        return Err(MetadataError::TagPrefix);
    };
    let product = product("cli")?;

    let version = Version::parse(raw_version)?;
    if !version.build.is_empty() {
        return Err(MetadataError::BuildMetadata);
    }
    if product.name == "cli" && !version.pre.is_empty() {
        return Err(MetadataError::CliPrerelease);
    }
    let actual = package_version(root, product)?;
    if actual != version.to_string() {
        return Err(MetadataError::VersionMismatch {
            package: product.package,
            actual,
            requested: version,
        });
    }

    let heading = format!("## [{}]", version);
    let notes = read(root, product.changelog)?;
    let Some(line) = notes
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(&heading))
    else {
        return Err(MetadataError::MissingNotes {
            changelog: product.changelog,
            version,
        });
    };
    // A release's section is dated in the commit that is tagged, so the
    // notes a release publishes say when it was cut.
    if !is_dated(&line[heading.len()..]) {
        return Err(MetadataError::UndatedNotes {
            changelog: product.changelog,
            version,
        });
    }
    // The release page shows the section's summary and highlights, so a
    // release needs both; the rest of the section stays in the changelog.
    let section = section(&notes, &version);
    if summary(&section).is_empty() {
        return Err(MetadataError::MissingSummary {
            changelog: product.changelog,
            version,
        });
    }
    if highlights(&section).is_empty() {
        return Err(MetadataError::MissingHighlights {
            changelog: product.changelog,
            version,
        });
    }

    Ok(metadata(product, version, tag.to_owned(), "release"))
}

/// The heading of the list the release page shows after the summary.
const HIGHLIGHTS: &str = "### Highlights";
const REPOSITORY_URL: &str = "https://github.com/maelic13/colosseum-cli";

/// The lines of the changelog section for `version`, without its heading,
/// trailing blank lines or the rule that may separate it from the next.
fn section<'a>(text: &'a str, version: &Version) -> Vec<&'a str> {
    let heading = format!("## [{version}]");
    let mut collecting = false;
    let mut lines = Vec::new();
    for line in text.lines() {
        if line.trim().starts_with("## [") {
            if collecting {
                break;
            }
            collecting = line.trim().starts_with(&heading);
            continue;
        }
        if collecting {
            lines.push(line);
        }
    }
    while lines
        .last()
        .is_some_and(|line| line.trim().is_empty() || line.trim() == "---")
    {
        lines.pop();
    }
    lines
}

/// The section's text before its first `###` heading.
fn summary(section: &[&str]) -> String {
    let end = section
        .iter()
        .position(|line| line.starts_with("### "))
        .unwrap_or(section.len());
    section[..end].join("\n").trim().to_owned()
}

/// The `### Highlights` list, up to the next `###` heading.
fn highlights(section: &[&str]) -> String {
    let Some(start) = section.iter().position(|line| line.trim() == HIGHLIGHTS) else {
        return String::new();
    };
    let rest = &section[start + 1..];
    let end = rest
        .iter()
        .position(|line| line.starts_with("### "))
        .unwrap_or(rest.len());
    rest[..end].join("\n").trim().to_owned()
}

/// Join each paragraph's and list item's wrapped lines into one line: GitHub
/// renders every newline in a release's notes as a line break.
fn unwrap(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let starts_block = line.trim().is_empty()
            || line.starts_with('#')
            || is_list_item(line)
            || out
                .last()
                .is_none_or(|last| last.trim().is_empty() || last.starts_with('#'));
        match out.last_mut() {
            Some(last) if !starts_block => {
                last.push(' ');
                last.push_str(line.trim());
            }
            _ => out.push(line.trim_end().to_owned()),
        }
    }
    out.join("\n")
}

fn is_list_item(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with("- ")
        || line.starts_with("* ")
        || line.split_once(". ").is_some_and(|(number, _)| {
            !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
        })
}

/// Point a link relative to the repository (`](docs/cli/nps.md)`) at the
/// tagged file, since a release page has no repository to resolve it against.
fn absolute_links(text: &str, tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(index) = rest.find("](") {
        let (before, after) = rest.split_at(index + 2);
        out.push_str(before);
        if !after.starts_with("http://")
            && !after.starts_with("https://")
            && !after.starts_with('#')
        {
            out.push_str(&format!("{REPOSITORY_URL}/blob/{tag}/"));
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Whether what follows a release heading's `## [X.Y.Z]` is ` — YYYY-MM-DD`
/// (an em dash or a hyphen).
fn is_dated(rest: &str) -> bool {
    let rest = rest.trim_start();
    let Some(date) = rest
        .strip_prefix('—')
        .or_else(|| rest.strip_prefix('-'))
        .map(str::trim)
    else {
        return false;
    };
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(index, byte)| match index {
            4 | 7 => *byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

/// Validate the package-owned version for an immutable, unpublished candidate.
///
/// Candidates deliberately do not require final changelog headings or tags.
/// They are workflow artifacts tied to a commit SHA, never GitHub Releases.
/// A development version between releases (`X.Y.Z-dev`) is a candidate like
/// any other, for either product; only a tag refuses a CLI prerelease.
pub fn candidate(root: &Path, name: &str) -> Result<ReleaseMetadata, MetadataError> {
    let product = product(name)?;
    let version = Version::parse(&package_version(root, product)?)?;
    if !version.build.is_empty() {
        return Err(MetadataError::BuildMetadata);
    }
    let proposed_tag = format!("{}{}", product.tag_prefix, version);
    Ok(metadata(product, version, proposed_tag, "candidate"))
}

/// The release page's text: the version's summary and highlights from the
/// changelog, then links to the whole changelog and the guide at the tag. The
/// rest of the section, with every change, stays in the changelog.
pub fn release_notes(root: &Path, tag: &str) -> Result<String, MetadataError> {
    let metadata = validate(root, tag)?;
    let text = read(root, metadata.changelog)?;
    let version = Version::parse(&metadata.version)?;
    let section = section(&text, &version);
    let summary = absolute_links(&unwrap(&summary(&section)), tag);
    let highlights = absolute_links(&unwrap(&highlights(&section)), tag);
    Ok(format!(
        "{summary}\n\n{HIGHLIGHTS}\n\n{highlights}\n\n\
         Every change is in [CHANGELOG.md]({REPOSITORY_URL}/blob/{tag}/CHANGELOG.md) \
         and the guide is [docs/cli]({REPOSITORY_URL}/blob/{tag}/docs/cli/README.md); \
         every download includes both.\n"
    ))
}

/// Map a Rust target triple to the artifact's platform and architecture
/// tokens.
///
/// One mapping for both products and every caller — the build entry point, the
/// release workflows and the archive smoke — so an artifact's name can never
/// disagree with the triple it was built for.
pub fn target_platform(target: &str) -> Result<(&'static str, &'static str), MetadataError> {
    let platform = if target.contains("windows") {
        "windows"
    } else if target.contains("linux") {
        "linux"
    } else if target.contains("darwin") {
        "macos"
    } else {
        return Err(MetadataError::Target(target.to_owned()));
    };
    let arch = if target.starts_with("x86_64") {
        "x64"
    } else if target.starts_with("aarch64") {
        "arm64"
    } else {
        return Err(MetadataError::Target(target.to_owned()));
    };
    Ok((platform, arch))
}

/// Build the exact allowlisted directory later archived by the platform job.
pub fn stage_cli(
    root: &Path,
    raw_version: &str,
    platform: &str,
    arch: &str,
    binary: &Path,
    output: &Path,
) -> Result<PathBuf, MetadataError> {
    // The released matrix, in the one naming scheme both products use:
    // <product>-<version>-<windows|linux|macos>-<x64|arm64>.
    if !matches!(
        (platform, arch),
        ("windows" | "linux" | "macos", "x64" | "arm64")
    ) {
        return Err(MetadataError::Platform {
            platform: platform.into(),
            arch: arch.into(),
        });
    }
    let requested = Version::parse(raw_version)?;
    let product = product("cli")?;
    let actual = package_version(root, product)?;
    if actual != requested.to_string() {
        return Err(MetadataError::ArtifactVersion { requested, actual });
    }
    let name = format!("colosseum-cli-{raw_version}-{platform}-{arch}");
    let stage = output.join(name);
    if stage.exists() {
        return Err(MetadataError::StageExists(stage.display().to_string()));
    }
    fs::create_dir_all(stage.join("docs/cli")).map_err(|source| MetadataError::Copy {
        path: stage.display().to_string(),
        source,
    })?;
    let binary_name = if platform == "windows" {
        "colosseum-cli.exe"
    } else {
        "colosseum-cli"
    };
    copy(binary, &stage.join(binary_name))?;
    copy(&root.join("LICENSE"), &stage.join("LICENSE"))?;
    copy(
        &root.join("packaging/cli/README.md"),
        &stage.join("README.md"),
    )?;
    copy(&root.join("CHANGELOG.md"), &stage.join("CHANGELOG.md"))?;
    copy_tree(&root.join("docs/cli"), &stage.join("docs/cli"))?;
    Ok(stage)
}

fn metadata(
    product: Product,
    version: Version,
    tag: String,
    validation: &'static str,
) -> ReleaseMetadata {
    ReleaseMetadata {
        validation,
        product: product.name,
        package: product.package,
        version: version.to_string(),
        tag,
        changelog: product.changelog,
        artifact_stem: format!("{}-{version}", product.artifact_name),
        prerelease: !version.pre.is_empty(),
    }
}

fn product(name: &str) -> Result<Product, MetadataError> {
    match name {
        "cli" => Ok(Product {
            name: "cli",
            package: "colosseum-cli",
            manifest: "crates/colosseum-cli/Cargo.toml",
            changelog: "CHANGELOG.md",
            artifact_name: "colosseum-cli",
            tag_prefix: "v",
        }),
        _ => Err(MetadataError::Product),
    }
}

fn package_version(root: &Path, product: Product) -> Result<String, MetadataError> {
    let manifest_text = read(root, product.manifest)?;
    let document: toml::Value =
        toml::from_str(&manifest_text).map_err(|source| MetadataError::Manifest {
            path: product.manifest.into(),
            source,
        })?;
    Ok(document["package"]["version"]
        .as_str()
        .unwrap_or_default()
        .to_owned())
}

fn copy(source: &Path, destination: &Path) -> Result<(), MetadataError> {
    fs::copy(source, destination)
        .map(|_| ())
        .map_err(|source_error| MetadataError::Copy {
            path: source.display().to_string(),
            source: source_error,
        })
}

fn copy_tree(source: &Path, destination: &Path) -> Result<(), MetadataError> {
    for entry in fs::read_dir(source).map_err(|source_error| MetadataError::Copy {
        path: source.display().to_string(),
        source: source_error,
    })? {
        let entry = entry.map_err(|source_error| MetadataError::Copy {
            path: source.display().to_string(),
            source: source_error,
        })?;
        let target = destination.join(entry.file_name());
        if entry.path().is_dir() {
            fs::create_dir_all(&target).map_err(|source_error| MetadataError::Copy {
                path: target.display().to_string(),
                source: source_error,
            })?;
            copy_tree(&entry.path(), &target)?;
        } else {
            copy(&entry.path(), &target)?;
        }
    }
    Ok(())
}

fn read(root: &Path, relative: &str) -> Result<String, MetadataError> {
    fs::read_to_string(root.join(relative)).map_err(|source| MetadataError::Read {
        path: relative.into(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("crates/colosseum-cli")).unwrap();
        fs::write(
            root.path().join("crates/colosseum-cli/Cargo.toml"),
            "[package]\nname = \"colosseum-cli\"\nversion = \"1.2.3\"\n",
        )
        .unwrap();
        fs::write(
            root.path().join("CHANGELOG.md"),
            "## [1.2.3] - 2026-01-02\n\nSummary.\n\n### Highlights\n\n- One.\n",
        )
        .unwrap();
        root
    }

    #[test]
    fn accepts_a_plain_v_tag_and_refuses_any_other() {
        let root = fixture();
        let cli = validate(root.path(), "v1.2.3").unwrap();
        for other in ["cli-v1.2.3", "gui-v1.2.3", "1.2.3", "V1.2.3"] {
            assert!(matches!(
                validate(root.path(), other),
                Err(MetadataError::TagPrefix)
            ));
        }
        assert_eq!(cli.package, "colosseum-cli");
        assert_eq!(cli.artifact_stem, "colosseum-cli-1.2.3");
        assert_eq!(cli.validation, "release");
    }

    /// One naming scheme. The tokens are the artifact's,
    /// not the triple's: a download called `…-windows-x64.zip` says what it
    /// runs on, where `…-x86_64-pc-windows-msvc` says how it was compiled.
    #[test]
    fn every_released_triple_maps_to_the_one_naming_scheme() {
        for (target, expected) in [
            ("x86_64-pc-windows-msvc", ("windows", "x64")),
            ("aarch64-pc-windows-msvc", ("windows", "arm64")),
            ("x86_64-unknown-linux-gnu", ("linux", "x64")),
            ("aarch64-unknown-linux-gnu", ("linux", "arm64")),
            ("x86_64-apple-darwin", ("macos", "x64")),
            ("aarch64-apple-darwin", ("macos", "arm64")),
        ] {
            assert_eq!(target_platform(target).unwrap(), expected, "{target}");
        }
        for unsupported in ["i686-pc-windows-msvc", "x86_64-unknown-freebsd", "nonsense"] {
            assert!(matches!(
                target_platform(unsupported),
                Err(MetadataError::Target(_))
            ));
        }
    }

    /// The scheme is the contract, so the tokens it replaced are refused
    /// rather than quietly staged under a name nothing else expects.
    #[test]
    fn staging_refuses_a_pair_outside_the_released_matrix() {
        let root = fixture();
        let binary = root.path().join("built-cli");
        fs::write(&binary, "binary").unwrap();
        let output = root.path().join("dist");
        for (platform, arch) in [
            ("linux", "x86_64"),
            ("macos", "aarch64"),
            ("windows", "x86_64"),
            ("freebsd", "x64"),
        ] {
            assert!(
                matches!(
                    stage_cli(root.path(), "1.2.3", platform, arch, &binary, &output),
                    Err(MetadataError::Platform { .. })
                ),
                "{platform}/{arch} must be refused"
            );
        }
    }

    #[test]
    fn rejects_wrong_version_and_build_metadata() {
        let root = fixture();
        assert!(matches!(
            validate(root.path(), "v1.2.4"),
            Err(MetadataError::VersionMismatch { .. })
        ));
        assert!(matches!(
            validate(root.path(), "v1.2.3+local"),
            Err(MetadataError::BuildMetadata)
        ));
        assert!(matches!(
            validate(root.path(), "v1.2.3-rc.1"),
            Err(MetadataError::CliPrerelease)
        ));
    }

    #[test]
    fn an_unreleased_section_is_not_release_notes() {
        let root = fixture();
        fs::write(root.path().join("CHANGELOG.md"), "## [Unreleased]\n").unwrap();
        assert!(matches!(
            validate(root.path(), "v1.2.3"),
            Err(MetadataError::MissingNotes { .. })
        ));
    }

    #[test]
    fn a_tag_needs_its_section_dated() {
        let root = fixture();
        for heading in ["## [1.2.3]", "## [1.2.3] — soon", "## [1.2.3] — 2026-1-2"] {
            fs::write(root.path().join("CHANGELOG.md"), format!("{heading}\n")).unwrap();
            assert!(
                matches!(
                    validate(root.path(), "v1.2.3"),
                    Err(MetadataError::UndatedNotes { .. })
                ),
                "{heading}"
            );
        }
    }

    /// Between releases the CLI carries `X.Y.Z-dev`: a candidate builds it,
    /// and no tag can publish it.
    #[test]
    fn a_development_version_is_a_candidate_and_never_a_release() {
        let root = fixture();
        fs::write(
            root.path().join("crates/colosseum-cli/Cargo.toml"),
            "[package]\nname = \"colosseum-cli\"\nversion = \"1.3.0-dev\"\n",
        )
        .unwrap();
        let cli = candidate(root.path(), "cli").unwrap();
        assert_eq!(cli.version, "1.3.0-dev");
        assert!(cli.prerelease);
        assert!(matches!(
            validate(root.path(), "v1.3.0-dev"),
            Err(MetadataError::CliPrerelease)
        ));
    }

    #[test]
    fn candidate_uses_manifest_without_claiming_release_readiness() {
        let root = fixture();
        fs::write(root.path().join("CHANGELOG.md"), "## [Unreleased]\n").unwrap();
        let cli = candidate(root.path(), "cli").unwrap();
        assert_eq!(cli.validation, "candidate");
        assert_eq!(cli.tag, "v1.2.3");
        assert!(matches!(
            candidate(root.path(), "other"),
            Err(MetadataError::Product)
        ));
    }

    const LINKS: &str = "Every change is in [CHANGELOG.md](https://github.com/maelic13/colosseum-cli/blob/v1.2.3/CHANGELOG.md) \
         and the guide is [docs/cli](https://github.com/maelic13/colosseum-cli/blob/v1.2.3/docs/cli/README.md); \
         every download includes both.\n";

    /// The release page shows the tagged version's summary and highlights,
    /// each paragraph and list item on one line, and links the rest.
    #[test]
    fn notes_are_the_tagged_summary_and_highlights_with_links() {
        let root = fixture();
        fs::write(
            root.path().join("CHANGELOG.md"),
            "# CLI\n\n## [Unreleased]\n\nFuture.\n\n\
             ## [1.2.3] — 2026-01-02\n\nA short\nsummary.\n\n\
             ### Highlights\n\n- **One**, wrapped\n  over two lines.\n- Two, see\n  [the guide](docs/cli/nps.md) or [this](https://example.com).\n\n\
             ### Added\n- Every detail.\n\n## [1.2.2] — 2026-01-01\n\nOld.\n",
        )
        .unwrap();
        assert_eq!(
            release_notes(root.path(), "v1.2.3").unwrap(),
            format!(
                "A short summary.\n\n### Highlights\n\n- **One**, wrapped over two lines.\n\
                 - Two, see [the guide](https://github.com/maelic13/colosseum-cli/blob/v1.2.3/docs/cli/nps.md) \
                 or [this](https://example.com).\n\n{LINKS}"
            )
        );
    }

    #[test]
    fn notes_end_before_the_rule_that_separates_versions() {
        let root = fixture();
        fs::write(
            root.path().join("CHANGELOG.md"),
            "# CLI\n\n---\n\n## [1.2.3] - 2026-01-01\n\nSummary.\n\n### Highlights\n\n- One.\n\n---\n\n## [1.2.2]\n\nOld.\n",
        )
        .unwrap();
        assert_eq!(
            release_notes(root.path(), "v1.2.3").unwrap(),
            format!("Summary.\n\n### Highlights\n\n- One.\n\n{LINKS}")
        );
    }

    #[test]
    fn a_release_needs_a_summary_and_highlights() {
        let root = fixture();
        for (section, missing_summary) in [
            ("### Highlights\n\n- One.\n", true),
            ("Summary.\n\n### Added\n- One.\n", false),
            ("Summary.\n\n### Highlights\n\n### Added\n- One.\n", false),
        ] {
            fs::write(
                root.path().join("CHANGELOG.md"),
                format!("## [1.2.3] — 2026-01-02\n\n{section}"),
            )
            .unwrap();
            let refused = validate(root.path(), "v1.2.3");
            if missing_summary {
                assert!(matches!(refused, Err(MetadataError::MissingSummary { .. })));
            } else {
                assert!(matches!(
                    refused,
                    Err(MetadataError::MissingHighlights { .. })
                ));
            }
        }
    }

    #[test]
    fn stages_only_cli_binary_license_front_door_and_offline_docs() {
        let root = fixture();
        fs::write(root.path().join("LICENSE"), "license").unwrap();
        fs::create_dir_all(root.path().join("packaging/cli")).unwrap();
        fs::write(root.path().join("packaging/cli/README.md"), "cli readme").unwrap();
        fs::write(root.path().join("CHANGELOG.md"), "cli changes").unwrap();
        fs::create_dir_all(root.path().join("docs/cli/formats")).unwrap();
        fs::write(root.path().join("docs/cli/quickstart.md"), "quick").unwrap();
        fs::write(root.path().join("docs/cli/formats/run.md"), "run").unwrap();
        let binary = root.path().join("built-cli");
        fs::write(&binary, "binary").unwrap();
        let output = root.path().join("dist");
        let stage = stage_cli(root.path(), "1.2.3", "linux", "x64", &binary, &output).unwrap();
        assert_eq!(
            fs::read_to_string(stage.join("colosseum-cli")).unwrap(),
            "binary"
        );
        assert!(stage.join("LICENSE").is_file());
        assert_eq!(
            fs::read_to_string(stage.join("README.md")).unwrap(),
            "cli readme"
        );
        assert_eq!(
            fs::read_to_string(stage.join("CHANGELOG.md")).unwrap(),
            "cli changes"
        );
        assert!(stage.join("docs/cli/quickstart.md").is_file());
        assert!(stage.join("docs/cli/formats/run.md").is_file());
        assert!(matches!(
            stage_cli(root.path(), "1.2.3", "linux", "x64", &binary, &output),
            Err(MetadataError::StageExists(_))
        ));
    }

    /// Every operating system ships for both architectures.
    #[test]
    fn staging_takes_every_pair_of_the_released_matrix() {
        let root = fixture();
        let binary = root.path().join("built-cli");
        fs::write(&binary, "binary").unwrap();
        let output = root.path().join("dist");
        for platform in ["windows", "linux", "macos"] {
            for arch in ["x64", "arm64"] {
                let staged = stage_cli(root.path(), "1.2.3", platform, arch, &binary, &output);
                assert!(
                    !matches!(staged, Err(MetadataError::Platform { .. })),
                    "{platform}/{arch} must be staged"
                );
            }
        }
    }
}
