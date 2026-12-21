//! The product and its package formats.

use std::fmt;

use crate::util::Result;

/// The product named by the positional `cli` argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Product {
    Cli,
}

impl Product {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "cli" => Ok(Self::Cli),
            other => Err(format!("unknown product `{other}`; expected cli")),
        }
    }

    #[must_use]
    pub const fn package(self) -> &'static str {
        match self {
            Self::Cli => "colosseum-cli",
        }
    }

    /// The binary to ship. Built with `--bin`, so a second binary in the
    /// package is not shipped by accident.
    #[must_use]
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Cli => "colosseum-cli",
        }
    }

    /// The product's name in the release tool.
    #[must_use]
    pub const fn release_name(self) -> &'static str {
        match self {
            Self::Cli => "cli",
        }
    }

    /// The script that checks a finished archive.
    #[must_use]
    pub const fn smoke_script(self) -> &'static str {
        match self {
            Self::Cli => "tools/release/Smoke-CliArchive.ps1",
        }
    }
}

impl fmt::Display for Product {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.release_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    TarGz,
}

impl Format {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "zip" => Ok(Self::Zip),
            "tar.gz" => Ok(Self::TarGz),
            other => Err(format!(
                "unknown format `{other}`; expected one of zip, tar.gz"
            )),
        }
    }

    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }

    /// The default for `--format`.
    #[must_use]
    pub fn portable_for(platform: &str) -> Self {
        if platform == "windows" {
            Self::Zip
        } else {
            Self::TarGz
        }
    }

    /// Zip on Windows, tar.gz elsewhere.
    #[must_use]
    pub fn applies_to(self, product: Product, platform: &str, _arch: &str) -> bool {
        match (product, self) {
            (Product::Cli, Self::Zip) => platform == "windows",
            (Product::Cli, Self::TarGz) => platform != "windows",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.extension())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cli_ships_only_the_platform_portable_archive() {
        assert!(Format::Zip.applies_to(Product::Cli, "windows", "x64"));
        assert!(!Format::TarGz.applies_to(Product::Cli, "windows", "x64"));
        assert!(Format::TarGz.applies_to(Product::Cli, "linux", "x64"));
        assert!(Format::TarGz.applies_to(Product::Cli, "macos", "arm64"));
        assert!(!Format::Zip.applies_to(Product::Cli, "linux", "x64"));
    }

    #[test]
    fn the_product_builds_its_own_binary_and_smokes_its_own_archive() {
        assert_eq!(Product::Cli.package(), "colosseum-cli");
        assert_eq!(Product::Cli.binary(), "colosseum-cli");
        assert_eq!(
            Product::Cli.smoke_script(),
            "tools/release/Smoke-CliArchive.ps1"
        );
        let root = crate::util::repository_root();
        assert!(
            root.join(Product::Cli.smoke_script()).is_file(),
            "the smoke script does not exist"
        );
    }

    #[test]
    fn a_platform_gets_exactly_one_portable_archive() {
        assert_eq!(Format::portable_for("windows"), Format::Zip);
        assert_eq!(Format::portable_for("linux"), Format::TarGz);
        assert_eq!(Format::portable_for("macos"), Format::TarGz);
    }
}
