//! Configuring the CMake + ninja side of a benchmark project with the same compiler
//! and libc++ that yam uses.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use yet_another_make::toolchain::{ModuleSource, Toolchain};

use crate::project::{self, Style};

/// The build directory, next to yam's `target/`.
pub const BUILD_DIR: &str = "build-cmake";

/// The `CMAKE_EXPERIMENTAL_CXX_IMPORT_STD` value for each CMake version, from that
/// version's `Help/dev/experimental.rst`. Module projects need CMake 4.2 or newer,
/// the first with `CMAKE_CXX_STDLIB_MODULES_JSON`.
const IMPORT_STD_GATES: [(&str, &str); 3] = [
    ("4.2", "d0edc3af-4c50-42ea-a356-e2862fe7a444"),
    ("4.3", "451f2fe2-a8a2-47c3-bc32-94786d8fc91b"),
    ("4.4", "f35a9ac6-8463-4d38-8eec-5d6008153e7d"),
];

/// The oldest CMake that can build the modules style (see [`IMPORT_STD_GATES`]).
const MIN_MODULES_CMAKE: (u32, u32) = (4, 2);

/// The first CMake whose `import std` support needs no experimental gate. It ignores
/// `CMAKE_EXPERIMENTAL_CXX_IMPORT_STD`, warning that the variable is unused.
const IMPORT_STD_STABLE_CMAKE: (u32, u32) = (4, 5);

/// Configure `dir/build-cmake` with ninja.
///
/// # Errors
///
/// Fails if the project, toolchain or CMake can't be found, the CMake version needs
/// an `import std` gate that isn't known (for module projects, unless `gate` is
/// given), or configuring fails.
pub fn configure(dir: &Path, release: bool, gate: Option<&str>) -> Result<PathBuf> {
    let meta = project::load(dir)?;
    let toolchain = Toolchain::discover(None)?;
    let build = dir.join(BUILD_DIR);

    let mut command = Command::new("cmake");
    command
        .arg("-S")
        .arg(dir)
        .arg("-B")
        .arg(&build)
        .args(["-G", "Ninja", "-Wno-dev"])
        .arg(format!(
            "-DCMAKE_BUILD_TYPE={}",
            if release { "Release" } else { "Debug" }
        ))
        .arg(format!(
            "-DCMAKE_CXX_COMPILER={}",
            toolchain.cxx.path.display()
        ))
        .arg(format!(
            "-DCMAKE_CXX_FLAGS={}",
            joined(&toolchain.compile_flags)
        ))
        // After the objects, as `yam build` passes them: static libraries only satisfy
        // what comes before them.
        .arg(format!(
            "-DCMAKE_CXX_STANDARD_LIBRARIES={}",
            joined(&toolchain.link_flags)
        ));

    if meta.style == Style::Modules {
        let version = cmake_version()?;
        if !supports_modules(&version) {
            bail!(
                "the modules style needs CMake {}.{} or newer (for \
                 CMAKE_CXX_STDLIB_MODULES_JSON), but found {version}",
                MIN_MODULES_CMAKE.0,
                MIN_MODULES_CMAKE.1
            );
        }
        let gate = match gate {
            Some(gate) => Some(gate),
            None => import_std_gate(&version)?,
        };
        // CMake resolves the manifest's relative paths against the file it's given,
        // which breaks on Debian's layout, so hand it one with absolute paths.
        let json = dir.join(".bench").join("libc++.modules.json");
        fs::create_dir_all(json.parent().unwrap_or(dir))?;
        fs::write(&json, modules_json(&toolchain))
            .with_context(|| format!("failed to write `{}`", json.display()))?;
        if let Some(gate) = gate {
            command.arg(format!("-DCMAKE_EXPERIMENTAL_CXX_IMPORT_STD={gate}"));
        }
        command.arg(format!(
            "-DCMAKE_CXX_STDLIB_MODULES_JSON={}",
            json.display()
        ));
    }

    let status = command
        .status()
        .context("failed to run `cmake`; is it installed?")?;
    if !status.success() {
        bail!("cmake configure failed for `{}`", dir.display());
    }
    Ok(build)
}

/// Flags as one space-separated string, the way CMake variables hold them.
fn joined(flags: &[OsString]) -> String {
    let flags: Vec<_> = flags.iter().map(|flag| flag.to_string_lossy()).collect();
    flags.join(" ")
}

/// `major.minor` from `cmake --version`.
fn cmake_version() -> Result<String> {
    let output = Command::new("cmake")
        .arg("--version")
        .output()
        .context("failed to run `cmake --version`; is CMake installed?")?;
    let text = String::from_utf8_lossy(&output.stdout);
    parse_cmake_version(&text)
        .with_context(|| format!("unrecognized `cmake --version` output: {text}"))
}

fn parse_cmake_version(text: &str) -> Option<String> {
    let version = text.lines().next()?.strip_prefix("cmake version ")?;
    let mut parts = version.split('.');
    Some(format!("{}.{}", parts.next()?, parts.next()?))
}

/// Whether CMake `version` (`major.minor`) can build the modules style.
fn supports_modules(version: &str) -> bool {
    major_minor(version).is_some_and(|version| version >= MIN_MODULES_CMAKE)
}

/// `(major, minor)` from `major.minor`.
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let (major, minor) = version.split_once('.')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

