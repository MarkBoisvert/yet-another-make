# Release & Distribution Layout

## Target Distribution Channels

* **Linux**: Native System Packages (RPM, DEB), Canonical Snap, and Local User Space ($HOME/.yam/).
* **Windows**: Flat Application Directory (C:\Program Files\YAM\ or %LOCALAPPDATA%\YAM\).
* **macOS**: Apple Disk Image (.dmg) and Homebrew archive payload.
* **All platforms, bare binary**: crates.io (`cargo install` builds from source;
  `cargo binstall` downloads a prebuilt binary) and the archives attached to each
  GitHub Release. These install `yam` alone, with no bundled toolchain or target triplets;
  see [Bare-Binary Installs](#2-bare-binary-installs-cratesio-and-release-archives).
  They're the only channels published so far (since 0.0.2).

## Target Layout Structures by Operating System

### 1. Linux & macOS (Namespaced FHS Hierarchy)

The destination directory anchor (root) changes dynamically based on your chosen distribution channel: 

* **DEB / RPM Packages**: root maps directly to /usr (System package manager standard).
* **Manual Admin Install**: root maps to /usr/local.
* **Isolated User Install**: root maps explicitly to $HOME/.yam/.

#### Linux: System/Core Layout Tree (Read-Only / Pre-Bundled)

A bundled install carries the release's default toolchain and its host target
triplet, already installed. The toolchain is a normal LLVM install prefix under
`libexec/yam/`, in the same layout as a toolchain in user space. Installed target
triplets sit under `lib/yam/<toolchain-version>/<triplet>/`. Which other triplets a
bundled install pre-installs is still open ([toolchains.md](toolchains.md)).

**No target triplet ever contains precompiled `std.pcm`/`std.compat.pcm`,
including the host's own.** Those compile locally as an ordinary build
artifact inside each project's own build directory (~2s, negligible — see
`toolchains/docs/targets.md`'s "Measured build costs" and "Implication"
for why caching them isn't just unnecessary but actively counterproductive
given how flag-sensitive a `.pcm`'s module interface format is). Within a
build directory, `std.pcm` is staleness-tracked like any object file and
rebuilt only when its exact inputs change (see [toolchains.md](toolchains.md)).

```text
root/
├── bin/                                # Global User-Facing Entry Points
│   └── yam                             # Main orchestrator binary
│
├── libexec/
│   └── yam/                            # The bundled default toolchain: an LLVM install prefix
│       ├── bin/                        # clang, clang++, lld, clang-scan-deps, llvm-ar, clangd, ...
│       ├── lib/clang/22/include/       # Clang resource headers
│       ├── src/                        # runtime sources and build recipes, for `yam target install`
│       ├── libc/                       # libc headers, glibc's symbol table, musl and mingw-w64 sources
│       └── yam-toolchain.json          # version, supported glibc versions, default glibc
│
└── lib/
    └── yam/
        └── 22.1.8-1/                   # Target triplets installed for this toolchain
            └── x86_64-linux-gnu/       # The host's triplet, pre-installed
                ├── libcxx/
                │   ├── include/c++/v1/ # libc++ headers, with this triplet's __config_site
                │   ├── lib/            # libc++.a, libc++abi.a, libunwind.a, libc++.modules.json
                │   └── share/libc++/v1/  # std.cppm, std.compat.cppm
                │       # No modules/ dir: std.pcm/std.compat.pcm are never
                │       # bundled; always compiled into each project's build dir
                └── compiler-rt/        # builtins, crtbegin/crtend, sanitizers, libFuzzer, profile
```

The toolchains repo's `docs/architecture.md` and `docs/targets.md` give the exact
contents.

#### Linux: User Extension Layout Tree (Write-Space)

`yam toolchain install` and `yam target install` write into a user-owned directory
in the user's home folder, never into the read-only system paths, so unprivileged
installs never touch the system tree. A build never installs anything into it
([toolchains.md](toolchains.md)).

```text
$HOME/
└── .yam/
    ├── toolchain/
    │   └── 23.1.0-1/                   # Installed via `yam toolchain install <version>`; same layout as libexec/yam/
    └── targets/
        ├── 23.1.0-1/                   # Target triplets built with toolchain 23.1.0-1
        │   ├── x86_64-linux-gnu/       # Installed with the toolchain (the host's triplet)
        │   └── aarch64-linux-gnu/      # Installed via `yam target install aarch64-linux-gnu`
        │       ├── libcxx/
        │       └── compiler-rt/
        └── stubs/
            └── aarch64-linux-gnu/
                └── 2.28/               # glibc link stubs, generated on first use; shared by all toolchains
```

`yam toolchain install <version>` / `yam toolchain update` fetches a toolchain
artifact (`ghcr.io/yet-another-make/toolchains`) for the current host platform (see
[toolchains.md](toolchains.md)) into this directory, and installs the host's target
triplet for it. Installed target triplets are kept per toolchain version, so
switching toolchains never leaves a stale `libc++.a` in use, and two projects pinned
to different toolchains share the machine without rebuilding anything. A triplet
installed for the old toolchain isn't used by the new one; `yam target list` shows
what each toolchain has. `std.pcm`/`std.compat.pcm` need nothing here — they're never
cached outside a project's build directory, and their staleness key includes the
compiler identity, so the next build after a toolchain switch rebuilds them
automatically (see toolchains.md).

#### macOS: Distribution Layout

macOS is not a true FHS platform, so the "root" from the table above is reached differently depending on channel, but both channels converge on the same namespaced tree shown in the Linux System/Core Layout Tree above:

* **Homebrew**: The formula stages files into a version-scoped Cellar directory (`/usr/local/Cellar/yam/<version>/` on Intel, `/opt/homebrew/Cellar/yam/<version>/` on Apple Silicon), and Homebrew symlinks that payload's `bin/`, `libexec/`, and `lib/` into the corresponding Homebrew prefix — equivalent to the Linux **Manual Admin Install** root (`/usr/local`).
* **.dmg**: The disk image mounts a payload with the same `bin/`, `libexec/yam/`, and `lib/yam/` tree, installed by the user to their prefix of choice (defaulting to `/usr/local`) or to `$HOME/.yam/` for an isolated install, matching the Linux **Isolated User Install** case.
* **Code signing & notarization**: Both the `yam` binary and the bundled `clang`/`lld`/`lldb` executables inside the `.dmg` must be signed with a Developer ID and notarized before distribution, or Gatekeeper will block first launch. This is a separate signing operation from the `toolchains` repo's own signing of its published toolchain artifacts (see `toolchains/docs/ci.md`) — `yam`'s release process re-signs the final bundle it assembles, it doesn't rely on the toolchain artifact's signature propagating through.

Installed target triplets and toolchain versions on macOS follow the identical `$HOME/.yam/targets/<toolchain-version>/<triplet>/` and `$HOME/.yam/toolchain/<version>/` layout described in the Linux User Extension Layout Tree above. macOS target triplets ship no SDK: they use the one from the Xcode Command Line Tools ([toolchains.md](toolchains.md)).

### 2. Windows Deployment Structure (Unified Root Layout)

Windows distributions skip the libexec and lib/yam/ hierarchies to conform to native platform conventions and dynamic library linking (.dll) lookup behaviors. All core host tools execute from a single flat folder alongside the main program entry point. Writable target extensions map to local application data storage profiles to avoid corporate network roaming bottlenecks. 

#### Windows: System/Core Layout Tree (Read-Only / Pre-Bundled)

The same contents as on Linux, flattened: the toolchain's `bin\` tools sit beside
`yam.exe`, and installed target triplets go under `targets\<toolchain-version>\`.

```text
root\ (C:\Program Files\YAM\ or %LOCALAPPDATA%\YAM\)
├── yam.exe                             # Main orchestrator entry point
├── clang.exe, clang++.exe, lld.exe, clang-scan-deps.exe, llvm-ar.exe, clangd.exe, ...
├── lib\clang\22\include\              # Clang resource headers
├── src\, libc\                         # runtime sources, recipes, libc headers and sources
├── yam-toolchain.json
└── targets\
    └── 22.1.8-1\
        └── x86_64-windows-mingw_ucrt\  # The host's triplet, pre-installed
            ├── libcxx\
            └── compiler-rt\
```

An MSVC-ABI triplet (`x86_64-windows-msvc`) uses the Windows SDK and the MSVC STL
from Visual Studio or the Build Tools, which can't be redistributed
([toolchains.md](toolchains.md)).

#### Windows: User Extension Layout Tree (Write-Space)

As on Linux/macOS, `yam toolchain install` and `yam target install` write here, never
into C:\Program Files\, to avoid administrative UAC permission blocks. This location
must be resolved via the %LOCALAPPDATA% environment variable rather than a hardcoded
path — using %APPDATA% instead would incorrectly place installs in the roaming
profile.

```text
%LOCALAPPDATA%\ (C:\Users\<Username>\AppData\Local\)
└── YAM\
    ├── toolchain\
    │   └── 23.1.0-1\                   # Via `yam toolchain install <version>`
    └── targets\
        ├── 23.1.0-1\
        │   └── aarch64-linux-gnu\      # Via `yam target install aarch64-linux-gnu`
        └── stubs\
```

## Packaging & Execution Mechanics

### 1. Two-Tier Path Resolution Fallback Rule

To bridge pre-bundled installs and user installs, the yam binary resolves **both toolchain lookups and installed-target-triplet lookups** using a precise lookup sequence: 

1. **Check User Space First**: 

  * On *Linux/macOS*: Verify if a target triplet is installed at $HOME/.yam/targets/<toolchain-version>/<triplet>, or a toolchain version at $HOME/.yam/toolchain/<version>.
  * On *Windows*: Verify if a target triplet is installed at %LOCALAPPDATA%\YAM\targets\<toolchain-version>\<triplet>, or a toolchain version at %LOCALAPPDATA%\YAM\toolchain\<version>.
  * If present, this explicitly overrides system paths, allowing for local target and toolchain updates.
2. **Fallback to Relative Execution Location Second**: 

  * On *Linux/macOS*: Compute path relative to yam's active binary folder at ../lib/yam/<toolchain-version>/<triplet> (target triplets) or ../libexec/yam (toolchain — the bundled default).
  * On *Windows*: Compute path relative to yam.exe's active binary folder at .\targets\<toolchain-version>\<triplet> (target triplets) or the flat root itself (toolchain — the bundled default).
  * This guarantees that the default toolchain and host target triplet map instantly out of the box for every channel that bundles them. A bare-binary install bundles nothing, so this tier finds nothing there; see below.

### 2. Bare-Binary Installs: crates.io and Release Archives

`cargo install yet-another-make` and `cargo binstall yet-another-make` put `yam` in
Cargo's bin directory (`~/.cargo/bin/`, or `%USERPROFILE%\.cargo\bin\` on
Windows), and a GitHub Release archive holds only `yam` plus its README and
licenses. None of them can carry the toolchain or installed target triplets: crates.io limits a
crate's size, and `cargo install` only places binaries. So a bare-binary install
has no system tree, and the two-tier rule behaves like this:

1. **Tier 1, user space, works as usual.** `$HOME/.yam/` (Linux, macOS) or
   `%LOCALAPPDATA%\YAM\` (Windows) holds the toolchains and installed target triplets, with the same
   layout as the User Extension Layout Trees above.
2. **Tier 2, relative to the binary, finds nothing.** From `~/.cargo/bin/yam` it
   looks at `~/.cargo/libexec/yam/` and `~/.cargo/lib/yam/<toolchain-version>/<triplet>/`, which
   Cargo never creates. On Windows the flat root is Cargo's bin directory itself,
   which holds Cargo's and rustup's own executables, not Clang. Not finding anything
   there isn't an error; resolution simply moves on.

**Nothing is bundled, so the user installs the toolchain once, and that installs the
host's target triplet too.**
* **Toolchain: installed explicitly, never by a build.** Installing or switching a
  compiler is a deliberate action (toolchains.md's "`yam toolchain` command
  surface"), and a build that quietly downloaded a whole toolchain would surprise
  users, and fail or stall in CI, offline and on metered connections. When neither
  tier has a toolchain, the build stops before compiling anything:

  ```text
  error: no toolchain is installed

  help: run `yam toolchain install` to install the default toolchain (<version>)
  ```

  `yam toolchain install` with no version installs the release's default
  toolchain into `$HOME/.yam/toolchain/<version>/` (or
  `%LOCALAPPDATA%\YAM\toolchain\<version>\`), and later builds find it in tier 1.
  Each `yam` release pins its default as a version and digest
  ([toolchains.md](toolchains.md)'s "What a `yam` release pins"). Whether `YAM_CXX` stays as an
  explicit escape hatch to a system Clang is decided with #30 and #32.
* **Host target triplet: installed with the toolchain.** `yam toolchain install`
  builds the host's runtimes with the new toolchain and installs them under
  `$HOME/.yam/targets/<version>/<triplet>/` (or the `%LOCALAPPDATA%` equivalent), so
  native builds need nothing else. This needs no network beyond the toolchain
  download: the toolchain carries the sources. It takes time once (libc++ was
  estimated at ~20-30s, plus compiler-rt; not measured). Other target triplets are
  added with `yam target install <triplet>`, and a build that needs one that isn't
  installed stops with a `help:` naming that command.

This also answers toolchains.md's bootstrap question for these channels: `yam` is
already installed, so the user runs `yam toolchain install` once, and the hint
says so. The question stays open for the bundled channels.

**Upgrading and removing.** `cargo install` (or `cargo binstall`) replaces only the
binary. Toolchains and installed target triplets in user space are kept across `yam` upgrades. If the
new release pins a different default toolchain, builds keep using an installed one
until the user runs `yam toolchain install` or `yam toolchain update`; how a build
reports that a newer default exists is part of #30. `cargo uninstall yet-another-make` removes only the binary as well, so
removing `$HOME/.yam/` (or `%LOCALAPPDATA%\YAM\`) is a separate, manual step.

**Until M3 (#30, #32).** `yam` doesn't install toolchains yet. Every channel uses the
system Clang found through `YAM_CXX` or `PATH`, as the README's Requirements section
describes.

### 3. Snap Packaging Restrictions

When packaging for Canonical Snap channels, the snap must use **classic confinement** — the toolchain compiles and links to arbitrary user-chosen output paths outside the snap sandbox, which strict confinement's filesystem isolation would break. Paths under lib/ and libexec/ must still enforce strict confinement rules for the snap's own read-only assets. Fallbacks should read dynamically from the $SNAP and $SNAP_USER_DATA environment variables to cleanly map read-only system assets vs. writable installed toolchains and target triplets. 

### 4. Automated Orchestration

Packaging is driven by the GitHub Actions release workflow on a `v*` tag (`.github/workflows/release.yml`, #8). That workflow builds the `yam` binaries (static musl on Linux), attaches the bare-binary archives to the GitHub Release, and publishes the crate to crates.io. The native packages described above (RPM, DEB, Snap, .dmg and the Homebrew payload, and the Windows flat layout) are assembled from those binaries in the same workflow. The bundled default toolchain is not built here: it's pulled from the `toolchains` repo's OCI artifacts, described in [toolchains.md](toolchains.md). The workflow then installs the host's target triplet with that toolchain, the same way `yam toolchain install` does, and bundles the result.
