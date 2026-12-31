//! The Clang toolchain a build uses: `clang++`, `clang-scan-deps`, `llvm-ar`, and the
//! C++ standard library it compiles against.
//!
//! A build uses the toolchain its project pins, or else this release's default
//! ([`installed::DEFAULT`]), as `yam toolchain install` installed it ([`installed`]).
//! It never uses another one, and never installs anything.
//!
//! Hosts that no toolchain is published for yet use a Clang from `PATH` instead:
//! `clang++`, then versioned names such as `clang++-22`. It must be Clang 22 or newer.
//! `clang-scan-deps` must have the same major version, and is looked up next to
//! `clang++` first. So is `llvm-ar`, falling back to `PATH` and then `ar`.
//!
//! Looking on `PATH` runs `clang++` and `clang-scan-deps` (three process spawns), so a
//! build reuses the last build's result while nothing discovery looked at has changed:
//! see [`Toolchain::discover_cached`].

pub mod installed;
mod name;
pub(crate) mod registry;
pub(crate) mod runtimes;
mod std_modules;

use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

pub use installed::Roots;
pub use name::{ParseNameError, ToolchainName};
pub use std_modules::{ModuleSource, StdModules};

/// The oldest Clang major version yam supports.
pub const MIN_CLANG_MAJOR: u32 = 22;

/// How many major versions past [`MIN_CLANG_MAJOR`] are tried as versioned names on
/// `PATH` (`clang++-22` … `clang++-30`).
const NEWER_MAJORS: u32 = 8;

/// The tools a build runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toolchain {
    pub cxx: Tool,
    pub scan_deps: Tool,
    /// `llvm-ar`, or `ar` when there's no `llvm-ar`.
    pub ar: PathBuf,
    pub std_modules: StdModules,
    /// What every compile is passed to use the toolchain's C++ standard library.
    pub compile_flags: Vec<OsString>,
    /// What every link is passed for it, after the objects.
    pub link_flags: Vec<OsString>,
}

/// One located executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub path: PathBuf,
    pub version: Version,
}

/// A tool's version, from its `--version` output.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    /// The first `version X.Y.Z` in `--version` output, e.g. `Ubuntu clang version
    /// 22.1.8 (…)` or `LLVM version 22.1.8`. Missing minor or patch numbers are 0.
    #[must_use]
    pub fn parse(output: &str) -> Option<Self> {
        const MARKER: &str = "version ";
        let start = output.find(MARKER)? + MARKER.len();
        let token = output[start..].split_whitespace().next()?;
        let mut parts = token.split('.').map(|part| {
            let digits = part
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(part.len());
            part[..digits].parse::<u32>().ok()
        });
        let major = parts.next().flatten()?;
        let mut next = || parts.next().flatten().unwrap_or(0);
        Some(Self {
            major,
            minor: next(),
            patch: next(),
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// What to look for and where. [`Search::from_env`] reads the real environment; tests
/// build one by hand.
#[derive(Clone, Debug, Default)]
pub struct Search {
    /// The installed toolchain to use, or `None` to look for a Clang on `path`.
    pub wanted: Option<ToolchainName>,
    /// Whether the project pinned [`Self::wanted`].
    pub pinned: bool,
    pub roots: Roots,
    pub path: Vec<PathBuf>,
}

impl Search {
    /// The search a project with this pin makes in this process.
    #[must_use]
    pub fn from_env(pin: Option<ToolchainName>) -> Self {
        let wanted = pin.or_else(installed::default_name);
        let path = match wanted {
            Some(_) => Vec::new(),
            None => env::var_os("PATH").map_or_default(|path| env::split_paths(&path).collect()),
        };
        Self {
            wanted,
            pinned: pin.is_some(),
            roots: Roots::from_env(),
            path,
        }
    }
}

/// A candidate that was found but not used, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rejected {
    pub path: PathBuf,
    pub reason: String,
}

/// Why the toolchain couldn't be located.
#[derive(Debug, thiserror::Error)]
pub enum ToolchainError {
    #[error("{}", not_installed(*name, *pinned, *any))]
    NotInstalled {
        name: ToolchainName,
        /// Whether the project asked for it, rather than this release of yam.
        pinned: bool,
        /// Whether any other toolchain is installed.
        any: bool,
    },

    #[error(
        "target `{triplet}` isn't installed for toolchain `{name}`\n\n\
         help: run `yam toolchain install {name}` to finish installing it"
    )]
    TargetNotInstalled {
        name: ToolchainName,
        triplet: String,
    },

    #[error(
        "can't use the target installed at `{}`: {reason}\n\n\
         help: run `yam toolchain remove {name}`, then `yam toolchain install {name}`",
        dir.display()
    )]
    BadTarget {
        name: ToolchainName,
        dir: PathBuf,
        reason: String,
    },

    #[error(
        "toolchain `{name}` has no `{}`\n\n\
         help: run `yam toolchain remove {name}`, then `yam toolchain install {name}`",
        path.display()
    )]
    Incomplete { name: ToolchainName, path: PathBuf },

    #[error("{}", not_found(tool, wanted, rejected, help))]
    NotFound {
        tool: &'static str,
        wanted: String,
        rejected: Vec<Rejected>,
        help: String,
    },

    #[error(
        "`{}` has no libc++ module sources (libc++.modules.json)\n\n\
         help: install libc++ for Clang {major} (on Debian/Ubuntu: libc++-{major}-dev \
         and libc++abi-{major}-dev)",
        cxx.display()
    )]
    NoStdModules { cxx: PathBuf, major: u32 },

    #[error("failed to read `{}`: {reason}", manifest.display())]
    StdManifest { manifest: PathBuf, reason: String },

    #[error(
        "`{}` lists the `std` module at `{}`, which doesn't exist\n\n\
         help: reinstall libc++ for this Clang",
        manifest.display(),
        source_path.display()
    )]
    StdSourceMissing {
        manifest: PathBuf,
        source_path: PathBuf,
    },
}

