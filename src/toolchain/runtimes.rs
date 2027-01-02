//! Building a target triplet's runtimes (compiler-rt, libc++, libc++abi and libunwind)
//! from the recipe and sources a toolchain ships. The recipe format is documented in
//! the `toolchains` repo's `docs/targets.md`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::Deserialize;

use super::installed::{OUT, TargetInfo};
use super::{ToolchainName, exe};

/// The recipe format this yam reads.
const FORMAT: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum RuntimesError {
    #[error("toolchain `{toolchain}` can't build target `{triplet}`")]
    NoRecipe {
        toolchain: ToolchainName,
        triplet: String,
    },
    #[error("can't use the recipe `{}`: {reason}", path.display())]
    Recipe { path: PathBuf, reason: String },
    #[error("failed to write `{}`: {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to run `{}`: {source}", tool.display())]
    Run {
        tool: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("`{what}` failed\n\n{output}")]
    Failed { what: String, output: String },
    #[error(
        "glibc's headers aren't installed\n\n\
         help: install them (`libc6-dev` on Debian and Ubuntu, `glibc-devel` on Fedora \
         and RHEL), then run `yam toolchain install` again"
    )]
    NoLibcHeaders,
}

#[derive(Deserialize)]
struct Recipe {
    triplet: String,
    libc: Libc,
    #[serde(rename = "use")]
    usage: Usage,
    stages: Vec<Stage>,
}

#[derive(Deserialize)]
struct Libc {
    /// `host` when the runtimes compile against this machine's C library headers.
    headers: String,
}

#[derive(Deserialize)]
struct Usage {
    compile: Vec<String>,
    link: Vec<String>,
    modules: String,
}

#[derive(Deserialize)]
struct Stage {
    trees: Vec<Copy>,
    files: Vec<Copy>,
    flag_sets: Vec<Vec<String>>,
    compiles: Vec<Compile>,
    archives: Vec<Archive>,
    objects: Vec<Copy>,
}

#[derive(Deserialize)]
struct Copy {
    from: String,
    to: String,
}

#[derive(Deserialize)]
struct Compile {
    driver: String,
    flags: usize,
    source: String,
    object: String,
}

#[derive(Deserialize)]
struct Archive {
    output: String,
    members: Vec<String>,
}

