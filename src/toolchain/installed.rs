//! Toolchains `yam toolchain install` put on this machine, or that a bundled install
//! came with, and the target triplets built for them.
//!
//! Both are looked up in user space first, then relative to the `yam` binary
//! (`docs/release.md`, "Two-Tier Path Resolution Fallback Rule").

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Tool, Toolchain, ToolchainError, ToolchainName, exe, std_modules};

/// The toolchain this release of yam uses unless a project pins another.
pub const DEFAULT: &str = "llvm-23.1.6-1";
/// The digest of [`DEFAULT`]'s image index.
pub(crate) const DEFAULT_DIGEST: &str =
    "sha256:82743871e9c6f5db0a608fbed7c21580ebb647ac38658e2826a4b4885e4b3fbb";

/// Written by the `toolchains` repo, at the root of every toolchain.
const TOOLCHAIN_FILE: &str = "yam-toolchain.json";
/// Written last when a target triplet is installed, so an interrupted install doesn't
/// count.
const TARGET_FILE: &str = "yam-target.json";
const TARGET_FORMAT: u32 = 1;
/// Stands for the triplet's own directory in [`TargetInfo`]'s flags, so an installed
/// triplet can be moved.
pub(super) const OUT: &str = "${out}";

/// The default toolchain, on hosts it's published for.
#[must_use]
pub fn default_name() -> Option<ToolchainName> {
    (cfg!(target_os = "linux") && cfg!(target_arch = "x86_64"))
        .then(|| DEFAULT.parse().ok())
        .flatten()
}

/// This machine's own target triplet.
pub(crate) fn host_triplet() -> String {
    let abi = match env::consts::OS {
        "linux" => "linux-gnu",
        "windows" => "windows-mingw_ucrt",
        os => os,
    };
    format!("{}-{abi}", env::consts::ARCH)
}

/// The directories toolchains and target triplets are looked up in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    /// `~/.yam`, or `%LOCALAPPDATA%\YAM` on Windows. `yam` only ever writes here.
    pub user: Option<PathBuf>,
    /// The directory of the running `yam`.
    pub exe_dir: Option<PathBuf>,
}

impl Roots {
    #[must_use]
    pub fn from_env() -> Self {
        let user = if cfg!(windows) {
            env::var_os("LOCALAPPDATA")
                .filter(|dir| !dir.is_empty())
                .map(|dir| PathBuf::from(dir).join("YAM"))
        } else {
            env::home_dir()
                .filter(|dir| !dir.as_os_str().is_empty())
                .map(|dir| dir.join(".yam"))
        };
        let exe_dir = env::current_exe()
            .ok()
            .map(|exe| fs::canonicalize(&exe).unwrap_or(exe))
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        Self { user, exe_dir }
    }

    pub(crate) fn user_toolchain(&self, name: ToolchainName) -> Option<PathBuf> {
        Some(self.user.as_ref()?.join("toolchain").join(name.to_string()))
    }

    pub(crate) fn user_targets(&self, name: ToolchainName) -> Option<PathBuf> {
        Some(self.user.as_ref()?.join("targets").join(name.to_string()))
    }

    /// The bundled toolchain, whichever one it is.
    pub(super) fn bundled_toolchain(&self) -> Option<PathBuf> {
        let dir = self.exe_dir.as_ref()?;
        Some(if cfg!(windows) {
            dir.clone()
        } else {
            dir.join("..").join("libexec").join("yam")
        })
    }

    fn bundled_target(&self, name: ToolchainName, triplet: &str) -> Option<PathBuf> {
        let dir = self.exe_dir.as_ref()?;
        let targets = if cfg!(windows) {
            dir.join("targets")
        } else {
            dir.join("..").join("lib").join("yam")
        };
        Some(targets.join(name.to_string()).join(triplet))
    }

    /// Where `name` is installed.
    #[must_use]
    pub fn find_toolchain(&self, name: ToolchainName) -> Option<PathBuf> {
        [self.user_toolchain(name), self.bundled_toolchain()]
            .into_iter()
            .flatten()
            .find(|dir| toolchain_name(dir) == Some(name))
    }

    /// Where `triplet` is installed for `name`.
    #[must_use]
    pub fn find_target(&self, name: ToolchainName, triplet: &str) -> Option<PathBuf> {
        let user = self.user_targets(name).map(|dir| dir.join(triplet));
        [user, self.bundled_target(name, triplet)]
            .into_iter()
            .flatten()
            .find(|dir| dir.join(TARGET_FILE).is_file())
    }

