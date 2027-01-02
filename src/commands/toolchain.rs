//! `yam toolchain install`, `list` and `remove`.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, BufReader, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;

use crate::cli::{ToolchainCommand, ToolchainInstallArgs, ToolchainRemoveArgs};
use crate::style;
use crate::toolchain::registry::Registry;
use crate::toolchain::{Roots, ToolchainName, installed, runtimes};

/// Written into an installed toolchain: what was downloaded.
const INSTALL_FILE: &str = "yam-install.json";

/// Run a `yam toolchain` command.
///
/// # Errors
///
/// Fails if the download, unpacking or building the target triplet does, or if the
/// toolchain to remove isn't installed.
pub fn run(command: &ToolchainCommand) -> Result<()> {
    let roots = Roots::from_env();
    match command {
        ToolchainCommand::Install(args) => install(&roots, args),
        ToolchainCommand::List => {
            list(&roots);
            Ok(())
        }
        ToolchainCommand::Remove(args) => remove(&roots, args),
    }
}

fn install(roots: &Roots, args: &ToolchainInstallArgs) -> Result<()> {
    let start = Instant::now();
    let default = installed::default_name();
    let Some(name) = args.toolchain.or(default) else {
        bail!(
            "no toolchain is published for this platform yet\n\n\
             help: yam uses Clang from PATH here for now; install Clang 22 or newer"
        );
    };
    let triplet = installed::host_triplet();
    let _lock = lock(roots)?;

    let installed = roots.find_toolchain(name);
    if installed.is_some() && roots.find_target(name, &triplet).is_some() {
        style::status("Finished", format!("`{name}` is already installed"));
        return Ok(());
    }
    let dir = if let Some(dir) = installed {
        dir
    } else {
        let digest = (Some(name) == default).then_some(installed::DEFAULT_DIGEST);
        download(roots, name, digest)?
    };
    let targets = user_dir(roots.user_targets(name))?;
    style::status(
        "Building",
        format!("the C++ standard library for {triplet}"),
    );
    let progress = Progress::new("Compiled");
    let jobs = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let built = runtimes::build(
        &dir,
        name,
        &triplet,
        &targets.join(&triplet),
        &targets.join(format!(".{triplet}.obj")),
        jobs,
        &|done, total| progress.show(done as u64, total as u64),
    );
    progress.clear();
    built.map_err(|err| anyhow!("couldn't build the C++ standard library for {triplet}: {err}"))?;
    style::status(
        "Installed",
        format!("`{name}` in {:.1}s", start.elapsed().as_secs_f64()),
    );
    Ok(())
}

/// Download toolchain `name` and unpack it into user space. It appears there complete
/// or not at all.
fn download(roots: &Roots, name: ToolchainName, digest: Option<&str>) -> Result<PathBuf> {
    #[derive(Serialize)]
    struct Install<'a> {
        index: &'a str,
        tarball: &'a str,
    }

    let to = user_dir(roots.user_toolchain(name))?;
    let parent = to
        .parent()
        .context("the toolchain directory has no parent")?;
    // On the same file system as `to`, so the finished toolchain can be renamed into
    // place. Whatever an interrupted install left here goes first.
    let work = parent.join(".download");
    remove_dir(&work)?;
    remove_dir(&to)?;
    fs::create_dir_all(&work).with_context(|| format!("failed to create `{}`", work.display()))?;

    let failed = |err| anyhow!("couldn't download toolchain `{name}`: {err}");
    let registry = Registry::connect().map_err(failed)?;
    let tarball = registry.find(&name.to_string(), digest).map_err(failed)?;
    style::status(
        "Downloading",
        format!("`{name}` ({} MB)", tarball.size.div_ceil(1_000_000)),
    );
    let archive = work.join("toolchain.tar.zst");
    let mut file = File::create(&archive)
        .with_context(|| format!("failed to create `{}`", archive.display()))?;
    let progress = Progress::new("Downloaded");
    let result = registry.download(&tarball, &mut file, |done| {
        progress.show(done / 1_000_000, tarball.size / 1_000_000);
    });
    progress.clear();
    result.map_err(failed)?;
    drop(file);

    style::status("Unpacking", format!("`{name}` to {}", to.display()));
    let unpacked = unpack(&archive, &work, name)
        .map_err(|err| anyhow!("couldn't unpack toolchain `{name}`: {err:#}"))?;
    let record = serde_json::to_string_pretty(&Install {
        index: &tarball.index,
        tarball: &tarball.digest,
    })?;
    fs::write(unpacked.join(INSTALL_FILE), record + "\n")
        .with_context(|| format!("failed to write `{INSTALL_FILE}`"))?;
    fs::rename(&unpacked, &to)
        .with_context(|| format!("failed to move the toolchain to `{}`", to.display()))?;
    remove_dir(&work)?;
    Ok(to)
}

/// Unpack `archive` in `work` and return the toolchain's directory, `work/<name>`.
fn unpack(archive: &Path, work: &Path, name: ToolchainName) -> Result<PathBuf> {
    let decoder = zstd::Decoder::with_buffer(BufReader::new(File::open(archive)?))?;
    tar::Archive::new(decoder).unpack(work)?;
    let dir = work.join(name.to_string());
    if installed::toolchain_name(&dir) != Some(name) {
        bail!("the download isn't toolchain `{name}`");
    }
    Ok(dir)
}

