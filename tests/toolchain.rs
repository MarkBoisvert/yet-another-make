//! `yam toolchain` and the builds that need one, as a user sees them. Nothing here uses
//! the network or a real toolchain: each test has its own empty home directory.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const NAME: &str = "llvm-23.1.6-1";

/// Whether this host has a published toolchain, and so uses only installed ones.
const PUBLISHED: bool = cfg!(target_os = "linux") && cfg!(target_arch = "x86_64");

fn yam(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_yam"))
        .args(args)
        .env("HOME", home)
        .env("LOCALAPPDATA", home)
        .output()
        .unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A project in `home/app`, pinned to `pin`.
fn project(home: &Path, pin: Option<&str>) -> String {
    let dir = home.join("app");
    fs::create_dir_all(dir.join("src")).unwrap();
    let pin = pin.map_or(String::new(), |pin| format!("toolchain = \"{pin}\"\n"));
    fs::write(
        dir.join("Yam.toml"),
        format!("[project]\nname = \"app\"\n{pin}"),
    )
    .unwrap();
    fs::write(dir.join("src/main.cpp"), "int main() {}\n").unwrap();
    dir.to_str().unwrap().to_string()
}

#[test]
fn a_build_without_a_toolchain_says_what_to_run() {
    if !PUBLISHED {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let output = yam(home.path(), &["build", &project(home.path(), None)]);
    assert!(!output.status.success());
    assert_eq!(
        stderr(&output),
        format!(
            "error: no toolchain is installed\n\nhelp: run `yam toolchain install` to \
             install the default toolchain ({NAME})\n"
        )
    );
}

#[test]
fn a_pinned_toolchain_must_be_installed_on_every_host() {
    let home = tempfile::tempdir().unwrap();
    let app = project(home.path(), Some("llvm-24.1.0-3"));
    let output = yam(home.path(), &["build", &app]);
    assert!(!output.status.success());
    assert_eq!(
        stderr(&output),
        "error: toolchain `llvm-24.1.0-3`, which this project pins, isn't installed\n\n\
         help: run `yam toolchain install llvm-24.1.0-3`\n"
    );
}

#[test]
fn removing_what_is_not_installed_is_an_error() {
    let home = tempfile::tempdir().unwrap();
    let output = yam(home.path(), &["toolchain", "remove", NAME]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("isn't installed"));
}

#[test]
fn a_name_that_could_be_a_path_is_refused() {
    let home = tempfile::tempdir().unwrap();
    for command in ["install", "remove"] {
        let output = yam(home.path(), &["toolchain", command, "../../x"]);
        assert!(!output.status.success());
        assert!(stderr(&output).contains("isn't a toolchain name"));
    }
}

#[test]
fn an_empty_list_says_so() {
    let home = tempfile::tempdir().unwrap();
    let output = yam(home.path(), &["toolchain", "list"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert!(stderr(&output).starts_with("note: no toolchain is installed\n"));
}
