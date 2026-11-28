# Toolchain & Target Build Infrastructure

## Overview

Building and packaging the Clang toolchain and target-triplet sysroots that
`yam` bundles/downloads (see [release.md](release.md) for the on-disk layout
they end up in) is split out of this repo into **one** dedicated repo,
[`yet-another-make/toolchains`](https://github.com/yet-another-make/toolchains)
(called `toolchains` below), because it builds on a different cadence and
process than `yam` itself. It lives in the `yet-another-make` GitHub
organization, which also owns the registry it publishes to.

This used to be documented as a 3-repo split (`yam`, a toolchain repo and a
targets repo). It's 2 repos now. Target-triplet sysroot/artifact production
turned out to share the same underlying machinery `toolchains` already
needs for cross-compiling itself (see "Why target artifacts live in
`toolchains`" below) — there's no separate targets repo, and no plan to
create one. The repo was first planned as `yam-toolchain`; that name was
dropped because, since #34, a `yam-<name>` reads as an external `yam`
command.

## What `toolchains` builds

* **Host toolchain**: `clang`, `clang++`, `lld`, `lldb`, `lldb-server`,
  `clangd`, `clang-format`, `clang-tidy`, `clang-scan-deps`, and the
  associated Clang resource headers (`lib/clang/22/include/`). Compiling
  LLVM/Clang itself, one build per supported host platform (see "Platform
  tiers" below). Also includes `yam-iface` — `yam`'s own C++ module
  interface extraction tool, built against this same pinned LLVM version
  using LibTooling (not an upstream LLVM tool, but built and shipped
  alongside them for the same version-pinning reasons); see
  [modules.md](modules.md).
* **Target artifacts**: per target triplet (e.g. `x86_64-linux-glibc2.17`),
  a lightweight sysroot skeleton (headers, `crt/`, ABI-stub link data — see
  `toolchains/docs/targets.md`) plus a compiled `libcxx/` bundle
  (`libc++.a`, `libc++abi.a`, `libunwind.a`) built against a specific
  pinned toolchain version. One artifact per (toolchain version,
  target triple, build variant). **Never includes `std.pcm`/
  `std.compat.pcm`** — those are deliberately never precompiled, cached,
  or published anywhere; see "Resolved decisions" below.

Both are published as OCI artifacts to GHCR, using the same
"OCI artifact → registry → pull/verify/unpack" model as the package
registry described in [packages.md](packages.md) — one shared
artifact-fetch code path in `yam`, reused across user packages, toolchain
versions, and target artifacts.

## Why target artifacts live in `toolchains`

Cross-compiling Clang/LLD/LLDB *for* a target platform that doesn't have
hosted native CI runners (see "Platform tiers") requires a sysroot to
cross-compile against — the same sysroot skeleton `yam` needs to
transparently build a target's `libcxx/` locally the first time a build
references a triplet that isn't already cached (see "Resolved decisions"
below — v1 has no explicit `yam target add` command). Rather than building
that sysroot-production capability twice — once inside `toolchains` to
bootstrap its own cross-builds, once elsewhere to serve end users — it
lives in one place, and both consumers pull from it.

`yam` itself has no build-time dependency on producing sysroots or
compiling `libc++` from source as part of its own repo — it only *consumes*
the `toolchains` repo's published artifacts (at its own release-build time, to
vendor a broad default skeleton set into the installer, and at runtime via
`yam toolchain update`), plus it contains the CLI-level logic to build
`libc++` locally, transparently, using an already-pinned toolchain the
first time a build references a target triplet whose `libcxx/` bundle
isn't already present — no cached artifact or network access required.
`std.pcm`/`std.compat.pcm` are a separate, unconditional case: `yam`
always compiles those locally, into each project's own build directory, for
every triplet, regardless of whether `libcxx/` came from the base install, a
local build, or (later) an OCI fetch — see `toolchains/docs/targets.md` for the full
design, measured build costs, and why.

## Platform tiers

The `toolchains` repo does not attempt to match Zig's full ~23-platform release
matrix (see `toolchains/docs/platforms.md` for the complete tier
breakdown and rationale). Summary:

* **Tier 1** (native builds, hosted CI runners, full two-stage bootstrap if
  ever enabled): Linux x86_64/aarch64, macOS x86_64/aarch64, Windows
  x86_64/aarch64.
* **Tier 2** (cross-compiled on Tier-1 hosted runners + QEMU-tested, weaker
  validation confidence): Linux riscv64, evaluated case by case.
* **Tier 3** (Zig covers these; `toolchains` does not, absent concrete
  demand): the BSDs, s390x, loongarch64, 32-bit arm.

## Resolved decisions

* **Build order**: the `toolchains` repo's host toolchain build has no dependency
  on target artifacts. Target artifacts *do* depend on a specific published
  toolchain version (to compile `libc++` against it), so within
  the `toolchains` repo's own pipeline, toolchain builds land before the target
  artifacts that reference them.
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
  the project's build directory. Measured on real hardware at ~2s to compile from
  scratch (see `toolchains/docs/targets.md`), so there's no build-time
  incentive to cache it; separately, a `.pcm`'s module interface format is
  not stable across Clang versions *or* differing compile flags, so
  precompiling and distributing it centrally would be fragile in ways a
  toolchain-version-and-triple-level cache key can't fully capture.
  Building it fresh for the exact build configuration that needs it
  sidesteps that class of bug entirely. **"Never cached" means never
  shared outside the build directory, not "recompiled on every
  invocation":** within `target/<Profile>/`, `std.pcm` is staleness-tracked
  like any object file, keyed on the clang binary's identity, the full
  compile command (flags, effective `std`, triplet) and `std.cppm`, and
  rebuilt only when one of those changes. Recompiling it on every
  invocation would put a ~2s floor under no-op builds and break the
  beat-ninja no-op gate (see [build.md](build.md)). `libc++.a`/`libc++abi.a`/`libunwind.a` are a
  genuinely different case (~20-30s, ordinary ABI stability) and *are*
  worth caching/fetching — that's what the target artifact contains
  instead.
* **Target resolution (v1)**: no explicit `yam target add` command. When a
  build references a target triplet whose `libcxx/` (`libc++.a`/
  `libc++abi.a`/`libunwind.a`) isn't already present (bundled or previously
  built), `yam` builds it locally on first use via the currently-pinned
  toolchain (~20-30s — see `toolchains/docs/targets.md`) and caches it
  under `$HOME/.yam/targets/<triple>/` for subsequent builds, transparently
  as part of `yam build`. Fetching a precompiled target artifact from
  the `toolchains` repo's published OCI artifacts instead of building locally is
  a possible later optimization (it would slot into the same implicit
  resolution flow, not add a new command) — not required for v1, since the
  local-build cost is already small. `std.pcm`/`std.compat.pcm` are not
  part of this resolution or this cache at all — they are compiled into each
  project's build directory as ordinary build artifacts, independent of where
  `libcxx/` came from.