/// The values of a recipe's path variables.
struct Variables([(&'static str, String); 5]);

impl Variables {
    fn expand(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (variable, value) in &self.0 {
            if out.contains(variable) {
                out = out.replace(variable, value);
            }
        }
        out
    }

    fn path(&self, text: &str) -> PathBuf {
        PathBuf::from(self.expand(text))
    }
}

/// Build `triplet`'s runtimes with the toolchain in `toolchain` and install them in
/// `out`, replacing what's there. `obj` is a scratch directory. `progress` is called
/// with the number of files compiled and how many there are.
///
/// It's built in place because its debug info names the headers it was built with. The
/// file that marks it as installed is written last.
pub fn build(
    toolchain: &Path,
    name: ToolchainName,
    triplet: &str,
    out: &Path,
    obj: &Path,
    jobs: usize,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(), RuntimesError> {
    let recipes = toolchain.join("src").join("recipes");
    let recipe = read_recipe(&recipes.join(format!("{triplet}.json")), name, triplet)?;
    if recipe.libc.headers == "host" {
        check_libc_headers(toolchain)?;
    }
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let variables = Variables([
        ("${toolchain}", text(toolchain)),
        ("${src}", text(&toolchain.join("src").join("runtimes"))),
        ("${recipe}", text(&recipes.join(triplet))),
        (OUT, text(out)),
        ("${obj}", text(obj)),
    ]);
    for dir in [out, obj] {
        remove_dir(dir)?;
        create_dir(dir)?;
    }

    let total = recipe.stages.iter().map(|s| s.compiles.len()).sum();
    let mut done = 0;
    for stage in &recipe.stages {
        for tree in &stage.trees {
            copy_tree(&variables.path(&tree.from), &variables.path(&tree.to))?;
        }
        copy_files(&stage.files, &variables)?;
        compile_all(stage, toolchain, &variables, obj, jobs, &|compiled| {
            progress(done + compiled, total);
        })?;
        done += stage.compiles.len();
        for archive in &stage.archives {
            let output = variables.path(&archive.output);
            create_parent(&output)?;
            let mut ar = Command::new(toolchain.join("bin").join(exe("llvm-ar")));
            ar.current_dir(obj).arg("rcs").arg(&output);
            ar.args(archive.members.iter().map(|m| variables.expand(m)));
            run(&mut ar, &output)?;
        }
        copy_files(&stage.objects, &variables)?;
    }

    TargetInfo {
        format: TargetInfo::FORMAT,
        triplet: recipe.triplet,
        toolchain: name.to_string(),
        compile: recipe.usage.compile,
        link: recipe.usage.link,
        modules: recipe.usage.modules,
    }
    .write(out)
    .map_err(|source| io_error(out, source))?;
    // Only scratch files, so failing to remove them isn't a failed install.
    let _ = fs::remove_dir_all(obj);
    Ok(())
}

fn read_recipe(path: &Path, name: ToolchainName, triplet: &str) -> Result<Recipe, RuntimesError> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let error = |reason: String| RuntimesError::Recipe {
        path: path.to_path_buf(),
        reason,
    };
    let text = match fs::read_to_string(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(RuntimesError::NoRecipe {
                toolchain: name,
                triplet: triplet.to_string(),
            });
        }
        text => text.map_err(|err| error(err.to_string()))?,
    };
    let Format { format } = serde_json::from_str(&text).map_err(|err| error(err.to_string()))?;
    if format != FORMAT {
        return Err(error(format!(
            "it has format {format}, but this version of yam reads format {FORMAT}"
        )));
    }
    let recipe: Recipe = serde_json::from_str(&text).map_err(|err| error(err.to_string()))?;
    let bad = recipe
        .stages
        .iter()
        .any(|s| s.compiles.iter().any(|c| c.flags >= s.flag_sets.len()));
    if bad {
        return Err(error("a compile names flags that aren't there".into()));
    }
    Ok(recipe)
}

/// Whether this machine has the glibc and kernel headers the runtimes need, which is
/// worth finding out before hundreds of compiles fail. Another C library's headers,
/// such as musl's, won't do.
fn check_libc_headers(toolchain: &Path) -> Result<(), RuntimesError> {
    let clang = toolchain.join("bin").join(exe("clang"));
    let found = Command::new(&clang)
        .args(["-dM", "-E", "-include", "stdio.h"])
        .args(["-include", "linux/futex.h", "-x", "c", "/dev/null"])
        .output()
        .map_err(|source| RuntimesError::Run {
            tool: clang.clone(),
            source,
        })?;
    let macros = String::from_utf8_lossy(&found.stdout);
    if found.status.success() && macros.contains("#define __GLIBC__ ") {
        Ok(())
    } else {
        Err(RuntimesError::NoLibcHeaders)
    }
}

/// Run a stage's compiles, `jobs` at a time, stopping at the first failure.
fn compile_all(
    stage: &Stage,
    toolchain: &Path,
    variables: &Variables,
    obj: &Path,
    jobs: usize,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<(), RuntimesError> {
    let flag_sets: Vec<Vec<String>> = stage
        .flag_sets
        .iter()
        .map(|flags| flags.iter().map(|flag| variables.expand(flag)).collect())
        .collect();
    let objects: Vec<PathBuf> = stage
        .compiles
        .iter()
        .map(|c| variables.path(&c.object))
        .collect();
    let dirs: HashSet<&Path> = objects.iter().filter_map(|o| o.parent()).collect();
    for dir in dirs {
        create_dir(dir)?;
    }

    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let failure: Mutex<Option<RuntimesError>> = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, stage.compiles.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(rule) = stage.compiles.get(index) else {
                        return;
                    };
                    let source = variables.path(&rule.source);
                    let mut compile = Command::new(toolchain.join("bin").join(exe(&rule.driver)));
                    compile
                        .current_dir(obj)
                        .args(&flag_sets[rule.flags])
                        .arg("-c")
                        .arg(&source)
                        .arg("-o")
                        .arg(&objects[index]);
                    match run(&mut compile, &source) {
                        Ok(()) => progress(done.fetch_add(1, Ordering::Relaxed) + 1),
                        Err(err) => {
                            // Leaves the other threads nothing more to start.
                            next.store(stage.compiles.len(), Ordering::Relaxed);
                            if let Ok(mut failure) = failure.lock() {
                                failure.get_or_insert(err);
                            }
                            return;
                        }
                    }
                }
            });
        }
    });
    match failure.into_inner() {
        Ok(Some(err)) => Err(err),
        _ => Ok(()),
    }
}

