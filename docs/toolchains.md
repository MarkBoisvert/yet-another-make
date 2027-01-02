# Toolchains & Target Triplets

## Overview

The Clang toolchain that `yam` installs (see [release.md](release.md) for the on-disk
layout) is built and published by one dedicated repo,
[`yet-another-make/toolchains`](https://github.com/yet-another-make/toolchains)
(called `toolchains` below), because it builds on a different cadence and process
than `yam` itself. It lives in the `yet-another-make` GitHub organization, which also
owns the registry it publishes to.

There are two repos and one kind of published artifact: **toolchains**. Nothing is
published per target triplet. A toolchain carries everything needed to build any
target triplet it supports, and `yam target install` builds one locally (see
"Target triplets are built locally" below). An earlier design published
per-triplet sysroot and `libc++` artifacts from a separate targets repo, and later
from `toolchains`; both were dropped. The repo was first planned as
`yam-toolchain`; that name was dropped because, since #34, a `yam-<name>` reads as
an external `yam` command.

The `toolchains` repo's own docs (`toolchains/docs/`) describe how this is built.
This doc is the **contract** between the two repos: what a toolchain contains, how
it's versioned, and how `yam` uses it. A change to the contract starts as a PR here.

## Toolchain or target triplet?

* A **toolchain** holds what runs on the host: the compiler, the linker and the
  tools around them, plus the sources, headers and data needed to build target
  triplets.
* What's **compiled per target triplet** and linked into users' programs belongs to
  the target triplet, the host's own included: libc++, libc++abi, libunwind,
  compiler-rt and, later, libomp. A toolchain ships none of them compiled.

That keeps one way of finding libc++ for host and cross builds alike.

## What a toolchain contains

**Host tools**, added by milestone in the `toolchains` repo
(`toolchains/docs/architecture.md` has the full list and the reason for each):

* **First toolchain:**
  * `clang`, `clang++`, `lld`, `clang-scan-deps` and Clang's resource headers
    (`lib/clang/<major>/include/`).
  * `llvm-ar` and `llvm-ranlib`. `yam` already archives static libraries with
    `llvm-ar rcs` (`src/toolchain/mod.rs`); without it, `yam` would fall back to
    the host's `ar`, which isn't pinned.
  * `clangd`, which must be the same version as the compiler, especially for
    modules.
* **`yam-iface`:** `yam`'s module interface extraction tool, built against the same
  LLVM with LibTooling. It's not an upstream LLVM tool, but it's shipped with them
  for the same version-pinning reasons; see [modules.md](modules.md).
* **With the other hosts:** `clang-cl`, `llvm-lib`, `llvm-rc`, `llvm-mt`,
  `llvm-dlltool` and `dsymutil`.
* **Developer tools:**
  * debugging: `lldb`, `lldb-server`, `lldb-dap`
  * formatting and linting: `clang-format`, `clang-tidy`,
    `clang-apply-replacements`, `git-clang-format`, `run-clang-tidy`
  * diagnostics: `llvm-symbolizer`, `llvm-cxxfilt`, `llvm-nm`, `llvm-objdump`,
    `llvm-readobj`/`llvm-readelf`, `llvm-size`
* **When `yam` needs them:** `llvm-strip` and `llvm-objcopy` (opt-in stripping),
  `llvm-profdata` and `llvm-cov` (coverage and PGO), `llvm-dwp` (split DWARF).

**Everything needed to build target triplets:**

* the source of libc++, libc++abi, libunwind and compiler-rt (later libomp), from
  the same LLVM release
* **build recipes**: each runtime's source files and flags per target triplet, as
  data that `yam` runs with its own build engine. They're exported by the
  `toolchains` repo from LLVM's own CMake build, so the user needs no CMake.
* libc headers for every supported libc: glibc, musl, mingw-w64, and the Linux
  kernel headers
* **glibc's symbol table**: every glibc symbol and the glibc version that added it,
  from which `yam` generates link stubs for any supported glibc version
* the source of musl and of mingw-w64's C runtime, since those libcs are built and
  linked statically

**Metadata** (`yam-toolchain.json`): the version, the LLVM commit, the host, the
build flags, the supported glibc versions and the default glibc, and the minimum
Linux kernel version.

**Never** `std.pcm` or `std.compat.pcm`; see "Resolved decisions" below.

A toolchain is one install prefix in LLVM's own layout (`bin/`,
`lib/clang/<major>/include/` and so on), so `clang++` finds its resource headers
with no extra flags. The exact layout is in `toolchains/docs/architecture.md`.

