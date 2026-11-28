//! `yam <verb>` runs `yam-<verb>` from `PATH` when `<verb>` isn't built in (#34).

use std::env;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const YAM: &str = env!("CARGO_BIN_EXE_yam");

/// Run `yam` with `args` and only `path` on `PATH`.
fn yam(path: &Path, args: &[&str]) -> Output {
    Command::new(YAM)
        .args(args)
        .env("PATH", path)
        .output()
        .unwrap()
}

/// A copy of `yam` itself installed as `yam-<verb>`: a real executable on every
/// platform, with no script interpreter needed.
fn install_copy(dir: &Path, verb: &str) {
    let name = format!("yam-{verb}{}", env::consts::EXE_SUFFIX);
    fs::copy(YAM, dir.join(name)).unwrap();
}

#[test]
fn runs_yam_verb_with_the_remaining_arguments() {
    let dir = tempfile::tempdir().unwrap();
    install_copy(dir.path(), "hello");
    let output = yam(dir.path(), &["hello", "--version"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("yam {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn passes_on_the_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    install_copy(dir.path(), "hello");
    // The copy rejects an unknown flag the way clap does, with exit code 2.
    let output = yam(dir.path(), &["hello", "--no-such-flag"]);
    assert_eq!(output.status.code(), Some(2), "{output:?}");
}

#[test]
fn a_built_in_command_wins_over_one_on_path() {
    let dir = tempfile::tempdir().unwrap();
    install_copy(dir.path(), "clean");
    let empty = tempfile::tempdir().unwrap();
    // The built-in `yam clean --dry-run` looks for a project and reports that there
    // isn't one. `yam-clean`, a copy of `yam`, would instead reject `--dry-run` as an
    // unknown top-level flag, with clap's exit code 2.
    let output = yam(
        dir.path(),
        &[
            "--color",
            "never",
            "clean",
            "--dry-run",
            empty.path().to_str().unwrap(),
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("could not find `Yam.toml`"), "{stderr}");
}

#[test]
fn a_missing_command_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let output = yam(dir.path(), &["--color", "never", "nope", "a"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error: no such command: `nope`"),
        "{stderr}"
    );
    assert!(
        stderr.contains("help: `yam nope` runs `yam-nope` from PATH"),
        "{stderr}"
    );
}

#[test]
fn a_typo_suggests_the_built_in_command() {
    let dir = tempfile::tempdir().unwrap();
    let output = yam(dir.path(), &["--color", "never", "biuld"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("help: a command with a similar name exists: `build`"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn the_command_gets_yams_path_and_raw_arguments() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("yam-show");
    fs::write(
        &script,
        "#!/bin/sh\nprintf '%s\\n' \"$YAM\" \"$@\"\nexit 7\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let output = yam(dir.path(), &["show", "a b", "--help", "-j"]);
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    let yam_path = fs::canonicalize(YAM).unwrap();
    assert_eq!(fs::canonicalize(lines[0]).unwrap(), yam_path);
    assert_eq!(&lines[1..], ["a b", "--help", "-j"]);
}
