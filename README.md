<p align="center">
  <img src="https://raw.githubusercontent.com/MarkBoisvert/yet-another-make/main/assets/icon.svg" alt="An orange yam cut into three pieces by a letter Y" width="140">
</p>

# Yet Another Make (YAM)

A cargo-style package manager and build tool for modern C++.

YAM aims to do for C++ what Cargo did for Rust: one tool, one manifest, one
command to fetch dependencies, build, and run — with first-class support for
C++20 modules and full support for legacy header-based code. It's meant to
replace the usual stack of Conan + CMake + Make/Ninja with a single binary
and a single config file.

> **Status: early development.** `yam` builds single projects today, with
> C++20 modules or legacy headers, and it beats CMake + ninja on the
> [benchmarks](https://github.com/MarkBoisvert/yet-another-make/blob/main/docs/bench.md). Dependencies and packages
> aren't implemented yet; see the
> [roadmap](https://github.com/MarkBoisvert/yet-another-make/blob/main/docs/roadmap.md).

## Why

Building C++ today usually means stitching together a package manager
(Conan, vcpkg), a build system generator (CMake), and an actual build tool
(Make, Ninja) — each with its own config language, mental model, and failure
modes. C++ modules make this worse, since most of that tooling predates
modules and only supports them awkwardly.

YAM's goal is to collapse that stack:

- **One manifest** describes your project, its dependencies, and its build
  targets — no separate `CMakeLists.txt` and `conanfile.py`.
- **One command** builds your project, resolving and building dependencies
  as needed.
- **First-class modules** — YAM understands C++ module dependencies
  natively instead of bolting them onto a header-oriented model.
- **Legacy-friendly** — traditional headers and `#include`-based code are
  fully supported, so you don't need modules to use YAM, and you can mix
  both in the same project.

## Planned features

- Package management: publish, fetch, and lock dependencies, similar to
  `cargo add` / `Cargo.lock`.
- Reproducible builds across compilers and platforms.

## What works today

- `yam init` creates a project: a `Yam.toml` and a modules-first source tree
  (`--lib` for a library, `--legacy` for headers).
- `yam build` compiles the project's library and binaries in parallel
  (`--release`, `-j`, `--keep-going`). It rebuilds only what changed, by
  content hash, so a no-op build of 10,000 units takes about 0.1–0.2 s.
- `yam clean` removes the build directory.
- `yam toolchain install` installs the Clang toolchain that builds use (Linux x86_64 so
  far).

Dependencies (`[dependencies]` in `Yam.toml`) are parsed but not built yet.

## Extending yam

Like Cargo and Git, `yam <verb>` runs a program named `yam-<verb>` from `PATH`
when `<verb>` isn't a built-in command, passing it the remaining arguments
unchanged. The program gets the path of the `yam` that ran it in the `YAM`
environment variable. Built-in commands always take precedence.

## Requirements

**Linux x86_64:** `yam` installs its own Clang toolchain, once:

```sh
yam toolchain install
```

That downloads about 105 MB and builds libc++ for your machine (19 s in all on a 12-CPU
laptop). It needs glibc's headers (`libc6-dev` on Debian and Ubuntu,
`glibc-devel` on Fedora and RHEL). Everything goes in `~/.yam`, about 410 MB.

A project can pin the exact toolchain it builds with, with `toolchain =
"llvm-23.1.6-1"` in `[project]`. Otherwise it uses the default of the `yam` you run.
`yam toolchain list` and `yam toolchain remove` manage the installed ones.

**Everywhere else,** `yam` uses the Clang on your `PATH` until there's a toolchain for
your platform:

- **Clang 22 or newer** (also found as `clang++-22` and later), with
  `clang-scan-deps` of the same version and libc++ (including its `std` module
  sources, for `import std`).
- macOS is tested in CI. On Windows, `yam` runs, but building needs a Clang with
  libc++, which the usual Windows LLVM installers don't include.

## Installing

Prebuilt binaries (static on Linux), with
[cargo-binstall](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall yet-another-make
```

Or download them from
[GitHub Releases](https://github.com/MarkBoisvert/yet-another-make/releases).

From source, which builds against your system's C library:

```sh
cargo install yet-another-make
```

A static Linux build from source needs the musl target and a musl C compiler
(`musl-tools` on Debian and Ubuntu):

```sh
rustup target add x86_64-unknown-linux-musl
cargo install --target x86_64-unknown-linux-musl yet-another-make
```

Each installs the `yam` binary.

## Building from source

YAM is written in Rust.

```sh
git clone https://github.com/MarkBoisvert/yet-another-make.git
cd yet-another-make
cargo build --release
```

The resulting binary is `target/release/yam`.

## Contributing

This project is very early — expect the design and the code to change
significantly. Issues and discussion are welcome.

## License

YAM is dual-licensed under either of

- [MIT license](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option, following the same convention as Cargo and the rest of the
Rust ecosystem. Unless you explicitly state otherwise, any contribution
intentionally submitted for inclusion in this project by you shall be
dual-licensed as above, without any additional terms or conditions.
