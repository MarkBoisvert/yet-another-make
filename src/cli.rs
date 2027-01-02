use std::ffi::OsString;
use std::path::PathBuf;

use clap::builder::styling::{AnsiColor, Color, Style, Styles};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::toolchain::ToolchainName;

/// Mirrors the color palette cargo uses for its own `--help` output.
const STYLES: Styles = Styles::styled()
    .header(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Green))),
    )
    .usage(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Green))),
    )
    .literal(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Cyan))),
    )
    .placeholder(Style::new().fg_color(Some(Color::Ansi(AnsiColor::Cyan))))
    .error(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Red))),
    )
    .valid(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Cyan))),
    )
    .invalid(
        Style::new()
            .bold()
            .fg_color(Some(Color::Ansi(AnsiColor::Yellow))),
    );

#[derive(Parser)]
#[command(
    name = "yam",
    version,
    about = "Yet Another Make",
    styles = STYLES
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Coloring
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        hide_default_value = true,
        value_name = "WHEN"
    )]
    pub color: ColorWhen,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ColorWhen {
    Auto,
    Always,
    Never,
}

impl ColorWhen {
    #[must_use]
    pub fn to_clap(self) -> clap::ColorChoice {
        match self {
            Self::Auto => clap::ColorChoice::Auto,
            Self::Always => clap::ColorChoice::Always,
            Self::Never => clap::ColorChoice::Never,
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Initialize a new project
    Init(InitArgs),
    /// Compile the current project
    Build(BuildArgs),
    /// Remove the target directory
    Clean(CleanArgs),
    /// Install, list and remove Clang toolchains
    Toolchain(ToolchainArgs),
    /// Any other command runs `yam-<verb>` from `PATH` with the remaining arguments
    #[command(external_subcommand)]
    External(Vec<OsString>),
}

#[derive(Args)]
pub struct InitArgs {
    /// Path to initialize the project in
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Use a binary (application) template [default]
    #[arg(long, conflicts_with = "lib")]
    pub bin: bool,

    /// Use a library template
    #[arg(long)]
    pub lib: bool,

    /// Set the project name (defaults to the directory name)
    #[arg(long, value_name = "NAME")]
    pub name: Option<String>,

    /// Use traditional header includes instead of C++ modules
    #[arg(long)]
    pub legacy: bool,

    /// Initialize a version control repository for the given version control system, overriding auto-detection of an existing repository
    #[arg(long, value_enum, value_name = "VCS")]
    pub vcs: Option<Vcs>,
}

// Each bool is an independent command-line flag, as clap models them; an enum
// wouldn't fit flags that combine freely.
#[allow(clippy::struct_excessive_bools)]
#[derive(Args)]
pub struct BuildArgs {
    /// Path to the project to build
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Build with optimizations, into `target/Release`
    #[arg(long)]
    pub release: bool,

    /// Print each command as it runs
    #[arg(short, long)]
    pub verbose: bool,

    /// Build only the project's library
    #[arg(long)]
    pub lib: bool,

    /// Build only the named binary (repeatable)
    #[arg(long = "bin", value_name = "NAME")]
    pub bins: Vec<String>,

    /// Number of parallel jobs (default: the number of CPUs)
    #[arg(short, long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    pub jobs: Option<u32>,

    /// Keep building whatever doesn't depend on a failed step, instead of stopping
    /// after the first failure
    #[arg(long)]
    pub keep_going: bool,
}

#[derive(Args)]
pub struct CleanArgs {
    /// Path to the project to clean
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Only remove release artifacts (`target/Release`)
    #[arg(long)]
    pub release: bool,

    /// Show what would be removed without removing anything
    #[arg(long)]
    pub dry_run: bool,

    /// List every file being removed
    #[arg(short, long)]
    pub verbose: bool,
}

#[derive(Args)]
pub struct ToolchainArgs {
    #[command(subcommand)]
    pub command: ToolchainCommand,
}

#[derive(Subcommand)]
pub enum ToolchainCommand {
    /// Download a toolchain and build its C++ standard library
    Install(ToolchainInstallArgs),
    /// List the installed toolchains
    List,
    /// Remove an installed toolchain
    Remove(ToolchainRemoveArgs),
}

#[derive(Args)]
pub struct ToolchainInstallArgs {
    /// The toolchain to install, such as `llvm-23.1.6-1` (default: the one this version
    /// of yam uses)
    pub toolchain: Option<ToolchainName>,
}

#[derive(Args)]
pub struct ToolchainRemoveArgs {
    /// The toolchain to remove, such as `llvm-23.1.6-1`
    pub toolchain: ToolchainName,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Vcs {
    Git,
    None,
}
