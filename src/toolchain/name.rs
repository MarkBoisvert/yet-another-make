//! Toolchain names: `<family>-<version>-<build>`, such as `llvm-23.1.6-1`
//! (`docs/toolchains.md`, "Toolchain names and versions").

use std::fmt;
use std::str::FromStr;

use super::Version;

/// The only compiler family there is.
const FAMILY: &str = "llvm";

/// A toolchain's full name. It's also a directory name and a registry tag, so nothing
/// but the exact form parses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ToolchainName {
    /// The LLVM release it's built from.
    pub version: Version,
    /// Which build of that release, from 1.
    pub build: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` isn't a toolchain name; they look like `llvm-23.1.6-1`")]
pub struct ParseNameError(String);

impl FromStr for ToolchainName {
    type Err = ParseNameError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let parse = || {
            let rest = text.strip_prefix(FAMILY)?.strip_prefix('-')?;
            let (version, build) = rest.split_once('-')?;
            let mut parts = version.split('.').map(|part| part.parse::<u32>().ok());
            let name = Self {
                version: Version {
                    major: parts.next()??,
                    minor: parts.next()??,
                    patch: parts.next()??,
                },
                build: build.parse().ok()?,
            };
            // Printing it back rules out more parts, `+1` and leading zeros.
            (name.build > 0 && name.to_string() == text).then_some(name)
        };
        parse().ok_or_else(|| ParseNameError(text.to_string()))
    }
}

impl fmt::Display for ToolchainName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{FAMILY}-{}-{}", self.version, self.build)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_the_full_form() {
        let name: ToolchainName = "llvm-23.1.6-1".parse().unwrap();
        assert_eq!(name.version.major, 23);
        assert_eq!(name.build, 1);
        assert_eq!(name.to_string(), "llvm-23.1.6-1");
        for bad in [
            "",
            "23.1.6-1",
            "llvm-23.1.6",
            "llvm-23.1-1",
            "llvm-23.1.6-0",
            "llvm-23.1.6-01",
            "llvm-23.1.6-+1",
            "llvm-23.1.6.1-1",
            "llvm-23.1.6-1/../..",
            "gcc-14.2.0-1",
        ] {
            assert!(bad.parse::<ToolchainName>().is_err(), "{bad}");
        }
    }

    #[test]
    fn orders_by_number_not_text() {
        let name = |text: &str| text.parse::<ToolchainName>().unwrap();
        assert!(name("llvm-23.1.10-1") > name("llvm-23.1.6-2"));
        assert!(name("llvm-23.1.6-10") > name("llvm-23.1.6-9"));
    }
}