/// Run `command`, which makes or compiles `what`.
fn run(command: &mut Command, what: &Path) -> Result<(), RuntimesError> {
    let output = command.output().map_err(|source| RuntimesError::Run {
        tool: PathBuf::from(command.get_program()),
        source,
    })?;
    if output.status.success() {
        return Ok(());
    }
    let tool = Path::new(command.get_program())
        .file_name()
        .unwrap_or_default();
    Err(RuntimesError::Failed {
        what: format!("{} {}", tool.display(), what.display()),
        output: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

fn copy_files(files: &[Copy], variables: &Variables) -> Result<(), RuntimesError> {
    for file in files {
        copy(&variables.path(&file.from), &variables.path(&file.to))?;
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<(), RuntimesError> {
    create_parent(to)?;
    fs::copy(from, to)
        .map(|_| ())
        .map_err(|source| io_error(to, source))
}

fn copy_tree(from: &Path, to: &Path) -> Result<(), RuntimesError> {
    for entry in walkdir::WalkDir::new(from) {
        let entry = entry.map_err(|err| io_error(from, err.into()))?;
        let Ok(relative) = entry.path().strip_prefix(from) else {
            continue;
        };
        if entry.file_type().is_dir() {
            create_dir(&to.join(relative))?;
        } else {
            copy(entry.path(), &to.join(relative))?;
        }
    }
    Ok(())
}

fn create_parent(path: &Path) -> Result<(), RuntimesError> {
    path.parent().map_or(Ok(()), create_dir)
}

fn create_dir(dir: &Path) -> Result<(), RuntimesError> {
    fs::create_dir_all(dir).map_err(|source| io_error(dir, source))
}

fn remove_dir(dir: &Path) -> Result<(), RuntimesError> {
    match fs::remove_dir_all(dir) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(io_error(dir, err)),
        _ => Ok(()),
    }
}

fn io_error(path: &Path, source: io::Error) -> RuntimesError {
    RuntimesError::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn name() -> ToolchainName {
        "llvm-23.1.6-1".parse().unwrap()
    }

    #[test]
    fn expands_every_variable() {
        let variables = Variables([
            ("${toolchain}", "/tc".into()),
            ("${src}", "/tc/src".into()),
            ("${recipe}", "/tc/r".into()),
            (OUT, "/out".into()),
            ("${obj}", "/obj".into()),
        ]);
        assert_eq!(
            variables.expand("-I${src}/a:${out}/b:${src}"),
            "-I/tc/src/a:/out/b:/tc/src"
        );
        assert_eq!(variables.expand("-O2"), "-O2");
    }

    #[test]
    fn a_missing_or_newer_recipe_says_so() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("t.json");
        let error = |path: &Path| match read_recipe(path, name(), "t") {
            Ok(_) => panic!("the recipe was read"),
            Err(err) => err.to_string(),
        };
        assert_eq!(
            error(&path),
            "toolchain `llvm-23.1.6-1` can't build target `t`"
        );
        fs::write(&path, r#"{"format": 2, "something": "new"}"#).unwrap();
        assert!(error(&path).contains("it has format 2, but this version of yam reads format 1"));
    }

    #[test]
    fn copies_a_tree() {
        let dir = tempdir().unwrap();
        let (from, to) = (dir.path().join("a"), dir.path().join("b/c"));
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::write(from.join("sub/x.h"), "x").unwrap();
        copy_tree(&from, &to).unwrap();
        assert_eq!(fs::read_to_string(to.join("sub/x.h")).unwrap(), "x");
    }
}