    /// Every installed toolchain, oldest first, and whether it's in user space.
    #[must_use]
    pub fn toolchains(&self) -> Vec<(ToolchainName, bool)> {
        let user = self.user.as_ref().map(|user| user.join("toolchain"));
        let mut found: Vec<_> = user
            .and_then(|dir| fs::read_dir(dir).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let name = entry.file_name().to_str()?.parse().ok()?;
                (toolchain_name(&entry.path()) == Some(name)).then_some((name, true))
            })
            .collect();
        if let Some(name) = self.bundled_toolchain().and_then(|d| toolchain_name(&d))
            && !found.iter().any(|(n, _)| *n == name)
        {
            found.push((name, false));
        }
        found.sort_unstable();
        found
    }

    /// The files whose presence decides what [`find`] returns.
    pub(super) fn markers(&self, name: ToolchainName) -> Vec<PathBuf> {
        let triplet = host_triplet();
        let toolchains = [self.user_toolchain(name), self.bundled_toolchain()]
            .into_iter()
            .flatten()
            .map(|dir| dir.join(TOOLCHAIN_FILE));
        let targets = [
            self.user_targets(name).map(|dir| dir.join(&triplet)),
            self.bundled_target(name, &triplet),
        ]
        .into_iter()
        .flatten()
        .map(|dir| dir.join(TARGET_FILE));
        toolchains.chain(targets).collect()
    }
}

/// The name in `dir`'s `yam-toolchain.json`, if there's a toolchain there.
pub(crate) fn toolchain_name(dir: &Path) -> Option<ToolchainName> {
    #[derive(Deserialize)]
    struct Info {
        name: String,
    }
    let text = fs::read_to_string(dir.join(TOOLCHAIN_FILE)).ok()?;
    let info: Info = serde_json::from_str(&text).ok()?;
    info.name.parse().ok()
}

/// What yam records about an installed target triplet: how a build uses it, from the
/// recipe it was built by.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct TargetInfo {
    pub format: u32,
    pub triplet: String,
    pub toolchain: String,
    /// Flags for every compile.
    pub compile: Vec<String>,
    /// Flags for every link, after the objects.
    pub link: Vec<String>,
    /// The `libc++.modules.json`.
    pub modules: String,
}

impl TargetInfo {
    pub(super) const FORMAT: u32 = TARGET_FORMAT;

    fn read(dir: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(dir.join(TARGET_FILE)).map_err(|err| err.to_string())?;
        let info: Self = serde_json::from_str(&text).map_err(|err| err.to_string())?;
        if info.format != TARGET_FORMAT {
            return Err(format!(
                "it has format {}, but this yam reads format {TARGET_FORMAT}",
                info.format
            ));
        }
        Ok(info)
    }

    /// Mark `dir` as installed. The file appears complete or not at all.
    pub(super) fn write(&self, dir: &Path) -> std::io::Result<()> {
        let partial = dir.join(format!("{TARGET_FILE}.part"));
        fs::write(&partial, serde_json::to_string_pretty(self)? + "\n")?;
        fs::rename(partial, dir.join(TARGET_FILE))
    }
}