## Target triplets — Decided

### Every build for the same target links together

The rule this section serves: **anything built for the same full target (below)
always links with everything else built for it.** Every part that can break
linking is part of the full target; nothing that doesn't is.

### Names

A user names a **target triplet**, and `yam` works out the **full target** from it
and the project's toolchain.

| | Example | Who sets it |
|---|---|---|
| **Target triplet** | `aarch64-linux-gnu`, or `aarch64-linux-gnu.2.28` with a glibc version | `--target`, or the project's settings |
| **Full target** | `aarch64-linux-gnu2.28-libcxx22` | `yam`: the triplet, the glibc version in effect, and the toolchain's C++ standard library |

A full target is made of:

| Part | Why it affects linking | Example |
|---|---|---|
| architecture, OS | always | `aarch64-linux` |
| libc and its version | glibc's versioned symbols | `gnu2.28`; `musl` has no version |
| C++ standard library, its ABI version and major version | different libraries, layouts or symbols don't mix | `libcxx22` (ABI version 1) |
| ABI-affecting variants | e.g. a MemorySanitizer libc++ needs every object instrumented | none yet |
| minimum OS version, elsewhere | the same rule as glibc | the macOS deployment target, the minimum Windows version |

* **The libc++ version is the toolchain's.** libc++ comes from the same LLVM release
  as the compiler, and the two are never mixed. A toolchain compiles against its own
  libc++ headers, so what it builds needs that libc++ major or newer. The libc++
  part of the full target is therefore set by the toolchain pin, never chosen
  separately. Only the major appears: a patch or `<build>` release doesn't change
  the ABI.
* **A full target can be written out**, for example to state exactly what a project
  promises. `yam` checks it against the toolchain:

  ```text
  error: target `aarch64-linux-gnu2.28-libcxx21` needs libc++ 21, but this project's toolchain is llvm-22.1.8-1
  help: pin an `llvm-21` toolchain with `toolchain = "<toolchain>"` in `[project]`, or drop `-libcxx21`
  ```
* **libc++'s hardening modes aren't part of the target.** They're designed to be
  ABI-compatible, so hardened and unhardened code link together. Hardening is a
  build setting.
* `yam` shows the full target in its output (`Compiling for
  aarch64-linux-gnu2.28-libcxx22`), records it in the build state, and records it in
  every package it publishes.
* The exact name syntax is still open (below). It must work as a path and as an OCI
  repository name, which can't contain `+`.

### The C++ standard library

* **libc++, ABI version 1, linked statically**, on every platform except the MSVC
  ABI. That's what `yam` builds and ships.
* **MSVC ABI (`*-windows-msvc`):** the MSVC STL, from Visual Studio or the Build
  Tools, like the Windows SDK (below). libc++ on MSVC isn't ABI-compatible with code
  built against the STL. Whether a libc++-on-MSVC variant is also worth offering is
  open.
* **libstdc++:** not planned. The full target names the standard library, so it
  could be added later without renaming every target.

### glibc version

A program built for glibc 2.28 runs on glibc 2.28 and newer. The user picks the
version; `yam` makes sure the program only uses what that version has.