fn not_installed(name: ToolchainName, pinned: bool, any: bool) -> String {
    if pinned {
        format!(
            "toolchain `{name}`, which this project pins, isn't installed\n\n\
             help: run `yam toolchain install {name}`"
        )
    } else if any {
        format!(
            "this version of yam uses toolchain `{name}`, which isn't installed\n\n\
             help: run `yam toolchain install` to install it, or pin an installed one with \
             `toolchain = \"<toolchain>\"` in `[project]` (see `yam toolchain list`)"
        )
    } else {
        format!(
            "no toolchain is installed\n\n\
             help: run `yam toolchain install` to install the default toolchain ({name})"
        )
    }
}

fn not_found(tool: &str, wanted: &str, rejected: &[Rejected], help: &str) -> String {
    let mut message = format!("could not find {tool} ({wanted})");
    if !rejected.is_empty() {
        message.push('\n');
        for candidate in rejected {
            let _ = write!(
                message,
                "\n  skipped `{}`: {}",
                candidate.path.display(),
                candidate.reason
            );
        }
    }
    message.push_str("\n\nhelp: ");
    message.push_str(help);
    message
}

impl Toolchain {
    /// Locate the toolchain for a project that pins `pin`, or nothing.
    ///
    /// # Errors
    ///
    /// Fails if the toolchain isn't installed or is incomplete. On a host with no
    /// published toolchain, fails if a tool is missing or too old, or libc++'s module
    /// sources can't be found.
    pub fn discover(pin: Option<ToolchainName>) -> Result<Self, ToolchainError> {
        Self::discover_in(&Search::from_env(pin))
    }

    /// Like [`Self::discover`], but reuses `cached` (the last build's result) when
    /// its fingerprint still matches, which spawns no processes. Returns the
    /// toolchain, and a new cache entry when discovery had to run.
    ///
    /// # Errors
    ///
    /// As [`Self::discover`], when the cache doesn't match.
    pub fn discover_cached(
        cached: Option<&Cached>,
        pin: Option<ToolchainName>,
    ) -> Result<(Self, Option<Cached>), ToolchainError> {
        let search = Search::from_env(pin);
        if let Some(cached) = cached
            && cached.fingerprint == fingerprint(&search, &cached.toolchain)
        {
            return Ok((cached.toolchain.clone(), None));
        }
        let toolchain = Self::discover_in(&search)?;
        let entry = Cached {
            fingerprint: fingerprint(&search, &toolchain),
            toolchain: toolchain.clone(),
        };
        Ok((toolchain, Some(entry)))
    }