/// The `CMAKE_EXPERIMENTAL_CXX_IMPORT_STD` value CMake `version` needs, or `None`
/// from the version where `import std` is no longer experimental.
fn import_std_gate(version: &str) -> Result<Option<&'static str>> {
    if major_minor(version).is_some_and(|version| version >= IMPORT_STD_STABLE_CMAKE) {
        return Ok(None);
    }
    IMPORT_STD_GATES
        .iter()
        .find(|(v, _)| *v == version)
        .map(|(_, gate)| Some(*gate))
        .with_context(|| {
            format!(
                "no known `import std` gate for CMake {version}\n\nhelp: find \
                 CMAKE_EXPERIMENTAL_CXX_IMPORT_STD in that version's \
                 Help/dev/experimental.rst and pass it with --import-std-gate"
            )
        })
}

/// A `libc++.modules.json` with absolute paths.
fn modules_json(toolchain: &Toolchain) -> String {
    let entry = |name: &str, module: &ModuleSource| {
        serde_json::json!({
            "logical-name": name,
            "source-path": module.source,
            "is-std-library": true,
            "local-arguments": { "system-include-directories": module.system_include_dirs },
        })
    };
    let modules = &toolchain.std_modules;
    let mut list = vec![entry("std", &modules.std)];
    if let Some(compat) = &modules.std_compat {
        list.push(entry("std.compat", compat));
    }
    serde_json::to_string_pretty(&serde_json::json!({
        "version": 1,
        "revision": 1,
        "modules": list,
    }))
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::Meta;

    #[test]
    fn parses_cmake_versions() {
        assert_eq!(
            parse_cmake_version("cmake version 4.4.3\n\nCMake suite maintained…"),
            Some("4.4".into())
        );
        assert_eq!(
            parse_cmake_version("cmake version 3.31.6-msvc6"),
            Some("3.31".into())
        );
        assert_eq!(parse_cmake_version("ninja 1.13"), None);
    }

    #[test]
    fn knows_the_gate_per_version() {
        assert_eq!(
            import_std_gate("4.4").unwrap(),
            Some("f35a9ac6-8463-4d38-8eec-5d6008153e7d")
        );
        assert_eq!(import_std_gate("4.5").unwrap(), None);
        assert_eq!(import_std_gate("5.0").unwrap(), None);
        let err = import_std_gate("4.1").unwrap_err().to_string();
        assert!(err.contains("--import-std-gate"), "{err}");
        assert!(supports_modules("4.2") && supports_modules("5.0"));
        assert!(!supports_modules("3.31") && !supports_modules("4.1"));
    }

    /// Generates a small project in each style and builds it with CMake + ninja. CI
    /// installs both on Linux and macOS, so there a failure fails the test; elsewhere
    /// missing tools skip it.
    #[test]
    fn generated_projects_build_with_cmake() {
        let have = |tool: &str| Command::new(tool).arg("--version").output().is_ok();
        let required = std::env::var_os("CI").is_some() && !cfg!(windows);
        if !(have("cmake") && have("ninja") && Toolchain::discover(None).is_ok()) {
            assert!(!required, "CI needs cmake, ninja and the toolchain");
            eprintln!("skipping: cmake, ninja or the toolchain is missing");
            return;
        }
        // Ubuntu's runner ships CMake 3.31, too old for the modules style.
        let modules =
            cmake_version().is_ok_and(|v| supports_modules(&v) && import_std_gate(&v).is_ok());
        if !modules {
            eprintln!("skipping the modules style: needs CMake 4.2 or newer");
        }
        let styles = if modules {
            vec![Style::Modules, Style::Legacy]
        } else {
            vec![Style::Legacy]
        };
        for style in styles {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            project::generate(dir, &Meta::new(style, 10, 3, 2, 1)).unwrap();
            let build_dir = configure(dir, false, None).unwrap();
            let built = Command::new("cmake")
                .arg("--build")
                .arg(&build_dir)
                .status()
                .unwrap();
            assert!(built.success(), "{style:?} build failed");
            let exe = build_dir.join(format!("bench{}", std::env::consts::EXE_SUFFIX));
            let output = Command::new(exe).output().unwrap();
            assert!(output.status.success(), "{style:?} binary failed");
        }
    }

    /// Generates a small project in each style and builds it with `yam build`. Both
    /// styles print the same total, since they share one dependency graph.
    #[test]
    fn generated_projects_build_with_yam() {
        if Toolchain::discover(None).is_err() {
            let required = std::env::var_os("CI").is_some() && !cfg!(windows);
            assert!(!required, "CI needs the toolchain");
            eprintln!("skipping: the toolchain is missing");
            return;
        }
        let mut outputs = Vec::new();
        for style in [Style::Modules, Style::Legacy] {
            let temp = tempfile::tempdir().unwrap();
            let dir = temp.path();
            project::generate(dir, &Meta::new(style, 10, 3, 2, 1)).unwrap();
            yet_another_make::commands::build::run(&yet_another_make::cli::BuildArgs {
                path: dir.to_path_buf(),
                release: false,
                verbose: false,
                lib: false,
                bins: Vec::new(),
                jobs: None,
                keep_going: false,
            })
            .unwrap();
            let exe = dir.join(format!(
                "target/Debug/bench{}",
                std::env::consts::EXE_SUFFIX
            ));
            let output = Command::new(exe).output().unwrap();
            assert!(output.status.success(), "{style:?} binary failed");
            outputs.push(String::from_utf8(output.stdout).unwrap());
        }
        assert_eq!(outputs[0], outputs[1]);
    }
}