* **Linking never uses the system's libc.** `yam` generates stub libraries for the
  chosen glibc version from the toolchain's symbol table, caches them, and links
  against them. Each stub carries glibc's versioned symbols, so the linker binds
  `memcpy@GLIBC_2.2.5` rather than a newer version. That's the cause of Cargo's
  well-known glibc problem (it links against the build machine's libc), and the
  technique Zig uses.
* **A call to something newer than the chosen version fails to link**, with an
  explanation rather than the linker's undefined symbol:

  ```text
  error: `getrandom` needs glibc 2.25, but this build is for glibc 2.17
  help: build for glibc 2.25 with `--target x86_64-linux-gnu.2.25`, or set `glibc = "2.25"` in `[platform.linux-gnu]`
  ```

  The headers are one set, from the newest supported glibc, so this is caught at
  link time. Headers guarded by glibc version, as Zig has, could catch it at compile
  time later.
* **One install serves every supported version.** A target triplet's runtimes are
  built once, against the lowest glibc version the toolchain supports, so they work
  for every version from there up.
* **Supported versions** run from the lowest the symbol table and libc++ allow to
  the newest glibc in the symbol table. Each toolchain records its range. libc++'s
  own minimum glibc version hasn't been checked yet. It may set the lowest version,
  possibly above 2.17.
* **Which version a build uses**, first match wins:
  1. the version in `--target` (`x86_64-linux-gnu.2.31`), for one build
  2. `glibc = "<version>"` in `[platform.linux-gnu]` in `Yam.toml`
  3. the toolchain's default glibc

### The default glibc

* **Never detected from the build machine.** A host build uses the same default as a
  cross build. "Host" only picks the triplet, never the glibc version. So the same
  project builds the same way on every machine, and `yam` never reads the system's
  glibc version for a build. (When running tests, `yam` may warn that this machine's
  glibc is older than the program needs; that never changes the output.)
* **Policy: the oldest glibc among the Linux distribution releases in their
  vendor's standard support**, on the day the toolchain's LLVM major version is
  released. The distributions considered are RHEL and its rebuilds (Alma, Rocky),
  Ubuntu LTS, Debian stable and oldstable, SLES and Amazon Linux. The exact list is
  in `toolchains/docs/platforms.md`.
* **Standard support only, not paid extended support.** Extended support (RHEL 7's
  ELS, Ubuntu's ESM) would pull the default back to glibc 2.17:
  * everyday functions would fail to link (`getrandom`, `reallocarray`,
    `memfd_create`, `statx`, `gettid`, `close_range`)
  * an old kernel would come with it
  * it can't be tested on maintained systems

  Users who need it set `glibc = "2.17"` themselves, if the toolchain supports it.
* **Today that's glibc 2.28** (RHEL 8, in standard support until 2029). It matches
  Python's `manylinux_2_28` baseline. Check the distribution table at each LLVM
  major release.
* **It changes only with a new LLVM major version** of the toolchain, never with a
  `<build>` bump and never with a `yam` release. A new major already changes the
  full target (`libcxx22` → `libcxx23`), so everything that affects linking changes
  at once. It's recorded in the toolchain's metadata, shown by `yam target list`,
  and never goes down.
* A project that sets neither its glibc version nor its toolchain can see the
  default change when a `yam` upgrade brings a newer default toolchain. `yam` says so
  once, from the build state:

  ```text
  note: the default glibc is now 2.34 (toolchain llvm-30.1.0-1); it was 2.28
  help: to keep building for glibc 2.28, set `glibc = "2.28"` in `[platform.linux-gnu]`
  ```

### Minimum Linux kernel version

A glibc version doesn't guarantee kernel features: a glibc symbol can exist while
the kernel lacks the system call behind it. Each toolchain records a minimum Linux
kernel version, set by the same distribution policy as the default glibc (RHEL 8
means kernel 4.18). It's part of what a Linux target promises. Whether users can
set it is open.

### Platform SDKs that can't be shipped

| Target triplet | Ships complete | Needs on the build machine | Cross-compiling to it |
|---|---|---|---|
| Linux (glibc, musl) | yes | nothing | yes |
| Windows, MinGW (`*-windows-mingw_ucrt`) | yes | nothing | yes |
| Windows, MSVC ABI (`*-windows-msvc`) | no: the Windows SDK and MSVC STL can't be redistributed | Visual Studio or the Build Tools | no |
| macOS | no: Apple's SDK license doesn't allow redistributing it | the Xcode Command Line Tools (`xcrun --show-sdk-path`) | no |

Zig ships macOS libc headers and link stubs. Whether `yam` may do the same hasn't
been checked, so until then macOS needs the Command Line Tools.

## Target triplets are built locally — Decided

`yam` never downloads a target triplet. The toolchain carries everything needed
(above), and `yam target install` compiles it, the way `cargo install` compiles
from source:

* **No network**, and no per-triplet registry to publish to and keep in sync.
* **Every target triplet is treated the same way**, the host's included.
* **Any combination of glibc version and variant works**, with no matrix of
  published artifacts.

The costs:

* **One install step per target triplet.** The host's triplet is installed by
  `yam toolchain install`, so only cross builds need the extra command.
* **The install takes time.** For `x86_64-linux-gnu` with `llvm-23.1.6-1`, built
  from the recipe on 12 CPUs: libc++, libc++abi and libunwind 14.2 s, compiler-rt
  (builtins, crt, profile) 0.9 s. One run on a machine that wasn't idle; see
  `toolchains/docs/targets.md`'s "Measured build costs". musl and mingw-w64 add
  their whole C library; not measured.
* **A larger toolchain**, for the sources and headers it builds from. The runtime
  sources and the host's recipe add 22 MB to `llvm-23.1.6-1`; glibc's, musl's and
  mingw-w64's aren't measured yet.
* **`yam` runs the recipes itself.**

A prebuilt download could later become an option of `yam target install`, without
changing anything else.

### How a build uses an installed triplet (Decided, toolchains#3)

* **Each installed triplet is its own Clang resource directory** for compiler-rt:
  `~/.yam/targets/<toolchain>/<triplet>/compiler-rt/` holds Clang's resource headers,
  copied from the toolchain (16 MB for LLVM 23), and the triplet's compiler-rt.
* **yam passes `-resource-dir=<triplet>/compiler-rt`** to every compile and link,
  and writes it into the compile commands that `clang-scan-deps` and `clangd` read.
  Clang then finds the builtins, `crtbegin.o` and the sanitizer and profile
  runtimes itself, so `-fsanitize=` and profiling options work with no flags of
  yam's own.
* **The flags come from the recipe's `use`** (toolchains `docs/targets.md`), not
  from yam's code: the resource directory, `-nostdinc++ -isystem
  <triplet>/libcxx/include/c++/v1`, and for links `-fuse-ld=lld --rtlib=compiler-rt
  --unwindlib=libunwind -nostdlib++` with libc++, libc++abi and libunwind. yam
  records them in the triplet's `yam-target.json`.
* **The `std` module** comes from the triplet's `libcxx/lib/libc++.modules.json`.
* Programs built this way use no libgcc and no libstdc++.

### The `yam target` commands

* **`yam target install <triplet>[.<glibc version>]`**:
  * Compiles that triplet's runtimes with the current project's toolchain (its pin,
    or the release default), or the one named with `--toolchain <toolchain>`.
  * Writes them to `$HOME/.yam/targets/<toolchain>/<triplet>/`.
  * A glibc version is optional. If given, it's checked against the toolchain's
    range but doesn't change what's built, so a target copied from an error message
    works as-is. Outside the range it's an error that names the range:

    ```text
    error: toolchain llvm-22.1.8-1 supports glibc 2.17 to 2.41, not 2.45
    help: a newer toolchain may support it; see `yam toolchain install`
    ```
* **`yam target list`**: one line per installed triplet, grouped by toolchain, with
  the glibc range and default, the host, and what the current project uses:

  ```text
  toolchain llvm-22.1.8-1
    x86_64-linux-gnu     glibc 2.17–2.41, default 2.28   (host)
    aarch64-linux-gnu    glibc 2.17–2.41, default 2.28   * used by this project (2.31)
    aarch64-linux-musl
  ```

  (Illustrative numbers; the real ones come from the toolchain's metadata.)
* **`yam target remove <triplet>`**: removes the whole install, every glibc version
  included. Given a version, it's an error explaining that.
* **A build never installs anything.** A missing triplet stops the build, the same
  way a missing toolchain does (#9):

  ```text
  error: target `aarch64-linux-gnu` isn't installed for toolchain llvm-22.1.8-1
  help: run `yam target install aarch64-linux-gnu`
  ```
* **Stubs are generated on first use** for each glibc version and cached by triplet
  and version alone, shared across toolchains. That's cheap (not measured), so the
  install doesn't generate them all.
* **Cross builds get their own output directory**, as with Cargo's
  `target/<triple>/debug`: `target/<triplet>/<Profile>/` (Proposed, with
  `--target`).
* **Not planned yet:** a runner for `yam run` and `yam test` on a cross target, like
  Cargo's `target.<triple>.runner`.

## Platform tiers

The `toolchains` repo does not attempt to match Zig's full ~23-platform release
matrix (see `toolchains/docs/platforms.md` for the complete tier breakdown and
rationale). Summary:

* **Tier 1** (native builds, hosted CI runners, full two-stage bootstrap if
  ever enabled): Linux x86_64/aarch64, macOS x86_64/aarch64, Windows
  x86_64/aarch64.
* **Tier 2** (cross-compiled on Tier-1 hosted runners + QEMU-tested, weaker
  validation confidence): Linux riscv64, evaluated case by case.
* **Tier 3** (Zig covers these; `toolchains` does not, absent concrete
  demand): the BSDs, s390x, loongarch64, 32-bit arm.

## Resolved decisions

* **Build order**: the `toolchains` repo builds the toolchain first. Its CI then
  builds the host's runtimes from the toolchain's own recipes, to prove them, but
  publishes only the toolchain.
* **Bootstrap strategy**: start with a **single-stage build** (compile once
  with the build environment's system/native compiler — no PGO, no LTO
  bootstrap). This produces a fully correct, usable Clang; the traditional
  two-stage PGO+LTO bootstrap is a ~10-20% runtime-speed optimization on
  the shipped `clang` binary, not a correctness requirement, and it
  roughly doubles-to-triples build time/memory cost. Add it later as an
  opt-in once single-stage builds are running and the tradeoff can be
  measured for real. See `toolchains/docs/architecture.md`.
* **`std.pcm`/`std.compat.pcm` are never cached, bundled, or published,
  anywhere** — always compiled locally, as an ordinary build artifact in
  the project's build directory. Estimated at ~2s to compile from
  scratch (to be measured; see `toolchains/docs/targets.md`), so there's no build-time
  incentive to cache it; separately, a `.pcm`'s module interface format is
  not stable across Clang versions *or* differing compile flags, so
  precompiling and distributing it centrally would be fragile in ways a
  toolchain-version-and-triplet-level cache key can't fully capture.
  Building it fresh for the exact build configuration that needs it
  sidesteps that class of bug entirely. **"Never cached" means never
  shared outside the build directory, not "recompiled on every
  invocation":** within `target/<Profile>/`, `std.pcm` is staleness-tracked
  like any object file, keyed on the clang binary's identity, the full
  compile command (flags, effective `std`, triplet) and `std.cppm`, and
  rebuilt only when one of those changes. Recompiling it on every
  invocation would add ~2s to every no-op build and break the
  beat-ninja no-op gate (see [build.md](build.md)). The compiled runtimes
  (`libc++.a`, `libc++abi.a`, `libunwind.a`, compiler-rt) are a different case:
  they take longer to build and have an ordinary, stable ABI, so `yam target
  install` builds them once per toolchain and triplet and caches them.
* **`yam toolchain` and `yam target` command surface**: resolved. `yam toolchain
  install`, `list` and `remove` (below), and `yam target install`, `list` and
  `remove` (above). Both are explicit: switching the compiler, or adding a target
  triplet, is a deliberate action, never something a build triggers. See
  [release.md](release.md)'s Two-Tier Path Resolution Fallback Rule, which covers
  both lookups.
* **C++ module interface extraction**: resolved — developers write module
  logic in a single file (no manual `.cppm`/`.cpp` split); `yam` runs
  `yam-iface` once at `yam publish` time to mechanically derive a thin,
  declarations-only public interface plus a compiled `.a`/`.so` for
  everything ordinary. `yam-iface` is built by `toolchains` and resolved
  from the current project's pinned toolchain, same as every other
  Clang-derived tool — never embedded in `yam` itself. See
  [modules.md](modules.md) for the full design: extraction rules, why the
  tool is toolchain-pinned, when it runs, and the `yam iface` preview
  command.
* **CI runner requirements**: resolved to "probably hosted runners
  suffice," pending real measurement once the `toolchains` repo's single-stage
  pipeline exists — see `toolchains/docs/ci.md`.

## Versioning and tagging — Decided (#30)

How `toolchains` versions and tags what it publishes, and how `yam` chooses
which toolchain a build uses. The package registry's naming and versioning stay
open in [packages.md](packages.md), though they should reuse whatever this settles.

### Toolchain names and versions

* **Format: `<family>-<version>-<build>`**, for example `llvm-22.1.8-1`:
  * `<family>` is the compiler family. Only `llvm` exists, and supporting another
    family isn't planned. The prefix keeps the name open for one (a `gcc-`
    toolchain, say) if demand arises. That would be its own design: `yam-iface`,
    the scanner and `std` module discovery are all LLVM-specific today.
  * `<version>` is the upstream release the toolchain is built from (LLVM 22.1.8).
  * `<build>` starts at 1 and goes up whenever `toolchains` publishes a new build of
    the same release (a build-configuration change, a backported fix, a `yam-iface`
    fix).
* **One string everywhere.** The full name, family included, is the `toolchains`
  git tag (`llvm-22.1.8-1`), the OCI tag, the user-space directory
  (`$HOME/.yam/toolchain/llvm-22.1.8-1/`), the `yam toolchain install` argument and
  the `toolchain` pin in `Yam.toml`. The family is always required, never implied,
  so there's one form to parse and no bare-version special case.
* **Not SemVer.** In SemVer, `-1` would mark a pre-release, ordered *before*
  `22.1.8`. `yam` instead orders toolchains of the same family numerically by
  (major, minor, patch, build). Toolchains of different families aren't ordered
  against each other, and nothing needs them to be: a build never picks "the
  newest". The format stays a valid OCI tag, which can't contain `+`.
* **Tags are immutable.** A published tag is never pushed again; a new build gets
  a new `<build>`. `yam` also checks digests (below), so a moved tag is detected
  rather than trusted.

### Registry layout

* **Toolchains:** one repository, `ghcr.io/yet-another-make/toolchains`, tagged by
  the toolchain's full name (`toolchains:llvm-22.1.8-1`), for every family. Each tag is an **OCI image index** with one manifest per
  host platform (Linux x86_64/aarch64, macOS x86_64/aarch64, Windows
  x86_64/aarch64, per "Platform tiers"), so one version means the same toolchain
  on every host. This matches packages, which are one image index per package
  (roadmap, M4).
* **No target repositories.** Target triplets are built locally (above). If
  prebuilt runtimes are ever offered as an option of `yam target install`, their
  naming is decided then.
* The repository lives under the `yet-another-make` organization, which owns the
  `toolchains` repo. A `yam` release has the registry base
  (`ghcr.io/yet-another-make`) compiled in.

### Published format

What `toolchains` pushes and `yam toolchain install` reads:

* **Image index**, `application/vnd.oci.image.index.v1+json`: one entry per host, with
  the host's OCI platform (`linux/amd64` for Linux x86_64).
* **One manifest per host**, `application/vnd.oci.image.manifest.v1+json`, with exactly
  one layer.
* **The layer is the host's `.tar.zst`**, of type
  `application/vnd.oci.image.layer.v1.tar+zstd`, so its digest is the tarball's
  SHA-256. It unpacks to one directory, `<toolchain>/`.
* **The artifact type** of the index and of each manifest is
  `application/vnd.yam.toolchain.v1`. It tells a toolchain from other OCI artifacts. A
  change that an existing `yam` couldn't read gets a new version (`v2`).

These are OCI artifacts, not container images: they can't be run with `docker run`.

### What a `yam` release pins

* Each `yam` release has one **default toolchain**, compiled into the binary as a
  version *and* the digest of its image index. `yam toolchain install` with no
  version installs it, and the "no toolchain is installed" `help:` recommends it
  (release.md, "Bare-Binary Installs").
* `yam` verifies the digest of everything it downloads and records it in the
  installed directory. A download whose digest doesn't match is an error.
* A `yam` release is tested against its default toolchain in CI. Changing the
  default is a `yam` release, never something a registry push can do.
* Releases that bundle a toolchain bundle exactly that default.

### Which toolchain a build uses

1. **The project's pin, if it has one:** an optional `toolchain = "<toolchain>"` in
   `[project]` in `Yam.toml`, the exact full name (`toolchain = "llvm-22.1.8-1"`), no
   ranges. This is the
   "project's pinned toolchain" that `yam-iface` uses (see "C++ module interface
   extraction" above). Pinning makes a project build with the same compiler on
   every machine, like `rust-toolchain.toml`.
2. **Otherwise, the release's default toolchain.**

The chosen version is looked up with release.md's two-tier rule (user space, then
the bundled layout). If it isn't installed, the build stops with an `error:` naming
the version, and a `help:` with the exact command: `yam toolchain install
<toolchain>` for a pin, `yam toolchain install` for the default. A build never picks
"the newest installed" version, so installing another toolchain can't silently
change what an existing project builds with.

So when a new `yam` release has a new default, a project without a pin stops building
until that toolchain is installed, even if the old default still is. The same `yam`
version always means the same compiler:

```text
error: this version of yam uses toolchain `llvm-23.1.6-1`, which isn't installed

help: run `yam toolchain install` to install it, or pin an installed one with `toolchain = "<toolchain>"` in `[project]` (see `yam toolchain list`)
```

**There's no override.** `YAM_CXX` and `YAM_CLANG_SCAN_DEPS`, which pointed a build at
any Clang, were removed with #30: what a build uses is the pin or the default.

**Hosts without a published toolchain** (everything but Linux x86_64 so far) still use
a Clang 22 or newer from `PATH`, unless the project has a pin. Each switches to
installed toolchains when the `toolchains` repo publishes one for it.

### Relationship to packages

A prebuilt package records the full target it was built for. Resolution accepts a
package when:

* the architecture, OS, libc, C++ standard library and ABI-affecting variants are
  the same
* its glibc version is the project's or older: a package built for glibc 2.17 links
  into a project built for 2.28, not the other way round
* its libc++ major is the project's toolchain major or older. libc++'s ABI version 1
  is designed for this: exported symbols aren't removed, and each release's inline
  functions carry their own ABI tag. That's how one system libc++ on macOS serves
  apps built with older versions of Xcode.

So a toolchain upgrade keeps existing packages usable. A dependency that needs a
newer glibc than the project is an **error**, not a silent raise as with `std`
([build.md](build.md)): `std` is about how code compiles, but the glibc version is
about where the program runs, and that should be visible in the project's own
manifest.

```text
error: dependency `foo` was built for glibc 2.31, but this project is built for glibc 2.28
help: set `glibc = "2.31"` in `[platform.linux-gnu]`, or use a build of `foo` for glibc 2.28
```

The one risk in accepting older libc++ majors: Clang occasionally fixes an ABI bug
in a major version (and keeps the old behavior under `-fclang-abi-compat=<major>`).
How `yam` handles that is open (below).

### The `yam toolchain` commands

* **`yam toolchain install [<toolchain>]`** downloads the toolchain (the release's
  default, if none is named), checks it, and builds the host's target triplet with it.
  * The default is fetched by the index digest compiled into `yam`. Any other
    toolchain is fetched by its tag. Either way the manifest and the tarball must
    match the digests that lead to them, before anything is unpacked. The digests are
    recorded in the installed directory's `yam-install.json`.
  * The toolchain is unpacked elsewhere and renamed into place, and the target
    triplet's `yam-target.json` is written last. So an interrupted install never looks
    finished, and running the command again completes it.
  * One install runs at a time; another waits for it.
  * On Linux, building the host's triplet needs glibc's headers (`libc6-dev` or
    `glibc-devel`), as building any C or C++ program there does, until toolchains carry
    their own (toolchains M2).
* **`yam toolchain list`** lists the installed ones and marks the default.
* **`yam toolchain remove <toolchain>`** deletes it from user space, with the target
  triplets built with it.
* **`yam toolchain update` is left out for now.** `install` already gets the default of
  the `yam` in use, and a newer default comes with a newer `yam`.

## Open Questions (not yet decided)

* **Bootstrap problem**: how a fresh `yam` install obtains its *first*
  toolchain before `yam` itself is present to pull it (likely an installer script,
  similar to `rustup`, rather than solved inside `yam`). Answered for the
  bare-binary channels (crates.io and the GitHub Release archives): `yam` is already
  installed there, so the user runs `yam toolchain install` once, and a build
  without a toolchain stops with a `help:` saying so (it never downloads one
  itself); see [release.md](release.md)'s Bare-Binary Installs. Still open for the
  bundled channels.
* **Target triplets a bundled install pre-installs**, beyond the host's own.
* **The full target's exact syntax**, and which parts can be left out when typing a
  triplet.
* **Where a default target triplet is set**: it depends on the machine ("I usually
  build for arm"), so a local config like Cargo's `.cargo/config.toml`, not
  `Yam.toml`.
* **The `[platform.<...>]` table's name.** "Target" already means a project's
  library or binary ([glossary.md](glossary.md)).
* **Clang's rare ABI fixes across majors**: accept the documented risk, or build
  with `-fclang-abi-compat` set to the oldest major among a project's packages.
* **libc++'s minimum glibc version**, which may set the lowest supported version.
* **Where the glibc symbol table comes from.** Zig has a tool and data for it; its
  repo is MIT-licensed, but reuse hasn't been checked.
* **Whether users can set the minimum Linux kernel version.**
* **A libc++-on-MSVC variant**, beside the MSVC STL.
