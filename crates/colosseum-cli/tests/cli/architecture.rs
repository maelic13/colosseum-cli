use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn cli_dependency_graph_has_no_windowing_database_or_scheduler_package() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "colosseum-cli",
            "--no-default-features",
            "--target",
            "all",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .current_dir(root)
        .output()
        .expect("cargo tree");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).unwrap();
    let packages = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect::<HashSet<_>>();
    assert!(packages.contains("colosseum-engine"), "{tree}");
    for forbidden in [
        "colosseum-gui",
        "eframe",
        "egui",
        "egui-winit",
        "winit",
        "rusqlite",
        "libsqlite3-sys",
        "crossbeam-channel",
    ] {
        assert!(
            !packages.contains(forbidden),
            "headless CLI depends on forbidden package {forbidden}"
        );
    }
}

#[test]
fn cli_source_has_no_gui_state_or_app_directory_access() {
    let source_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
    let source = source_files(&source_root)
        .into_iter()
        .map(|path| fs::read_to_string(path).unwrap())
        .collect::<String>();
    for forbidden in [
        "AppDirs",
        "EngineLibrary",
        "ProjectDirs",
        "APPDATA",
        "engines.json",
        "colosseum.sqlite",
    ] {
        assert!(
            !source.contains(forbidden),
            "CLI source contains {forbidden}"
        );
    }
}

fn workflow(name: &str) -> String {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(".github/workflows").join(name)).unwrap()
}

/// A tag alone publishes, one job alone may write, and the archives are an
/// exact list checked by name and count.
#[test]
fn only_a_tag_publishes_and_only_the_exact_archives() {
    let release = workflow("release.yml");
    assert!(release.contains("  push:\n    tags:\n      - 'v[0-9]+.[0-9]+.[0-9]+'\n"));
    assert!(
        release.contains("github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')")
    );
    assert!(release.contains("permissions:\n  contents: read"));
    assert_eq!(release.matches("contents: write").count(), 1);
    assert!(release.contains("cargo xtask package cli"));
    assert!(release.contains("test \"$(find release-artifacts -maxdepth 1 -type f | wc -l)\""));
    assert!(
        release.contains(
            r#"for file in "${expected[@]}"; do test -f "release-artifacts/$file"; done"#
        )
    );
    // A patch tagged on an older line must not displace the latest release.
    assert!(release.contains("\n          make_latest: ${{ steps.line.outputs.latest }}\n"));
}

/// Both workflows gate a pull request into master through one job each, which
/// always runs, because GitHub counts a skipped check as passed.
#[test]
fn both_workflows_gate_pull_requests_into_master() {
    for (name, required) in [
        ("ci.yml", "name: CI complete"),
        ("release.yml", "name: Verify the complete matrix"),
    ] {
        let text = workflow(name);
        assert!(
            text.contains("  pull_request:\n    branches: [master]\n"),
            "{name}"
        );
        assert!(text.contains("workflow_dispatch:"), "{name}");
        let (_, job) = text.split_once(required).unwrap();
        let job = job.split("steps:").next().unwrap();
        assert!(job.contains("always()"), "{name}: {job}");
    }
}

/// `rust-toolchain.toml` pins an exact release, the manifest's `rust-version`
/// names the same one, and no workflow installs another.
#[test]
fn every_build_uses_the_pinned_toolchain() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let toolchain = fs::read_to_string(root.join("rust-toolchain.toml")).unwrap();
    let channel = toolchain
        .lines()
        .find_map(|line| line.trim().strip_prefix("channel = "))
        .expect("rust-toolchain.toml names a channel")
        .trim_matches('"');
    let parts: Vec<&str> = channel.split('.').collect();
    assert!(
        parts.len() == 3 && parts.iter().all(|part| part.parse::<u32>().is_ok()),
        "the channel is an exact release, not {channel}"
    );

    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        manifest.contains(&format!("rust-version = \"{}.{}\"", parts[0], parts[1])),
        "the workspace rust-version matches the pinned {channel}"
    );

    for workflow in ["ci.yml", "release.yml"] {
        let text = self::workflow(workflow);
        assert!(!text.contains("rust-toolchain@"), "{workflow}");
        assert!(!text.contains("toolchain: stable"), "{workflow}");
    }
}

#[test]
fn user_facing_documentation_links_this_repository() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut documents = vec![
        root.join("README.md"),
        root.join("packaging/cli/README.md"),
        root.join("CHANGELOG.md"),
    ];
    documents.extend(
        fs::read_dir(root.join("docs/cli"))
            .unwrap()
            .map(|entry| entry.unwrap().path()),
    );

    for document in documents {
        let text = fs::read_to_string(&document).unwrap();
        // `maelic13/colosseum` is the desktop application. It may be named,
        // but the CLI's releases, issues and sources are elsewhere.
        for old in [
            "github.com/maelic13/colosseum/releases",
            "github.com/maelic13/colosseum/issues",
            "github.com/maelic13/colosseum/blob",
            "github.com/maelic13/colosseum/tree",
            "github.com/maelic13/colosseum.git",
            "github.com/maelic13/colosseum#readme",
            "github.com/maelic13/colosseum-gui",
            "tag%3Acli-v",
        ] {
            assert!(!text.contains(old), "{} links {old}", document.display());
        }
    }
}

/// A Windows console decodes output in its own code page, so any non-ASCII
/// symbol the CLI prints arrives garbled. Comments may hold them.
#[test]
fn what_the_cli_prints_is_ascii() {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..");
    // Inputs, not output: tests that non-ASCII input is read correctly.
    let inputs = ["# a comment, \u{e9} and all", "\"non-ascii-\u{17e}\""];
    let mut violations = Vec::new();
    for name in [
        "colosseum-core",
        "colosseum-application",
        "colosseum-uci",
        "colosseum-engine",
        "colosseum-cli",
    ] {
        for path in source_files(&crates.join(name).join("src")) {
            let text = fs::read_to_string(&path).unwrap();
            for (number, line) in text.lines().enumerate() {
                let code = code_part(line);
                if inputs.iter().any(|input| code.contains(input)) {
                    continue;
                }
                if !code.is_ascii() || has_non_ascii_escape(code) {
                    violations.push(format!(
                        "{}:{}: {}",
                        path.display(),
                        number + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "non-ASCII text the CLI may print:\n{}",
        violations.join("\n")
    );
}

/// A line without its `//` comment, if it has one outside a string literal.
fn code_part(line: &str) -> &str {
    let mut in_string = false;
    let mut previous = ' ';
    for (index, character) in line.char_indices() {
        if character == '"' && previous != '\\' {
            in_string = !in_string;
        } else if !in_string && line[index..].starts_with("//") {
            return &line[..index];
        }
        previous = character;
    }
    line
}

/// Whether `code` writes a non-ASCII character as a `\u{...}` escape.
fn has_non_ascii_escape(code: &str) -> bool {
    code.split("\\u{").skip(1).any(|rest| {
        rest.split_once('}')
            .and_then(|(hex, _)| u32::from_str_radix(hex, 16).ok())
            .is_some_and(|value| value > 0x7f)
    })
}

fn source_files(directory: &std::path::Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(source_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}