fn list(roots: &Roots) {
    let toolchains = roots.toolchains();
    let default = installed::default_name();
    if toolchains.is_empty() {
        style::note("no toolchain is installed");
        if let Some(name) = default {
            style::help(format!(
                "run `yam toolchain install` to install the default toolchain ({name})"
            ));
        }
        return;
    }
    let triplet = installed::host_triplet();
    for (name, in_user_space) in toolchains {
        let mut notes = Vec::new();
        if Some(name) == default {
            notes.push("default");
        }
        if !in_user_space {
            notes.push("bundled with yam");
        }
        if roots.find_target(name, &triplet).is_none() {
            notes.push("incomplete: install it again to finish");
        }
        if notes.is_empty() {
            anstream::println!("{name}");
        } else {
            anstream::println!("{name} ({})", notes.join(", "));
        }
    }
}

/// Remove a toolchain from user space, with the target triplets built for it.
fn remove(roots: &Roots, args: &ToolchainRemoveArgs) -> Result<()> {
    let name = args.toolchain;
    let _lock = lock(roots)?;
    let dirs = [
        user_dir(roots.user_toolchain(name))?,
        user_dir(roots.user_targets(name))?,
    ];
    if !dirs.iter().any(|dir| dir.exists()) {
        if roots.find_toolchain(name).is_some() {
            bail!("toolchain `{name}` came with yam, so it can't be removed on its own");
        }
        bail!(
            "toolchain `{name}` isn't installed\n\n\
             help: `yam toolchain list` shows the installed ones"
        );
    }
    for dir in &dirs {
        remove_dir(dir)?;
    }
    style::status("Removed", format!("`{name}`"));
    Ok(())
}

fn user_dir(dir: Option<PathBuf>) -> Result<PathBuf> {
    dir.with_context(|| {
        let variable = if cfg!(windows) {
            "LOCALAPPDATA"
        } else {
            "HOME"
        };
        format!("can't tell where to install toolchains: {variable} isn't set")
    })
}

/// Hold this until done changing user space, so two installs don't mix.
fn lock(roots: &Roots) -> Result<File> {
    let dir = user_dir(roots.user.clone())?;
    let path = dir.join(".lock");
    fs::create_dir_all(&dir)
        .and_then(|()| File::create(&path))
        .and_then(|file| {
            if file.try_lock().is_err() {
                style::note("waiting for another `yam toolchain` command to finish");
                file.lock()?;
            }
            Ok(file)
        })
        .map_err(|err| anyhow!("failed to lock `{}`: {err}", path.display()))
}

fn remove_dir(dir: &Path) -> Result<()> {
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            Err(err).with_context(|| format!("failed to remove `{}`", dir.display()))
        }
        _ => Ok(()),
    }
}

/// A line counting up on the terminal, rewritten in place. Shows nothing when stderr
/// isn't a terminal.
struct Progress {
    verb: &'static str,
    shown: Mutex<Cell<Option<u64>>>,
    terminal: bool,
}

impl Progress {
    fn new(verb: &'static str) -> Self {
        Self {
            verb,
            shown: Mutex::new(Cell::new(None)),
            terminal: io::stderr().is_terminal(),
        }
    }

    fn show(&self, done: u64, total: u64) {
        let Ok(shown) = self.shown.lock() else { return };
        if self.terminal && shown.get().is_none_or(|last| done > last) {
            shown.set(Some(done));
            let mut err = io::stderr().lock();
            let _ = write!(err, "\r{:>12} {done}/{total}", self.verb);
            let _ = err.flush();
        }
    }

    fn clear(&self) {
        if self.terminal {
            let _ = write!(io::stderr(), "\r\x1b[K");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn name(text: &str) -> ToolchainName {
        text.parse().unwrap()
    }

    fn tarball(dir: &Path, top: &str, json_name: &str) -> PathBuf {
        let path = dir.join("t.tar.zst");
        let encoder = zstd::Encoder::new(File::create(&path).unwrap(), 1).unwrap();
        let mut tar = tar::Builder::new(encoder);
        let json = format!("{{\"name\": \"{json_name}\"}}");
        let mut header = tar::Header::new_gnu();
        header.set_size(json.len() as u64);
        header.set_mode(0o644);
        tar.append_data(
            &mut header,
            format!("{top}/yam-toolchain.json"),
            json.as_bytes(),
        )
        .unwrap();
        tar.into_inner().unwrap().finish().unwrap();
        path
    }

    #[test]
    fn unpacks_only_the_toolchain_asked_for() {
        let dir = tempdir().unwrap();
        let n = name("llvm-23.1.6-1");
        let good = tarball(dir.path(), "llvm-23.1.6-1", "llvm-23.1.6-1");
        assert_eq!(
            unpack(&good, dir.path(), n).unwrap(),
            dir.path().join("llvm-23.1.6-1")
        );
        let other = tempdir().unwrap();
        let wrong = tarball(other.path(), "llvm-23.1.6-1", "llvm-23.1.6-2");
        assert!(unpack(&wrong, other.path(), n).is_err());
    }

    #[test]
    fn removes_the_toolchain_and_its_targets_only() {
        let dir = tempdir().unwrap();
        let roots = Roots {
            user: Some(dir.path().to_path_buf()),
            exe_dir: None,
        };
        let (a, b) = (name("llvm-23.1.6-1"), name("llvm-23.1.6-2"));
        for n in [a, b] {
            fs::create_dir_all(roots.user_toolchain(n).unwrap()).unwrap();
            fs::create_dir_all(roots.user_targets(n).unwrap()).unwrap();
        }
        let args = ToolchainRemoveArgs { toolchain: a };
        remove(&roots, &args).unwrap();
        assert!(!roots.user_toolchain(a).unwrap().exists());
        assert!(!roots.user_targets(a).unwrap().exists());
        assert!(roots.user_toolchain(b).unwrap().exists());
        assert!(roots.user_targets(b).unwrap().exists());
        let again = remove(&roots, &args).unwrap_err().to_string();
        assert!(again.contains("isn't installed"), "{again}");
    }
}