    fn discover_in(search: &Search) -> Result<Self, ToolchainError> {
        if let Some(name) = search.wanted {
            return installed::find(&search.roots, name, search.pinned);
        }
        let cxx = find_cxx(search, &run_version)?;
        let scan_deps = find_scan_deps(search, &cxx, &run_version)?;
        let ar = find_archiver(search, &cxx)?;
        let std_modules = std_modules::locate(&cxx)?;
        // Link the libc++ that matches the headers, not whichever one the linker finds
        // first (Homebrew's is outside the default search path).
        let mut link_flags = vec![OsString::from("-stdlib=libc++")];
        if let Some(dir) = libcxx_dir(&std_modules) {
            link_flags.push(format!("-L{}", dir.display()).into());
            if cfg!(target_os = "macos") {
                link_flags.push(format!("-Wl,-rpath,{}", dir.display()).into());
            }
        }
        Ok(Self {
            cxx,
            scan_deps,
            ar,
            std_modules,
            compile_flags: vec!["-stdlib=libc++".into()],
            link_flags,
        })
    }
}

/// The directory holding libc++ itself: the one with `libc++.modules.json` in it.
fn libcxx_dir(modules: &StdModules) -> Option<PathBuf> {
    fs::canonicalize(&modules.manifest)
        .unwrap_or_else(|_| modules.manifest.clone())
        .parent()
        .map(Path::to_path_buf)
}

/// A discovered toolchain, kept in the build state file, with a fingerprint of
/// everything discovery depended on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cached {
    pub fingerprint: [u8; 32],
    pub toolchain: Toolchain,
}

/// A hash of what discovering `toolchain` under `search` depended on:
/// - the search itself: the toolchain wanted and where installed ones are, or `PATH`;
/// - for an installed toolchain, the stat of every file that marks one as installed,
///   so installing or removing one changes it;
/// - otherwise, the modification time of every directory searched, so a tool installed,
///   removed or relinked there (package managers rename files into place) changes it;
/// - the stat of each file found, and of the symlink to it, so an upgrade in place
///   changes it.
///
/// It costs about 15 `stat` calls for an installed toolchain. On `PATH` it's a few
/// dozen, against three process spawns for discovery.
fn fingerprint(search: &Search, toolchain: &Toolchain) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"yam-toolchain\0");
    let mut field = |bytes: &[u8]| {
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    };
    if let Some(name) = search.wanted {
        field(name.to_string().as_bytes());
        for marker in search.roots.markers(name) {
            field(marker.as_os_str().as_encoded_bytes());
            field(&stat_bytes(fs::metadata(&marker)));
        }
    } else {
        let (_, sibling_dirs) = siblings(&toolchain.cxx, "");
        for dir in search.path.iter().chain(&sibling_dirs) {
            field(dir.as_os_str().as_encoded_bytes());
            field(&stat_bytes(fs::metadata(dir)));
        }
    }

    let modules = &toolchain.std_modules;
    let files = [
        &toolchain.cxx.path,
        &toolchain.scan_deps.path,
        &toolchain.ar,
        &modules.manifest,
        &modules.std.source,
    ]
    .into_iter()
    .chain(modules.std_compat.as_ref().map(|m| &m.source));
    for file in files {
        field(file.as_os_str().as_encoded_bytes());
        field(&stat_bytes(fs::metadata(file)));
        field(&stat_bytes(fs::symlink_metadata(file)));
    }
    *hasher.finalize().as_bytes()
}

/// A file's modification time and size as bytes, or nothing if it's missing.
fn stat_bytes(meta: std::io::Result<fs::Metadata>) -> Vec<u8> {
    let Ok(meta) = meta else {
        return Vec::new();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_nanos());
    let mut bytes = mtime.to_le_bytes().to_vec();
    bytes.extend_from_slice(&meta.len().to_le_bytes());
    bytes
}

/// Runs a tool's `--version`. Tests substitute a fake that reads the file instead.
type Probe<'a> = &'a dyn Fn(&Path) -> Result<String, String>;