* **`yam toolchain` command surface**: resolved — `yam` gets
  `yam toolchain install <version>` / `yam toolchain update`, an explicit
  command surface (unlike target resolution above) since switching the
  active compiler version is a deliberate action, not something to trigger
  implicitly off a build. See [release.md](release.md)'s Two-Tier Path
  Resolution Fallback Rule, which now also covers toolchain resolution.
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
which toolchain a build uses. It unblocks #30 (`yam toolchain install` / `update`)
and gives #32 its version rule. It covers toolchain and target artifacts only; the
package registry's naming and versioning stay open in [packages.md](packages.md),
though they should reuse whatever this settles.

### Toolchain versions

* **Format: `<llvm-version>-<build>`**, for example `22.1.8-1`. `<llvm-version>` is
  the upstream LLVM release the toolchain is built from. `<build>` starts at 1 and
  goes up whenever `toolchains` publishes a new build of the same LLVM release
  (a build-configuration change, a backported fix, a `yam-iface` fix). The same
  string names the `toolchains` git tag (`v22.1.8-1`), the OCI tag, and the
  user-space directory (`$HOME/.yam/toolchain/22.1.8-1/`).
* **Not SemVer.** In SemVer, `-1` would mark a pre-release, ordered *before*
  `22.1.8`. `yam` instead orders versions numerically by (major, minor, patch,
  build). The format stays a valid OCI tag, which can't contain `+`.
