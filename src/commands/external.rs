//! `yam <verb>` for a verb that isn't built in: run `yam-<verb>` from `PATH` with the
//! remaining arguments, the way Cargo runs `cargo-<verb>` and Git runs `git-<verb>`.
//!
//! The command gets `yam`'s own path in the `YAM` environment variable, so it can
//! call back into the same `yam`. Built-in commands always win: a `yam-build` on
//! `PATH` is never run for `yam build`.

use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus};

use clap::CommandFactory;

use crate::cli::Cli;
use crate::style;

/// The environment variable that tells an external command which `yam` ran it.
pub const YAM_ENV: &str = "YAM";

/// Run the external command for `args`: the verb, then its arguments. Returns the
/// command's exit code, or failure when there's no such command or it can't start.
pub fn run(args: &[OsString]) -> ExitCode {
    let Some((verb, rest)) = args.split_first() else {
        return ExitCode::FAILURE;
    };
    let path: Vec<PathBuf> =
        env::var_os("PATH").map_or_default(|path| env::split_paths(&path).collect());
    let Some(program) = find(verb, &path) else {
        style::error(format_args!("no such command: `{}`", verb.display()));
        anstream::eprintln!();
        match verb.to_str().and_then(similar_builtin) {
            Some(similar) => style::help(format_args!(
                "a command with a similar name exists: `{similar}`"
            )),
            None => style::help(format_args!(
                "`yam {verb}` runs `yam-{verb}` from PATH, and none was found",
                verb = verb.display()
            )),
        }
        return ExitCode::FAILURE;
    };

    let mut command = Command::new(&program);
    command.args(rest);
    if let Ok(yam) = env::current_exe() {
        command.env(YAM_ENV, yam);
    }
    match command.status() {
        Ok(status) => exit_code(status),
        Err(err) => {
            style::error(format_args!("failed to run `{}`: {err}", program.display()));
            ExitCode::FAILURE
        }
    }
}

/// The first `yam-<verb>` executable in the `path` directories, in order.
///
/// A verb containing a path separator never matches, so `yam ../x` can't reach
/// outside the `PATH` directories.
#[must_use]
pub fn find(verb: &OsStr, path: &[PathBuf]) -> Option<PathBuf> {
    let bytes = verb.as_encoded_bytes();
    if bytes.is_empty() || bytes.iter().any(|&b| b == b'/' || b == b'\\') {
        return None;
    }
    let mut name = OsString::from("yam-");
    name.push(verb);
    name.push(env::consts::EXE_SUFFIX);
    path.iter()
        .map(|dir| dir.join(&name))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

/// The built-in command closest to `verb`, when it's close enough to be a typo.
#[must_use]
pub fn similar_builtin(verb: &str) -> Option<String> {
    Cli::command()
        .get_subcommands()
        .map(|command| command.get_name().to_string())
        .chain(std::iter::once("help".to_string()))
        .map(|name| (strsim::levenshtein(verb, &name), name))
        .filter(|&(distance, _)| distance <= 2)
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, name)| name)
}

/// `yam`'s exit code for an external command that exited with `status`: the same
/// code, or 128 plus the signal number when a signal ended it, as shells report it.
fn exit_code(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        return u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return u8::try_from(128 + signal).map_or(ExitCode::FAILURE, ExitCode::from);
        }
    }
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn executable(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        fs::write(&path, "").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn finds_the_first_match_on_path() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        executable(second.path(), "yam-hello");
        let expected = executable(first.path(), "yam-hello");
        let path = [first.path().to_path_buf(), second.path().to_path_buf()];
        assert_eq!(find(OsStr::new("hello"), &path), Some(expected));
    }

    #[test]
    fn a_missing_command_is_none() {
        let dir = tempfile::tempdir().unwrap();
        executable(dir.path(), "yam-other");
        assert_eq!(find(OsStr::new("hello"), &[dir.path().to_path_buf()]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_isnt_executable_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = executable(dir.path(), "yam-hello");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(find(OsStr::new("hello"), &[dir.path().to_path_buf()]), None);
    }

    #[test]
    fn a_verb_with_a_path_separator_never_matches() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("yam-x")).unwrap();
        executable(&dir.path().join("yam-x"), "y");
        let path = [dir.path().to_path_buf()];
        assert_eq!(find(OsStr::new("x/y"), &path), None);
        assert_eq!(find(OsStr::new("x\\y"), &path), None);
        assert_eq!(find(OsStr::new(""), &path), None);
    }

    #[test]
    fn suggests_a_built_in_command_for_a_typo() {
        assert_eq!(similar_builtin("biuld").as_deref(), Some("build"));
        assert_eq!(similar_builtin("clen").as_deref(), Some("clean"));
        assert_eq!(similar_builtin("publish"), None);
    }
}