fn run_version(tool: &Path) -> Result<String, String> {
    let output = Command::new(tool)
        .arg("--version")
        .output()
        .map_err(|err| format!("failed to run it: {err}"))?;
    if !output.status.success() {
        return Err(format!("`--version` failed ({})", output.status));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// What a candidate's version must satisfy.
struct Requirement<'a> {
    describe: String,
    accepts: &'a dyn Fn(Version) -> bool,
}

/// Probe `path`: the tool if it's acceptable, otherwise why not.
fn check(path: &Path, requirement: &Requirement, probe: Probe) -> Result<Tool, String> {
    let output = probe(path)?;
    let version =
        Version::parse(&output).ok_or_else(|| "unrecognized `--version` output".to_string())?;
    if (requirement.accepts)(version) {
        Ok(Tool {
            path: path.to_path_buf(),
            version,
        })
    } else {
        Err(format!("version {version}, need {}", requirement.describe))
    }
}

/// Try `candidates` in order, skipping missing files.
fn first_acceptable(
    candidates: impl IntoIterator<Item = PathBuf>,
    requirement: &Requirement,
    probe: Probe,
    rejected: &mut Vec<Rejected>,
) -> Option<Tool> {
    for path in candidates {
        if !path.is_file() || rejected.iter().any(|r| r.path == path) {
            continue;
        }
        match check(&path, requirement, probe) {
            Ok(tool) => return Some(tool),
            Err(reason) => rejected.push(Rejected { path, reason }),
        }
    }
    None
}

/// `name` with the platform's executable suffix.
fn exe(name: &str) -> String {
    let suffix = env::consts::EXE_SUFFIX;
    if suffix.is_empty() || name.ends_with(suffix) {
        name.to_string()
    } else {
        format!("{name}{suffix}")
    }
}

/// Every `dir/name`, names outermost.
fn in_dirs<'a>(names: &'a [String], dirs: &'a [PathBuf]) -> impl Iterator<Item = PathBuf> + 'a {
    names
        .iter()
        .flat_map(move |name| dirs.iter().map(move |dir| dir.join(name)))
}

fn find_cxx(search: &Search, probe: Probe) -> Result<Tool, ToolchainError> {
    let requirement = Requirement {
        describe: format!("{MIN_CLANG_MAJOR} or newer"),
        accepts: &|version| version.major >= MIN_CLANG_MAJOR,
    };
    let names: Vec<String> = std::iter::once(exe("clang++"))
        .chain(
            (MIN_CLANG_MAJOR..=MIN_CLANG_MAJOR + NEWER_MAJORS)
                .rev()
                .map(|major| exe(&format!("clang++-{major}"))),
        )
        .collect();
    let candidates = in_dirs(&names, &search.path);

    let mut rejected = Vec::new();
    first_acceptable(candidates, &requirement, probe, &mut rejected).ok_or_else(|| {
        ToolchainError::NotFound {
            tool: "clang++",
            wanted: format!("Clang {MIN_CLANG_MAJOR} or newer"),
            rejected,
            help: format!("install Clang {MIN_CLANG_MAJOR} or newer and put it on PATH"),
        }
    })
}

fn find_scan_deps(search: &Search, cxx: &Tool, probe: Probe) -> Result<Tool, ToolchainError> {
    let major = cxx.version.major;
    let requirement = Requirement {
        describe: format!("{major}.x to match clang++"),
        accepts: &|version| version.major == major,
    };
    let (sibling_names, sibling_dirs) = siblings(cxx, "clang-scan-deps");
    let names = [
        exe(&format!("clang-scan-deps-{major}")),
        exe("clang-scan-deps"),
    ];
    let candidates = in_dirs(&sibling_names, &sibling_dirs).chain(in_dirs(&names, &search.path));

    let mut rejected = Vec::new();
    first_acceptable(candidates, &requirement, probe, &mut rejected).ok_or_else(|| {
        ToolchainError::NotFound {
            tool: "clang-scan-deps",
            wanted: format!("Clang {major}, to match `{}`", cxx.path.display()),
            rejected,
            help: format!(
                "install clang-scan-deps for Clang {major} (on Debian/Ubuntu: \
                 clang-tools-{major})"
            ),
        }
    })
}

/// Where to look for `tool` next to `cxx`, as names and directories. `clang++-22`
/// pairs with `<tool>-22`, and both the path as found and its real location are
/// searched (e.g. `/usr/bin/clang++-22` is a symlink into `/usr/lib/llvm-22/bin/`).
fn siblings(cxx: &Tool, tool: &str) -> (Vec<String>, Vec<PathBuf>) {
    let suffix = cxx
        .path
        .file_stem()
        .and_then(OsStr::to_str)
        .and_then(|stem| stem.strip_prefix("clang++"))
        .unwrap_or_default();
    let mut names = vec![exe(&format!("{tool}{suffix}"))];
    if !suffix.is_empty() {
        names.push(exe(tool));
    }
    let mut dirs: Vec<PathBuf> = cxx
        .path
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    if let Some(real) = fs::canonicalize(&cxx.path)
        .ok()
        .and_then(|real| real.parent().map(Path::to_path_buf))
        && !dirs.contains(&real)
    {
        dirs.push(real);
    }
    (names, dirs)
}

/// The static-library archiver: `llvm-ar` from the same install as `cxx`, else the
/// `PATH` `llvm-ar`, else the system `ar`.
fn find_archiver(search: &Search, cxx: &Tool) -> Result<PathBuf, ToolchainError> {
    let major = cxx.version.major;
    let (sibling_names, sibling_dirs) = siblings(cxx, "llvm-ar");
    let names = [exe(&format!("llvm-ar-{major}")), exe("llvm-ar"), exe("ar")];
    in_dirs(&sibling_names, &sibling_dirs)
        .chain(in_dirs(&names, &search.path))
        .find(|path| path.is_file())
        .ok_or_else(|| ToolchainError::NotFound {
            tool: "llvm-ar",
            wanted: "or `ar`".into(),
            rejected: Vec::new(),
            help: format!("install llvm-ar for Clang {major} (on Debian/Ubuntu: llvm-{major})"),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Reads a fake tool, whose content is its `--version` output.
    fn fake_probe(path: &Path) -> Result<String, String> {
        fs::read_to_string(path).map_err(|err| err.to_string())
    }

    /// Writes a fake tool `name` in `dir` reporting `version`.
    fn tool(dir: &Path, name: &str, version: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let path = dir.join(exe(name));
        fs::write(&path, format!("Ubuntu clang version {version} (fake)\n")).unwrap();
        path
    }

    fn search(path: &[&Path]) -> Search {
        Search {
            path: path.iter().map(|dir| dir.to_path_buf()).collect(),
            ..Search::default()
        }
    }

    fn cxx(search: &Search) -> Result<Tool, ToolchainError> {
        find_cxx(search, &fake_probe)
    }

    #[test]
    fn parses_versions() {
        let v = |major, minor, patch| Version {
            major,
            minor,
            patch,
        };
        assert_eq!(
            Version::parse("Ubuntu clang version 22.1.8 (++2026)\nTarget: x"),
            Some(v(22, 1, 8))
        );
        assert_eq!(
            Version::parse("Ubuntu LLVM version 22.1.8\n  Optimized build."),
            Some(v(22, 1, 8))
        );
        assert_eq!(Version::parse("clang version 23.0.0git"), Some(v(23, 0, 0)));
        assert_eq!(
            Version::parse("Homebrew clang version 22"),
            Some(v(22, 0, 0))
        );
        assert_eq!(Version::parse("gcc (GCC) 14.2.0"), None);
        assert_eq!(v(22, 1, 8).to_string(), "22.1.8");
    }

    #[test]
    fn skips_an_old_clang_for_a_versioned_one() {
        let temp = tempdir().unwrap();
        let old = tool(&temp.path().join("bin"), "clang++", "18.1.3");
        let new = tool(&temp.path().join("bin"), "clang++-22", "22.1.8");
        let found = cxx(&search(&[&temp.path().join("bin")])).unwrap();
        assert_eq!(found.path, new);
        assert_ne!(found.path, old);
    }

    #[test]
    fn prefers_the_unversioned_name_and_earlier_path_entries() {
        let temp = tempdir().unwrap();
        let (a, b) = (temp.path().join("a"), temp.path().join("b"));
        tool(&a, "clang++-23", "23.0.0");
        let plain = tool(&b, "clang++", "22.1.8");
        assert_eq!(cxx(&search(&[&a, &b])).unwrap().path, plain);

        let first = tool(&a, "clang++", "22.1.0");
        assert_eq!(cxx(&search(&[&a, &b])).unwrap().path, first);
    }

    #[test]
    fn missing_clang_is_actionable() {
        let temp = tempdir().unwrap();
        let old = tool(temp.path(), "clang++", "18.1.3");
        let err = cxx(&search(&[temp.path()])).unwrap_err().to_string();
        assert_eq!(
            err,
            format!(
                "could not find clang++ (Clang 22 or newer)\n\n  skipped `{}`: version \
                 18.1.3, need 22 or newer\n\nhelp: install Clang 22 or newer and put \
                 it on PATH",
                old.display()
            )
        );
    }

    #[test]
    fn scan_deps_comes_from_the_same_install() {
        let temp = tempdir().unwrap();
        let llvm = temp.path().join("llvm-22").join("bin");
        let bin = temp.path().join("bin");
        let clang = tool(&llvm, "clang++", "22.1.8");
        let sibling = tool(&llvm, "clang-scan-deps", "22.1.8");
        tool(&bin, "clang-scan-deps", "22.1.8");
        let cxx = check(&clang, &any_version(), &fake_probe).unwrap();
        let found = find_scan_deps(&search(&[&bin]), &cxx, &fake_probe).unwrap();
        assert_eq!(found.path, sibling);
    }

    #[test]
    fn scan_deps_keeps_the_versioned_suffix_and_matches_the_major() {
        let temp = tempdir().unwrap();
        let bin = temp.path().join("bin");
        let clang = tool(&bin, "clang++-22", "22.1.8");
        tool(&bin, "clang-scan-deps", "18.1.3");
        let versioned = tool(&bin, "clang-scan-deps-22", "22.1.8");
        let cxx = check(&clang, &any_version(), &fake_probe).unwrap();
        assert_eq!(
            find_scan_deps(&search(&[&bin]), &cxx, &fake_probe)
                .unwrap()
                .path,
            versioned
        );

        fs::remove_file(&versioned).unwrap();
        let err = find_scan_deps(&search(&[&bin]), &cxx, &fake_probe)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("version 18.1.3, need 22.x to match clang++"),
            "{err}"
        );
        assert!(err.contains("clang-tools-22"), "{err}");
    }

    #[test]
    fn archiver_prefers_llvm_ar_next_to_clang_then_falls_back_to_ar() {
        let temp = tempdir().unwrap();
        let llvm = temp.path().join("llvm");
        let bin = temp.path().join("bin");
        let clang = tool(&llvm, "clang++-22", "22.1.8");
        let cxx = check(&clang, &any_version(), &fake_probe).unwrap();
        let system_ar = tool(&bin, "ar", "");
        assert_eq!(find_archiver(&search(&[&bin]), &cxx).unwrap(), system_ar);

        let on_path = tool(&bin, "llvm-ar", "");
        assert_eq!(find_archiver(&search(&[&bin]), &cxx).unwrap(), on_path);

        let sibling = tool(&llvm, "llvm-ar-22", "");
        assert_eq!(find_archiver(&search(&[&bin]), &cxx).unwrap(), sibling);

        let empty = tempdir().unwrap();
        let lone = check(
            &tool(empty.path(), "clang++", "22.1.8"),
            &any_version(),
            &fake_probe,
        )
        .unwrap();
        let err = find_archiver(&search(&[]), &lone).unwrap_err().to_string();
        assert!(err.contains("llvm-22"), "{err}");
    }

    /// A fake install in `temp/llvm`, found through a `PATH` of `temp/bin` and it.
    fn fake_install(temp: &Path) -> (Search, Toolchain) {
        let llvm = temp.join("llvm");
        let clang = tool(&llvm, "clang++", "22.1.8");
        let scan = tool(&llvm, "clang-scan-deps", "22.1.8");
        let ar = tool(&llvm, "llvm-ar", "");
        let manifest = llvm.join("libc++.modules.json");
        let std = llvm.join("std.cppm");
        fs::write(&manifest, "{}").unwrap();
        fs::write(&std, "export module std;").unwrap();
        fs::create_dir_all(temp.join("bin")).unwrap();
        let search = search(&[&temp.join("bin"), &llvm]);
        let toolchain = Toolchain {
            cxx: check(&clang, &any_version(), &fake_probe).unwrap(),
            scan_deps: check(&scan, &any_version(), &fake_probe).unwrap(),
            ar,
            std_modules: StdModules {
                manifest,
                std: ModuleSource {
                    source: std,
                    system_include_dirs: Vec::new(),
                },
                std_compat: None,
            },
            compile_flags: Vec::new(),
            link_flags: Vec::new(),
        };
        (search, toolchain)
    }

    #[test]
    fn the_fingerprint_holds_until_something_discovery_saw_changes() {
        let temp = tempdir().unwrap();
        let (search, toolchain) = fake_install(temp.path());
        let first = fingerprint(&search, &toolchain);
        assert_eq!(fingerprint(&search, &toolchain), first);

        // A replaced compiler.
        let clang = &toolchain.cxx.path;
        fs::write(clang, "Ubuntu clang version 22.1.9 (fake, upgraded)\n").unwrap();
        let upgraded = fingerprint(&search, &toolchain);
        assert_ne!(upgraded, first);

        // A new tool in a directory on `PATH`, which could shadow the one found. The
        // directory's mtime is set by hand so the test doesn't depend on the clock's
        // resolution; Windows can't open a directory to do that.
        #[cfg(unix)]
        {
            let file = fs::File::options().write(true).open(clang).unwrap();
            file.set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            let settled = fingerprint(&search, &toolchain);
            tool(&temp.path().join("bin"), "clang++", "23.1.0");
            let bin = fs::File::open(temp.path().join("bin")).unwrap();
            bin.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7))
                .unwrap();
            assert_ne!(fingerprint(&search, &toolchain), settled);
        }

        // A different `PATH`.
        let mut shorter = search.clone();
        shorter.path.pop();
        assert_ne!(
            fingerprint(&shorter, &toolchain),
            fingerprint(&search, &toolchain)
        );
    }

    #[test]
    fn the_fingerprint_follows_what_is_installed() {
        use installed::tests::{fake_target, fake_toolchain, name};
        let temp = tempdir().unwrap();
        let (n, other) = (name("llvm-23.1.6-1"), name("llvm-23.1.6-2"));
        let search = Search {
            wanted: Some(n),
            roots: Roots {
                user: Some(temp.path().join("home")),
                exe_dir: Some(temp.path().join("app")),
            },
            ..Search::default()
        };
        let install = |n: ToolchainName| {
            let target = search.roots.user_targets(n).unwrap();
            fake_toolchain(&search.roots.user_toolchain(n).unwrap(), &n.to_string());
            fake_target(&target.join(installed::host_triplet()), &n.to_string());
        };
        install(n);
        let toolchain = Toolchain::discover_in(&search).unwrap();
        let first = fingerprint(&search, &toolchain);

        // Another toolchain doesn't matter, unless it's the one wanted.
        install(other);
        assert_eq!(fingerprint(&search, &toolchain), first);
        let mut pinned = search.clone();
        pinned.wanted = Some(other);
        assert_ne!(fingerprint(&pinned, &toolchain), first);

        fs::remove_dir_all(search.roots.user_targets(n).unwrap()).unwrap();
        assert_ne!(fingerprint(&search, &toolchain), first);
        assert!(Toolchain::discover_in(&search).is_err());
    }

    /// A second build reuses the cached toolchain, and a stale cache is replaced.
    #[test]
    fn discovery_reuses_a_matching_cache() {
        let Ok((toolchain, Some(cached))) = Toolchain::discover_cached(None, None) else {
            return;
        };
        assert_eq!(cached.toolchain, toolchain);
        let (again, none) = Toolchain::discover_cached(Some(&cached), None).unwrap();
        assert_eq!((again, none), (toolchain.clone(), None));

        let stale = Cached {
            fingerprint: [0; 32],
            toolchain: toolchain.clone(),
        };
        let (_, replaced) = Toolchain::discover_cached(Some(&stale), None).unwrap();
        assert_eq!(replaced, Some(cached));
    }

    fn any_version() -> Requirement<'static> {
        Requirement {
            describe: String::new(),
            accepts: &|_| true,
        }
    }

    /// Runs discovery against the real environment. CI installs Clang 22 with libc++
    /// on Linux and macOS, so there it must succeed; elsewhere a missing toolchain
    /// only skips the test.
    #[test]
    fn discovers_the_installed_toolchain() {
        match Toolchain::discover(None) {
            Ok(toolchain) => {
                eprintln!("{toolchain:#?}");
                assert!(toolchain.cxx.version.major >= MIN_CLANG_MAJOR);
                assert_eq!(
                    toolchain.scan_deps.version.major,
                    toolchain.cxx.version.major
                );
                assert!(toolchain.std_modules.std.source.is_file());
            }
            Err(err) if env::var_os("CI").is_some() && !cfg!(windows) => {
                panic!("toolchain discovery failed in CI: {err}");
            }
            Err(err) => eprintln!("skipping: {err}"),
        }
    }
}