* **Tags are immutable.** A published tag is never pushed again; a new build gets
  a new `<build>`. `yam` also checks digests (below), so a moved tag is detected
  rather than trusted.

### Registry layout

* **Toolchains:** one repository, `ghcr.io/yet-another-make/toolchains`, tagged by
  toolchain version. Each tag is an **OCI image index** with one manifest per
  host platform (Linux x86_64/aarch64, macOS x86_64/aarch64, Windows
  x86_64/aarch64, per "Platform tiers"), so one version means the same toolchain
  on every host. This matches packages, which are one image index per package
  (roadmap, M4).
* **Targets:** one repository per target triplet,
  `ghcr.io/yet-another-make/targets/<target-triple>`, tagged with the toolchain
  version it was built with (`targets/x86_64-linux-glibc2.17:22.1.8-1`). The tag
  matches exactly, because a target's `libcxx/` is only valid for the toolchain
  that compiled it (see [release.md](release.md)'s note on invalidation). How
  build variants are named waits for the first variant beyond the default.
* Both live under the `yet-another-make` organization, which owns the
  `toolchains` repo. A `yam` release has the registry base
  (`ghcr.io/yet-another-make`) compiled in.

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

1. **The project's pin, if it has one:** an optional `toolchain = "<version>"` in
   `[project]` in `Yam.toml`, the exact version string, no ranges. This is the
   "project's pinned toolchain" that `yam-iface` uses (see "C++ module interface
   extraction" above). Pinning makes a project build with the same compiler on
   every machine, like `rust-toolchain.toml`.
2. **Otherwise, the release's default toolchain.**

The chosen version is looked up with release.md's two-tier rule (user space, then
the bundled layout). If it isn't installed, the build stops with an `error:` naming
the version, and a `help:` with the exact command: `yam toolchain install
<version>` for a pin, `yam toolchain install` for the default. A build never picks
"the newest installed" version, so installing another toolchain can't silently
change what an existing project builds with.

### Relationship to packages

The ABI fingerprint a prebuilt package records (roadmap, M4) includes the
toolchain's **major** version, not the full version. Packages therefore stay
usable across a patch or `<build>` change of the toolchain, and a mismatch is
reported at resolve time as before.

### Left for #30

* What `yam toolchain update` does beyond installing the release's default (for
  example, whether it looks for newer `<build>`s of the same LLVM release).
* How `yam toolchain install` lists or removes installed versions.
* Whether `YAM_CXX` stays as an explicit escape hatch to a system Clang (with #32).

## Open Questions (not yet decided)

* **Versioning/tagging scheme**: decided; see "Versioning and tagging" above.
* **Bootstrap problem**: how a fresh `yam` install obtains its *first*
  toolchain artifact before `yam` itself is present to pull it (likely an
  installer script, similar to `rustup`, rather than solved inside `yam`).
  Answered for the bare-binary channels (crates.io and the GitHub Release
  archives): `yam` is already installed there, so the user runs
  `yam toolchain install` once, and a build without a toolchain stops with a
  `help:` saying so (it never downloads one itself); see
  [release.md](release.md)'s Bare-Binary Installs. Still open for the bundled
  channels.
* **Default bundled skeleton set**: exactly which targets' lightweight
  skeletons (not the full `libcxx/` bundle) get vendored into every `yam`
  install by default, beyond the host's own native triplet.