/// The installed toolchain `name`, set up for this machine's own target triplet.
pub(super) fn find(
    roots: &Roots,
    name: ToolchainName,
    pinned: bool,
) -> Result<Toolchain, ToolchainError> {
    let dir = roots
        .find_toolchain(name)
        .ok_or_else(|| ToolchainError::NotInstalled {
            name,
            pinned,
            any: !roots.toolchains().is_empty(),
        })?;
    let triplet = host_triplet();
    let target =
        roots
            .find_target(name, &triplet)
            .ok_or_else(|| ToolchainError::TargetNotInstalled {
                name,
                triplet: triplet.clone(),
            })?;
    let info = TargetInfo::read(&target).map_err(|reason| ToolchainError::BadTarget {
        name,
        dir: target.clone(),
        reason,
    })?;

    let bin = dir.join("bin");
    let tool = |tool: &str| {
        let path = bin.join(exe(tool));
        if path.is_file() {
            Ok(path)
        } else {
            Err(ToolchainError::Incomplete { name, path })
        }
    };
    let out = target.to_string_lossy();
    let flags = |flags: &[String]| -> Vec<OsString> {
        flags
            .iter()
            .map(|flag| flag.replace(OUT, &out).into())
            .collect()
    };
    Ok(Toolchain {
        cxx: Tool {
            path: tool("clang++")?,
            version: name.version,
        },
        scan_deps: Tool {
            path: tool("clang-scan-deps")?,
            version: name.version,
        },
        ar: tool("llvm-ar")?,
        std_modules: std_modules::from_manifest(Path::new(&info.modules.replace(OUT, &out)), None)?,
        compile_flags: flags(&info.compile),
        link_flags: flags(&info.link),
    })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use tempfile::tempdir;

    pub(crate) fn name(text: &str) -> ToolchainName {
        text.parse().unwrap()
    }

    /// A toolchain at `dir`: empty tools and the metadata yam reads.
    pub(crate) fn fake_toolchain(dir: &Path, name: &str) {
        fs::create_dir_all(dir.join("bin")).unwrap();
        for tool in ["clang++", "clang-scan-deps", "llvm-ar"] {
            fs::write(dir.join("bin").join(exe(tool)), "").unwrap();
        }
        fs::write(
            dir.join(TOOLCHAIN_FILE),
            format!("{{\"name\": \"{name}\", \"other\": 1}}"),
        )
        .unwrap();
    }

    /// An installed target triplet at `dir`.
    pub(crate) fn fake_target(dir: &Path, name: &str) {
        let lib = dir.join("libcxx").join("lib");
        fs::create_dir_all(&lib).unwrap();
        fs::write(lib.join("std.cppm"), "").unwrap();
        fs::write(
            lib.join("libc++.modules.json"),
            r#"{"modules": [{"logical-name": "std", "source-path": "std.cppm"}]}"#,
        )
        .unwrap();
        TargetInfo {
            format: TARGET_FORMAT,
            triplet: host_triplet(),
            toolchain: name.into(),
            compile: vec!["-isystem".into(), "${out}/libcxx/include".into()],
            link: vec!["-L${out}/libcxx/lib".into(), "-lc++".into()],
            modules: "${out}/libcxx/lib/libc++.modules.json".into(),
        }
        .write(dir)
        .unwrap();
    }

    fn roots(dir: &Path) -> Roots {
        let exe_dir = if cfg!(windows) {
            dir.join("app")
        } else {
            dir.join("app").join("bin")
        };
        fs::create_dir_all(&exe_dir).unwrap();
        Roots {
            user: Some(dir.join("home")),
            exe_dir: Some(exe_dir),
        }
    }

    const NAME: &str = "llvm-23.1.6-1";

    #[test]
    fn the_default_is_a_valid_name_and_digest() {
        assert_eq!(name(DEFAULT).to_string(), DEFAULT);
        assert_eq!(DEFAULT_DIGEST.len(), "sha256:".len() + 64);
    }

    #[test]
    fn user_space_comes_before_the_bundled_toolchain() {
        let temp = tempdir().unwrap();
        let roots = roots(temp.path());
        let n = name(NAME);
        assert_eq!(roots.find_toolchain(n), None);

        let bundled = roots.bundled_toolchain().unwrap();
        fake_toolchain(&bundled, NAME);
        fake_target(&roots.bundled_target(n, &host_triplet()).unwrap(), NAME);
        assert_eq!(roots.find_toolchain(n), Some(bundled));
        assert_eq!(roots.toolchains(), [(n, false)]);
        find(&roots, n, false).unwrap();

        let user = roots.user_toolchain(n).unwrap();
        fake_toolchain(&user, NAME);
        assert_eq!(roots.find_toolchain(n), Some(user));
        assert_eq!(roots.toolchains(), [(n, true)]);
    }

    #[test]
    fn the_bundled_toolchain_only_counts_under_its_own_name() {
        let temp = tempdir().unwrap();
        let roots = roots(temp.path());
        fake_toolchain(&roots.bundled_toolchain().unwrap(), "llvm-22.1.8-1");
        assert_eq!(roots.find_toolchain(name(NAME)), None);
    }

    #[test]
    fn flags_point_into_the_installed_triplet() {
        let temp = tempdir().unwrap();
        let roots = roots(temp.path());
        let n = name(NAME);
        fake_toolchain(&roots.user_toolchain(n).unwrap(), NAME);
        let target = roots.user_targets(n).unwrap().join(host_triplet());
        fake_target(&target, NAME);
        let toolchain = find(&roots, n, false).unwrap();
        let out = target.display();
        assert_eq!(
            toolchain.compile_flags,
            ["-isystem", &format!("{out}/libcxx/include")]
        );
        assert_eq!(
            toolchain.link_flags,
            [&format!("-L{out}/libcxx/lib"), "-lc++"]
        );
        assert_eq!(toolchain.cxx.version, n.version);
    }

    #[test]
    fn what_is_missing_is_named_with_the_command_to_run() {
        let temp = tempdir().unwrap();
        let roots = roots(temp.path());
        let n = name(NAME);
        let error = |pinned| find(&roots, n, pinned).unwrap_err().to_string();

        let none = error(false);
        assert!(none.starts_with("no toolchain is installed"), "{none}");
        assert!(none.contains("run `yam toolchain install` to"), "{none}");
        let pinned = error(true);
        assert!(pinned.contains("run `yam toolchain install llvm-23.1.6-1`"));

        // An older default doesn't stand in for this release's.
        fake_toolchain(
            &roots.user_toolchain(name("llvm-22.1.8-1")).unwrap(),
            "llvm-22.1.8-1",
        );
        let old = error(false);
        assert!(
            old.contains("this version of yam uses toolchain `llvm-23.1.6-1`"),
            "{old}"
        );

        fake_toolchain(&roots.user_toolchain(n).unwrap(), NAME);
        let target = error(false);
        assert!(target.contains(&host_triplet()), "{target}");
        assert!(target.contains("yam toolchain install llvm-23.1.6-1"));
    }

    #[test]
    fn an_unfinished_triplet_does_not_count() {
        let temp = tempdir().unwrap();
        let roots = roots(temp.path());
        let n = name(NAME);
        let target = roots.user_targets(n).unwrap().join(host_triplet());
        fake_target(&target, NAME);
        fs::remove_file(target.join(TARGET_FILE)).unwrap();
        assert_eq!(roots.find_target(n, &host_triplet()), None);
    }
}
