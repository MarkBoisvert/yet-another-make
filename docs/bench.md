# Benchmarks

yam's performance gates (#28, see [build.md](build.md#performance-gates)) are measured
with the `bench` workspace member. This page records the results, starting with the
CMake + ninja baseline that yam has to beat.

## Running

```sh
cargo run -p bench --release -- run      # every scenario × style × size; hours
cargo run -p bench --release -- report   # print the tables below
```

- **Projects:** `bench run` generates its projects in `target/bench/` (`bench gen`,
  #18), configures CMake + ninja (`bench configure`), and builds each project once so
  every scenario starts up to date.
- **Timing:** it times each scenario with `hyperfine`, using `--prepare` to apply the
  scenario's edit (`bench edit`) or, for `cold`, to clean before each run.
- **Saving and resuming:** results are saved to `target/bench/results.json` after
  every measurement. Cells already there are skipped, so a run can be stopped and
  resumed.
- **Narrowing a run:** `--styles`, `--sizes`, `--scenarios` and `--jobs` pick a subset.
- **Timing yam:** `--yam <path>` adds a `yam build` column, run with the same `-j` as
  the other tools. It rebuilds only stale outputs (#24), in parallel (#25).

## Method

- **Same sources for both tools.** Each project is one source tree with both a
  `Yam.toml` and a `CMakeLists.txt`.
- **Two styles over the same seeded graph:**
  - **modules:** `.cppm` + `.cpp`, `import std`, C++26
  - **legacy:** `.hpp` + `.cpp`, C++17
- **Graph shape:** 8 layers above a root unit, with each unit depending on 3 units of
  the layer below.
- **Same build configuration everywhere:**
  - the same `clang++` and libc++
  - Debug flags
  - `-j` set to the number of cores for every tool
- **Which tool each scenario is timed with:**
  - `noop` and `touch` are timed with `ninja` alone, because their gates compare
    against it. `noop` is timed with `cmake --build` as well.
  - Every other scenario is timed with `cmake --build`, which includes CMake's own
    regeneration check and reconfigures when `add-unit` changes `CMakeLists.txt`.
- **Runs:** 5 per cell. The heavy scenarios (`cold`, `touch`, `mid-iface`,
  `root-iface`) get 2 runs at 1k units and above, which keeps the whole grid to a
  few hours.
- **Catch-up builds.** Every tool builds the same source tree, and `bench edit`
  flips a marker back and forth, so the edits timed for one tool leave the others
  behind. Before each cell, `bench run` brings that tool up to date with one untimed
  build (`cmake --build` for both ninja cells). Without it, a tool's first timed run
  also rebuilt the previous cell's edits, or, after an odd number of flips, found
  the contents it last built and compiled nothing: a free run for a
  content-hashing tool like yam (#28).

| Scenario | Change | Expected rebuild |
|---|---|---|
| `cold` | clean build | everything |
| `noop` | nothing | nothing |
| `touch` | root interface mtime only | everything for ninja; nothing for a content-hashing tool |
| `leaf-impl` | one leaf function body | 1 TU + link |
| `leaf-iface` | one leaf interface | the leaf and `main` |
| `impl-1pct` / `impl-10pct` | function bodies in 1% / 10% of units | 1% / 10% of TUs |
| `mid-iface` | interface with the median dependent count | about half |
| `root-iface` | the interface everything depends on | everything |
| `add-unit` | a new unit used by `main` | the new unit and `main` (CMake reconfigures) |

## No-op profile (#27)

Measured on 2026-11-27 with `hyperfine -N` (30–40 runs) on 1k-unit projects, on the
same laptop as the baseline (ext4 under WSL2). There's no `perf` on this machine, so
the breakdown comes from timing each phase of `yam build`.

| No-op, 1k units | before #27 | after #27 | `ninja` alone (baseline) |
|---|---|---|---|
| modules | 666 ms | 27 ms | 54 ms |
| legacy | 110 ms | 29 ms | 35 ms |

Where the time went, and what changed:
- **Modules staleness, ~620 ms:** every compile listed every compiled interface below
  it as an input, and most files sit above most of the graph. Now only direct
  imports are inputs (see [build.md](build.md#staleness--decided-24)).
- **Toolchain discovery, ~36 ms:** three process spawns on every build. Now cached in
  the state file behind a fingerprint, which takes about 0.1 ms to check.
- **Legacy scan keys, ~35 ms:** each no-op read and hashed every source and header,
  and built each object's key from ~130 headers at a time. That's 130k lookups at
  1k units, each allocating a path, plus four small blake3 updates per header. Now
  the hashes come from the output record's stat table, each header is looked up
  once per build, and each key is hashed in one call.
- **Per-input allocations:** freshness checks no longer copy each object's header
  list or allocate a string to look up each path.

What's left at 1k units: loading the state file (~3–5 ms), the source walk and
validation (~1 ms), scan-key checks (~5–9 ms), and the graph walk (~12–16 ms). About
5 ms of that is `stat` calls, now done in parallel (see
[Tuning for static musl + mimalloc](#tuning-for-static-musl--mimalloc-67)).

### Allocator

All four builds of the same code, timed in one `hyperfine` run per project so they
share the machine's conditions:

| No-op, 1k units | glibc | glibc + mimalloc | musl (static) | musl + mimalloc |
|---|---|---|---|---|
| modules | 31.7 ms ± 6.2 | 26.3 ms ± 1.0 | 50.0 ms ± 3.9 | 37.9 ms ± 1.0 |
| legacy | 36.5 ms ± 2.0 | 29.4 ms ± 0.7 | 83.6 ms ± 7.5 | 52.2 ms ± 2.3 |

- **Linux:** mimalloc wins with both C libraries, by 17–19% over glibc's allocator
  and 24–38% over musl's. So it stays on every target.
- **The static musl build was slower even with mimalloc:** 44% slower than glibc on
  modules and 78% on legacy, nearly all of it user-space CPU. #65 found and mostly
  fixed the cause; see below.
- **macOS and Windows** haven't been measured yet.

### musl and header paths (#65)

`samply` profiles of 100 legacy 1k no-op builds showed where musl lost: its generic
`memcpy` and `memcmp` took 37% of CPU time, against about 10% for glibc's SIMD
versions. Most of those calls came from handling header paths as strings, about 130k
per no-op build: joining each onto the project root, comparing it as a map key,
copying it into scan keys, and copying it out of the state file. #65 interns header
paths, so each header is resolved once per build and every file that includes it
refers to it by id.

All four binaries were timed in one `hyperfine` run per project (with mimalloc):

| No-op, 1k units | glibc, #27 | glibc, #65 | musl, #27 | musl, #65 | `ninja` alone |
|---|---|---|---|---|---|
| legacy | 27.1 ms ± 0.9 | 16.5 ms ± 0.6 | 61.6 ms ± 5.9 | 22.2 ms ± 0.7 | 35 ms |
| modules | 26.4 ms ± 0.8 | 25.5 ms ± 0.7 | 38.5 ms ± 1.8 | 37.4 ms ± 1.1 | 54 ms |

- **musl now beats ninja in both styles at 1k units.**
- **Modules didn't move:** those projects have no headers. Their remaining musl gap
  comes from hashing each compile command in many small blake3 updates, rebuilding
  target directory paths per node, formatting compiler arguments, and `stat` calls.
  The next section fixes those.

### Tuning for static musl + mimalloc (#67)

Static musl + mimalloc is the Linux release build (#8), so it's what these numbers
are tuned for. musl's `memcpy` is `rep movsq` for every size and its `memcmp` is a
byte loop, so each small copy or compare costs far more than with glibc's SIMD
versions. The fix is to make fewer of them, which helps glibc as well. Profiles of
the musl build pointed to three changes:
- **A fresh compile isn't put together.** Each no-op compile check built the whole
  `clang++` command (about ten path joins and `format!` calls, each argument copied
  into a `CString`) and hashed it in ~40 small blake3 updates. Now each target's
  shared flags are built and hashed once, each file's paths are joined and interned
  once, and a check hashes only the file's last few arguments, mostly as constant
  runs. The command is only built for a file that runs.
- **One `stat` per file per build.** Each object and `.pcm` was `stat`ed twice, once
  as a compile's output and again as an input. A modules no-op made 8,052 `stat`
  calls; now it makes about 5,000.
- **Parallel `stat`:** before the scan, every file the recorded outputs name is
  `stat`ed on up to 8 threads. This saved about 1.3 ms at 1k units; more than 8
  threads measured no faster.

mimalloc's setup of fresh pages is 13–15% of the musl profile. Turning off
transparent huge pages (`MIMALLOC_ALLOW_THP=0`) cut resident memory from 37 MB to
13 MB but didn't change the time, so mimalloc keeps its defaults.

The same four binaries (before is #65), timed together, median of three
`hyperfine` rounds of 50 runs each:

| No-op, 1k units | glibc, before | glibc, after | musl, before | musl, after | `ninja` alone |
|---|---|---|---|---|---|
| legacy | 18.6 ms | 14.1 ms | 23.1 ms | 15.7 ms | 35 ms |
| modules | 27.4 ms | 17.6 ms | 39.7 ms | 20.9 ms | 54 ms |

- **musl is now within 11–19% of glibc,** down from 24–45%, and at 39–45% of
  ninja's no-op time.
- **Every scenario rebuilds the same files as before:** `touch`, `leaf-impl`,
  `leaf-iface`, `impl-1pct`, `mid-iface` and `add-unit` each compiled the same
  count with the old and new binaries, in both styles, and the build after each
  compiled nothing. Existing build state carries over without a rebuild.
- **What's left in the musl profile:** `stat` (~21%), mimalloc's fresh pages
  (~14%), decoding the state file's strings, and the remaining small copies.


### Strings, ids, hashes, buffers and huge pages (#69)

The #67 profile still showed musl's `memcpy` and `memcmp` at about 17% of a modules
no-op, roughly the whole gap to glibc. These changes remove most of those calls,
and the rest of the time they save helps glibc too:
- **String tables in one buffer.** The output record's paths and the header names
  are each one buffer plus end offsets, in memory and in the state file (format
  v3). Loading the ~10k paths of a 1k-unit project is one copy, not an allocation
  and a copy per path.
- **Records keyed by path id.** Output entries and header entries are found by
  integer path id instead of by path string, and `seen` is a vector by id.
- **Smaller command hashes.** Each target hashes its per-file compile arguments
  once, with placeholders, so a file adds only its relative path and module name.
  Archive and link hashes skip the object list, which is already compared as their
  inputs.
- **Prefetch workers that don't allocate.** After the above, a third of mimalloc's
  fresh-page setup was the prefetch threads: each allocated its own results, so
  mimalloc set up a heap per thread. They now write into slices allocated up front.
- **Prefetch alongside startup.** The `stat`s start right after the state file
  loads and run while the main thread reads the manifest, walks the sources and
  resolves the targets, rather than while it waits. The toolchain check stays after
  the project's own checks, so a broken toolchain can't hide a project error.
- **A few large buffers.** Every output's inputs share one buffer, as do every
  object's header ids, each allocated once at its final size; growing them as they
  filled moved them into fresh memory each time. Scan results' module names are
  shared, so each distinct name is allocated once.
- **No transparent huge pages** (mimalloc's `no_thp` feature). A no-op touches
  about 10 MB, but with huge pages that became 30–40 MB of 2 MiB pages the kernel
  had to zero, and small layout changes moved it by 10 MB either way. Resident
  memory is now about 10 MB. Only mimalloc's own `madvise` is dropped, so the
  compilers yam starts keep the system's setting.

The format change and the new hashes mean one full rebuild after upgrading.

`main` after #67 against this change, median of three `hyperfine` rounds of 50
runs:

| No-op, 1k units | glibc, before | glibc, after | musl, before | musl, after | `ninja` alone |
|---|---|---|---|---|---|
| legacy | 14.2 ms | 11.7 ms | 15.5 ms | 11.7 ms | 35 ms |
| modules | 16.9 ms | 11.3 ms | 20.0 ms | 11.4 ms | 54 ms |

- **musl is within 0–6% of glibc,** from 9–18% slower before. This run had them
  level (11.7 vs 11.7 ms legacy, 11.4 vs 11.3 ms modules); a second run of four
  rounds had glibc ahead by 0.6–0.7 ms (11.3 vs 11.9 ms legacy, 11.0 vs 11.7 ms
  modules). musl takes 21–34% of ninja's no-op time, and its CPU time fell from
  11.7 to 7.1 ms on modules.
- **The rest of the gap is user-space CPU:** 7.9–8.4 ms for musl against 6.1–7.0 ms
  for glibc, with system time about equal. musl's slow small `memcpy`/`memcmp`
  still show; its faster startup (no dynamic loader, about 0.5 ms) offsets part of
  that.
- **Roughly what each part saved on musl modules,** from runs in between: the string
  tables, ids and hashes 19.2 → 13.9 ms; the allocation-free workers about 0.9 ms
  of that again; running the prefetch alongside startup about 1 ms more; the
  buffers about 1 ms more.
- **The buffers and `no_thp` only pay together.** With huge pages on, the buffers
  measured no faster: their memory landed in about 10 MB more huge pages, which cost
  as much as they saved. With huge pages off (four rounds), the buffers beat the
  version without them in every case: 12.8 → 11.8 ms on musl modules, 12.3 → 11.9 ms
  on musl legacy, and 0.4–0.5 ms on glibc. Turning huge pages off without the
  buffers changed nothing (12.8 ms on musl modules either way).
- **Every scenario rebuilds the same files as before:** `touch`, `leaf-impl`,
  `leaf-iface`, `impl-1pct`, `mid-iface` and `add-unit` compiled the same counts
  with the old and new binaries, in both styles, and the build after each compiled
  nothing.
- **Tried and dropped:** a 64 KiB stack for the prefetch workers (musl unmaps
  every exited thread's stack; glibc reuses them) made no measurable difference.
- **What's left:** `stat` calls, which cost the same with either C library, and
  setting up the memory a no-op build needs.

### Installed toolchains (#30)

A build now uses an installed toolchain rather than one from `PATH`, so it checks other
files, and the binary grew from 3.8 to 8.0 MB (musl), most of it TLS for
`yam toolchain install`. No-op builds of 1,000 units with `main` (7313d5f) and with this
change, each with its own copy of the project:

| Style | C library | main | #30 |
|---|---|---|---|
| modules | musl | 10.96 ms | 11.07 ms |
| modules | glibc | 10.18 ms | 10.13 ms |
| legacy | musl | 8.04 ms | 8.31 ms |
| legacy | glibc | 7.69 ms | 7.85 ms |

- **How:** `hyperfine -N -w 10 -r 40`, all four binaries of a style in one invocation,
  median of three rounds' medians, load under 2. Standard deviations were 0.2–0.7 ms.
- **Legacy on musl is up to 0.3 ms slower.** Three more rounds of 100 runs, in the
  opposite order, gave +0.28, +0.31 and −0.02 ms. Starting the larger binary accounts for
  0.08 ms of it (`yam --version`: 0.49 → 0.57 ms). The rest wasn't tracked down.
- **Rustls's `ring` backend would make the binary 5.8 MB,** but rustls has deprecated it.
- **Every scenario rebuilds the same files as before:** `touch`, `leaf-impl`,
  `leaf-iface`, `impl-1pct`, `mid-iface` and `add-unit` compiled the same counts in both
  styles. Their times aren't comparable: `main` used Homebrew's Clang 23.1.7 and this
  change `llvm-23.1.6-1`.

## Edit builds against `cmake --build` (#28)

A first pass of every scenario at 100 units (one round of 5 runs, static musl) had
yam far ahead on `noop` (2.5 ms legacy, 3.0 ms modules, against 7.3 and 8.1 ms for
ninja) and `touch` (3.6 and 4.2 ms, against 10.0 and 4.0 s), but behind
`cmake --build` on every legacy edit scenario. Tracing a legacy `leaf-impl` build
with `strace -f -tt` showed two costs that CMake + ninja don't have:
- **A scan of a C++17 project.** yam ran `clang-scan-deps` on each changed file,
  although below C++20 a file can't declare or import a module. One file's scan
  took 34.2 ms ± 1.3 ms (`hyperfine -N -w 3 -r 20` on the command yam ran). Now
  a project below C++20 is never scanned.
- **Reading back the archive.** After rebuilding `libunits.a` (205 MB at 1k legacy
  units), the link's staleness check read it whole (70 ms in `read` alone, under
  `strace`) and hashed it. Now yam records a hash derived from the archive's
  command and its objects' hashes, with the archive's new stat; see
  [build.md](build.md#staleness--decided-24). The archive grows with the project,
  so a faster hash wouldn't have kept up.

Each change was built alone and together, and every binary was timed on its own
copy of each 1k-unit project (built once first, at paths of the same length), in
one `hyperfine -N` invocation per row (`-w 5 -r 40` for `leaf-impl`, `-w 10 -r 50`
for `noop`). Medians of three rounds, taken when the 1-minute load was below 2:

| 1k units, wall (user + sys) | musl | glibc |
|---|---|---|
| legacy `leaf-impl`, `main` | 756 ms (521 + 236) | 752 ms (511 + 238) |
| scan skip alone | 705 ms (473 + 230) | 693 ms (464 + 227) |
| derived archive hash alone | 617 ms (452 + 164) | 614 ms (447 + 165) |
| both | **582 ms** (427 + 153) | **572 ms** (420 + 151) |
| `cmake --build` | 603 ms (442 + 159) | |
| modules `leaf-impl`, `main` | 534 ms (296 + 236) | 552 ms (306 + 245) |
| both | **413 ms** (249 + 164) | **425 ms** (257 + 171) |
| `cmake --build` | 838 ms (588 + 247) | |

- **Legacy `leaf-impl` is level with `cmake --build`:** 21 ms ahead on musl and
  31 ms on glibc, about one σ (20–30 ms), so not yet a clear win.
- **The two changes roughly add up:** about 50 ms from the scan, about 140 ms from
  the archive, and 174 ms together on musl.
- **Modules gain from the archive alone,** since its files are still scanned: they
  now take half of CMake's time.
- **The system time** that yam spent over CMake (236 against 159 ms) was the
  archive read.

No-op builds, the same binaries and rounds:

| No-op, 1k units | musl, `main` | musl, after | glibc, `main` | glibc, after | `ninja` alone |
|---|---|---|---|---|---|
| legacy | 11.8 ms | 8.8 ms | 12.8 ms | 8.5 ms | 22.6 ms |
| modules | 11.5 ms | 11.6 ms | 10.7 ms | 10.6 ms | 52.2 ms |

- **Legacy no-ops are 3–4 ms faster:** they no longer look up a scan cache entry
  per file. A separate run of three rounds with the scan skip alone measured the
  same (11.5 → 8.6 ms on musl, 11.1 → 8.2 ms on glibc).
- **Modules didn't move,** as expected: their scans are unchanged, and a no-op
  rebuilds no archive.

The heavy cells that looked close in the first pass, at 100 units, each tool on its
own copy, median of three rounds (`-w 2 -r 10` and `-w 1 -r 8`), static musl:

| 100 units | yam | `cmake --build` |
|---|---|---|
| modules `mid-iface` | 2.18 s ± 0.31 | 2.46 s ± 0.08 |
| legacy `root-iface` | 8.45 s ± 0.90 | 8.91 s ± 0.16 |

Both are ahead, but yam's spread is several times CMake's. The first pass's
`mid-iface` gap (3.08 against 2.65 s) came from timing on a busy machine, and its
`root-iface` gap (12.75 s ± 1.66) is within that spread. Why yam's heavy builds
vary more isn't measured yet.

- **Every scenario rebuilds the same files as before:** `touch`, `leaf-impl`,
  `leaf-iface`, `impl-1pct`, `mid-iface` and `add-unit` ran the same number of
  compiles, archives and links with the old and new binaries, both C libraries and
  both styles, at 100 units, and the build after each ran nothing. The state
  format doesn't change, so upgrading rebuilds nothing.
- **Not measured:** sizes other than those above, and macOS and Windows. Both
  changes are platform-neutral.

## Full grid, yam d834610 (#28)

Measured on 2026-11-27/28 with `bench run --yam`, static musl yam built from
`d834610`, every scenario × style × size, all three tools in one session on the
same laptop as the baseline (clang 23.1.6 and CMake 4.5.0 now, so the
[baseline](#baseline-cmake--ninja) numbers below aren't comparable cell for cell).
Each cell starts with a catch-up build (see [Method](#method)).

**The gates:**
- **`noop` and `touch` against `ninja` alone: passed everywhere,** by 2–6× on no-op
  (154 ms against 440 ms at legacy 10k; 196 ms against 1.15 s at modules 10k), and
  by 1,000× or more on `touch`, which rebuilds nothing.
- **Edit scenarios against `cmake --build`:** modules pass everywhere except 100
  `root-iface` (+3.8%, 0.67σ), often by a wide margin: at 10k, `leaf-impl` takes
  3.87 s against 21.67 s and `add-unit` 5.39 s against 30.89 s. Legacy passes or
  ties at 100 and 1k, every gap there within one σ (at most +1.5%).
- **Not yet passed: legacy at 10k.** `impl-10pct` (+4.9%, 1.24σ, n=5) and
  `mid-iface` (+4.0%, 1.79σ, n=2) are the only cells in the grid beyond one σ.
  `leaf-iface` (+10.6%) and `add-unit` (+4.6%) are within the noise of CMake's
  ±0.8–1.0 s, and `root-iface` is +0.5%. These builds are dominated by the
  compiles both tools run, so yam's extra seconds are per-step overhead at scale.
  A profile traced it to depfile parsing, fixed in `7a0764c`; see
  [below](#depfile-parsing-and-the-legacy-10k-grid-yam-7a0764c-28).
- **`cold` (not gated):** yam is level on legacy and 9–18% faster on modules
  (492 s against 597 s at 10k).
- **Noise:** heavy cells at 1k+ have 2 runs and the 10k small-edit cells vary by up
  to ±1.5 s, so a cell within one σ is a tie, not a result either way.
- **Raw data:**
  [`bench/results/2026-11-28-i7-1260P.json`](../bench/results/2026-11-28-i7-1260P.json).

| | |
|---|---|
| clang++ | /home/linuxbrew/.linuxbrew/bin/clang++ (23.1.6) |
| cmake | cmake version 4.5.0 |
| cores | 12 |
| cpu | 12th Gen Intel(R) Core(TM) i7-1260P |
| hyperfine | hyperfine 1.18.0 |
| jobs | 12 |
| memory | 11 GiB |
| ninja | 1.13.2 |
| os | Linux 6.18.58.1-microsoft-standard-WSL2 x86_64 |

#### legacy — 100 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 9.57 s ± 102 ms (n=5) | 9.29 s ± 435 ms (n=5) |
| `noop` | 4.1 ms ± 0.2 ms (n=5) | 8.8 ms ± 0.1 ms (n=5) | 1.9 ms ± 0.2 ms (n=5) |
| `touch` | 8.61 s ± 34 ms (n=5) | — | 2.6 ms ± 0.1 ms (n=5) |
| `leaf-impl` | — | 423 ms ± 39 ms (n=5) | 346 ms ± 3.3 ms (n=5) |
| `leaf-iface` | — | 393 ms ± 2.0 ms (n=5) | 395 ms ± 33 ms (n=5) |
| `impl-1pct` | — | 351 ms ± 5.0 ms (n=5) | 342 ms ± 20 ms (n=5) |
| `impl-10pct` | — | 944 ms ± 17 ms (n=5) | 943 ms ± 22 ms (n=5) |
| `mid-iface` | — | 4.67 s ± 78 ms (n=5) | 4.68 s ± 87 ms (n=5) |
| `root-iface` | — | 9.26 s ± 280 ms (n=5) | 9.39 s ± 227 ms (n=5) |
| `add-unit` | — | 423 ms ± 9.7 ms (n=5) | 390 ms ± 12 ms (n=5) |

#### legacy — 1000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 97.47 s ± 252 ms (n=2) | 97.60 s ± 132 ms (n=2) |
| `noop` | 26 ms ± 0.4 ms (n=5) | 38 ms ± 4.3 ms (n=5) | 10.0 ms ± 0.1 ms (n=5) |
| `touch` | 99.77 s ± 516 ms (n=2) | — | 17 ms ± 0.4 ms (n=2) |
| `leaf-impl` | — | 618 ms ± 15 ms (n=5) | 603 ms ± 29 ms (n=5) |
| `leaf-iface` | — | 670 ms ± 7.4 ms (n=5) | 649 ms ± 7.0 ms (n=5) |
| `impl-1pct` | — | 1.26 s ± 22 ms (n=5) | 1.25 s ± 5.1 ms (n=5) |
| `impl-10pct` | — | 10.31 s ± 275 ms (n=5) | 10.09 s ± 108 ms (n=5) |
| `mid-iface` | — | 52.21 s ± 238 ms (n=2) | 52.46 s ± 863 ms (n=2) |
| `root-iface` | — | 98.87 s ± 86 ms (n=2) | 99.81 s ± 932 ms (n=2) |
| `add-unit` | — | 692 ms ± 19 ms (n=5) | 605 ms ± 3.3 ms (n=5) |

#### legacy — 10000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 1053.66 s ± 34.56 s (n=2) | 1039.32 s ± 15.84 s (n=2) |
| `noop` | 440 ms ± 83 ms (n=5) | 385 ms ± 6.6 ms (n=5) | 154 ms ± 2.2 ms (n=5) |
| `touch` | 1073.55 s ± 36.97 s (n=2) | — | 348 ms ± 7.3 ms (n=2) |
| `leaf-impl` | — | 4.53 s ± 1.35 s (n=5) | 3.91 s ± 560 ms (n=5) |
| `leaf-iface` | — | 4.86 s ± 1.04 s (n=5) | 5.37 s ± 170 ms (n=5) |
| `impl-1pct` | — | 14.46 s ± 1.33 s (n=5) | 14.16 s ± 1.91 s (n=5) |
| `impl-10pct` | — | 108.92 s ± 3.77 s (n=5) | 114.29 s ± 4.33 s (n=5) |
| `mid-iface` | — | 476.09 s ± 5.30 s (n=2) | 495.22 s ± 10.68 s (n=2) |
| `root-iface` | — | 1084.03 s ± 10.51 s (n=2) | 1089.87 s ± 19.68 s (n=2) |
| `add-unit` | — | 5.14 s ± 780 ms (n=5) | 5.37 s ± 808 ms (n=5) |

#### modules — 100 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 7.19 s ± 465 ms (n=5) | 6.25 s ± 53 ms (n=5) |
| `noop` | 8.3 ms ± 0.2 ms (n=5) | 13 ms ± 0.1 ms (n=5) | 2.8 ms ± 0.1 ms (n=5) |
| `touch` | 4.20 s ± 68 ms (n=5) | — | 4.1 ms ± 0.2 ms (n=5) |
| `leaf-impl` | — | 234 ms ± 3.5 ms (n=5) | 193 ms ± 9.2 ms (n=5) |
| `leaf-iface` | — | 658 ms ± 12 ms (n=5) | 620 ms ± 7.1 ms (n=5) |
| `impl-1pct` | — | 221 ms ± 1.8 ms (n=5) | 181 ms ± 1.4 ms (n=5) |
| `impl-10pct` | — | 426 ms ± 12 ms (n=5) | 376 ms ± 6.3 ms (n=5) |
| `mid-iface` | — | 2.48 s ± 112 ms (n=5) | 2.34 s ± 26 ms (n=5) |
| `root-iface` | — | 3.93 s ± 53 ms (n=5) | 4.08 s ± 225 ms (n=5) |
| `add-unit` | — | 702 ms ± 4.8 ms (n=5) | 628 ms ± 4.7 ms (n=5) |

#### modules — 1000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 50.38 s ± 584 ms (n=2) | 45.88 s ± 1.40 s (n=2) |
| `noop` | 60 ms ± 1.2 ms (n=5) | 64 ms ± 1.2 ms (n=5) | 17 ms ± 0.5 ms (n=5) |
| `touch` | 43.24 s ± 42 ms (n=2) | — | 29 ms ± 0.4 ms (n=2) |
| `leaf-impl` | — | 814 ms ± 6.3 ms (n=5) | 442 ms ± 22 ms (n=5) |
| `leaf-iface` | — | 1.29 s ± 11 ms (n=5) | 911 ms ± 33 ms (n=5) |
| `impl-1pct` | — | 1.04 s ± 11 ms (n=5) | 662 ms ± 33 ms (n=5) |
| `impl-10pct` | — | 4.28 s ± 25 ms (n=5) | 3.66 s ± 83 ms (n=5) |
| `mid-iface` | — | 25.33 s ± 302 ms (n=2) | 24.69 s ± 103 ms (n=2) |
| `root-iface` | — | 45.77 s ± 2.41 s (n=2) | 43.34 s ± 402 ms (n=2) |
| `add-unit` | — | 1.48 s ± 9.2 ms (n=5) | 842 ms ± 5.4 ms (n=5) |

#### modules — 10000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 596.82 s ± 1.50 s (n=2) | 492.13 s ± 9.59 s (n=2) |
| `noop` | 1.15 s ± 52 ms (n=5) | 1.15 s ± 69 ms (n=5) | 196 ms ± 11 ms (n=5) |
| `touch` | 562.33 s ± 10.16 s (n=2) | — | 312 ms ± 46 ms (n=2) |
| `leaf-impl` | — | 21.67 s ± 1.52 s (n=5) | 3.87 s ± 697 ms (n=5) |
| `leaf-iface` | — | 24.46 s ± 1.62 s (n=5) | 5.55 s ± 1.00 s (n=5) |
| `impl-1pct` | — | 24.42 s ± 1.13 s (n=5) | 8.03 s ± 2.13 s (n=5) |
| `impl-10pct` | — | 65.04 s ± 5.29 s (n=5) | 37.87 s ± 928 ms (n=5) |
| `mid-iface` | — | 252.46 s ± 11.35 s (n=2) | 236.26 s ± 8.74 s (n=2) |
| `root-iface` | — | 548.90 s ± 4.45 s (n=2) | 527.58 s ± 16.26 s (n=2) |
| `add-unit` | — | 30.89 s ± 1.21 s (n=5) | 5.39 s ± 607 ms (n=5) |

## Depfile parsing and the legacy 10k grid, yam 7a0764c (#28)

**Profile.** A legacy 10k `impl-10pct` build (static musl `d834610`, `samply record
--save-only --unstable-presymbolicate -r 4000`) showed the main thread busy for
23.0 s of a 125.6 s build. 19.1 s of that (83%) was `memcmp` under
`depfile::parse`, which dropped duplicate headers by checking each one against every
header before it. Units high in the graph list up to about 1,800 headers, as long
absolute paths with a shared prefix. The main thread reads each depfile as its
compile finishes, so that time delayed the next job. Now it uses a hash set, with
the same output in the same order. A second profile of the same build had the main
thread at 2.5 s (one profiled run each, not a timing).

**Small builds don't move.** Each binary on its own 1k-unit legacy copy, one
`hyperfine -N` invocation per row (`-w 5 -r 40` for `leaf-impl`, `-w 10 -r 50` for
`noop`), medians of three idle rounds:

| 1k legacy, wall (user + sys) | musl `d834610` | musl `7a0764c` | glibc `d834610` | glibc `7a0764c` | ninja / `cmake --build` |
|---|---|---|---|---|---|
| `noop` | 8.6 ms (5.3 + 3.5) | 8.7 ms (5.2 + 4.2) | 8.3 ms (4.4 + 4.3) | 8.3 ms (4.4 + 4.1) | 22.5 ms (ninja) |
| `leaf-impl` | 568 ms (411 + 155) | 569 ms (410 + 156) | 561 ms (411 + 149) | 575 ms (418 + 154) | 594 ms (`cmake --build`) |

Every difference is within one σ (10–20 ms on `leaf-impl`, 0.3 ms on `noop`).

**The legacy grid again,** `bench run --yam` with static musl `7a0764c` and CMake
in the same session, every legacy scenario and size (tables below):
- **10k `impl-10pct` now passes:** 109.2 s ± 5.2 against 114.0 s ± 6.1
  (was 114.3 s against 108.9 s).
- **10k `mid-iface` ties:** 465.4 s ± 22.5 against 463.6 s ± 6.1, +0.4% (was
  +4.0%, 1.79σ).
- **10k `leaf-impl` swings by a second either way** (4.81 s ± 1.06 against
  3.80 s ± 0.72 here, 3.91 s against 4.53 s in the `d834610` grid). Three more
  idle rounds of `-w 3 -r 20`, yam and `cmake --build` in one invocation each on
  the grid's copy, medians:

  | 10k legacy | yam | `cmake --build` |
  |---|---|---|
  | `leaf-impl` | 3.60 s ± 0.25 (1.81 + 1.80) | 3.78 s ± 0.38 (1.85 + 1.65) |
  | `leaf-iface` | 4.29 s ± 0.20 (4.25 + 2.22) | 4.49 s ± 0.47 (4.42 + 2.16) |

  Both are ahead, but within one σ. yam's system time on `leaf-impl` is 150 ms over
  CMake's; where it goes isn't measured.
- **Every other legacy cell passes or ties,** at most +2.4% (100 `root-iface`,
  within 1.5σ).
- **Not measured:** modules with `7a0764c` (their depfiles list few headers, since
  they import modules instead), and macOS and Windows. The change is
  platform-neutral.
- **Raw data:**
  [`bench/results/2026-11-28-i7-1260P-legacy-7a0764c.json`](../bench/results/2026-11-28-i7-1260P-legacy-7a0764c.json).

| | |
|---|---|
| clang++ | /home/linuxbrew/.linuxbrew/bin/clang++ (23.1.6) |
| cmake | cmake version 4.5.0 |
| cores | 12 |
| cpu | 12th Gen Intel(R) Core(TM) i7-1260P |
| hyperfine | hyperfine 1.18.0 |
| jobs | 12 |
| memory | 11 GiB |
| ninja | 1.13.2 |
| os | Linux 6.18.58.1-microsoft-standard-WSL2 x86_64 |

#### legacy — 100 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `noop` | 4.2 ms ± 0.2 ms (n=5) | 9.3 ms ± 0.3 ms (n=5) | 2.1 ms ± 0.1 ms (n=5) |
| `touch` | 10.09 s ± 60 ms (n=5) | — | 2.9 ms ± 0.2 ms (n=5) |
| `leaf-impl` | — | 374 ms ± 8.4 ms (n=5) | 355 ms ± 14 ms (n=5) |
| `leaf-iface` | — | 400 ms ± 12 ms (n=5) | 383 ms ± 11 ms (n=5) |
| `impl-1pct` | — | 357 ms ± 3.1 ms (n=5) | 337 ms ± 5.2 ms (n=5) |
| `impl-10pct` | — | 901 ms ± 14 ms (n=5) | 890 ms ± 21 ms (n=5) |
| `mid-iface` | — | 4.48 s ± 108 ms (n=5) | 4.54 s ± 19 ms (n=5) |
| `root-iface` | — | 9.72 s ± 60 ms (n=5) | 9.95 s ± 92 ms (n=5) |
| `add-unit` | — | 427 ms ± 5.7 ms (n=5) | 396 ms ± 6.7 ms (n=5) |

#### legacy — 1000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `noop` | 23 ms ± 2.2 ms (n=5) | 28 ms ± 0.3 ms (n=5) | 9.2 ms ± 0.2 ms (n=5) |
| `touch` | 95.62 s ± 911 ms (n=2) | — | 18 ms ± 0.6 ms (n=2) |
| `leaf-impl` | — | 606 ms ± 6.8 ms (n=5) | 594 ms ± 24 ms (n=5) |
| `leaf-iface` | — | 705 ms ± 39 ms (n=5) | 667 ms ± 29 ms (n=5) |
| `impl-1pct` | — | 1.28 s ± 36 ms (n=5) | 1.23 s ± 38 ms (n=5) |
| `impl-10pct` | — | 10.00 s ± 361 ms (n=5) | 9.71 s ± 145 ms (n=5) |
| `mid-iface` | — | 49.67 s ± 569 ms (n=2) | 49.58 s ± 34 ms (n=2) |
| `root-iface` | — | 96.46 s ± 2.67 s (n=2) | 96.36 s ± 762 ms (n=2) |
| `add-unit` | — | 700 ms ± 8.0 ms (n=5) | 626 ms ± 6.6 ms (n=5) |

#### legacy — 10000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `noop` | 365 ms ± 32 ms (n=5) | 384 ms ± 52 ms (n=5) | 139 ms ± 3.1 ms (n=5) |
| `touch` | 1039.76 s ± 10.48 s (n=2) | — | 363 ms ± 66 ms (n=2) |
| `leaf-impl` | — | 3.80 s ± 718 ms (n=5) | 4.81 s ± 1.06 s (n=5) |
| `leaf-iface` | — | 5.14 s ± 1.77 s (n=5) | 4.92 s ± 696 ms (n=5) |
| `impl-1pct` | — | 16.22 s ± 2.06 s (n=5) | 15.67 s ± 751 ms (n=5) |
| `impl-10pct` | — | 114.04 s ± 6.11 s (n=5) | 109.23 s ± 5.16 s (n=5) |
| `mid-iface` | — | 463.57 s ± 6.11 s (n=2) | 465.44 s ± 22.47 s (n=2) |
| `root-iface` | — | 1090.21 s ± 5.38 s (n=2) | 1080.60 s ± 36.83 s (n=2) |
| `add-unit` | — | 5.76 s ± 1.20 s (n=5) | 4.80 s ± 1.12 s (n=5) |

## Scan cost (#29)

#29 would add a native scanner for module preambles, built only if #28 showed that
scanning matters. To find the most it could save, the `clang-scan-deps` command yam
runs for a modules `leaf-impl` build at 1k units (found with `strace -f -e
trace=execve`) was timed alone, with compilation databases of 1, 10, 100 and 1,000
of that project's units (`hyperfine -N -w 5 -r 40`, all four in one invocation),
medians of three idle rounds:

| Files in one scan | Wall | User + sys |
|---|---|---|
| 1 | 12.0 ms ± 0.6 | 7.9 + 3.9 ms |
| 10 | 17.3 ms ± 0.7 | 23.9 + 27.2 ms |
| 100 | 33.2 ms ± 0.8 | 159.1 + 54.4 ms |
| 1,000 | 184.6 ms ± 5.4 | 1,602 + 247 ms |

- **A scan is a small share of every edit build:** 12 ms of 413 ms for 1k
  `leaf-impl` (2.9%, the smallest modules edit build; see
  [above](#edit-builds-against-cmake---build-28)), about 0.3% of 10k `leaf-impl`
  (3.87 s), and 185 ms for 1,000 files against 37.9 s for 10k `impl-10pct` (0.5%).
- **It grows slowly with the batch,** because `clang-scan-deps` scans in parallel:
  1,000 files take 15× one file's wall time. A no-op or `touch` doesn't scan at
  all; the scan cache answers.
- **So #29 is closed without a scanner.** It would save at most these times, at the
  cost of a second implementation of module dependencies kept in step with
  `clang-scan-deps`.
- **Not measured:** glibc and musl don't apply (this is `clang-scan-deps` alone),
  nor do macOS and Windows, where process start costs differ.

## Baseline: CMake + ninja

Measured on 2026-10-11 with `bench run` defaults. yam's column fills in from #20 on.

**What the baseline shows** (the bars the #28 gates set):
- **No-op builds grow with size.** ninja alone takes 6 ms / 35 ms / 509 ms for
  legacy and 8 ms / 54 ms / 1.16 s for modules at 100 / 1k / 10k units. These are
  the times yam's no-op build must beat.
- **`touch` rebuilds everything.** At 10k units, an mtime-only change to the root
  interface costs ninja 544 s (modules) and 1720 s (legacy), as much as a cold
  build. With content hashing it should cost yam about as much as a no-op build.
- **Small edits have a large fixed cost at scale.** At 10k units, `leaf-impl` (one
  translation unit) takes 13.2 s for modules and 5.0 s for legacy. At 100 units it
  takes 0.24 s and 0.58 s. #27 profiles where yam's own time goes. The per-step
  breakdown for CMake (archiving, linking, module dependency handling) isn't
  measured here.
- **Modules build much faster than headers.** A cold build takes 620 s for
  modules vs 1687 s for legacy at 10k units, and `root-iface` 562 s vs 1746 s.
- **Noise:** heavy cells at 1k+ have only 2 runs, so treat their ± as rough. Most
  cells vary by a few percent between runs on this laptop under WSL2. The worst is
  legacy 10k `leaf-impl`, at ±18%.
- **Raw data:**
  [`bench/results/2026-10-11-i7-1260P.json`](../bench/results/2026-10-11-i7-1260P.json).
  Re-render it with `bench report <file>`.

| | |
|---|---|
| clang++ | /usr/bin/clang++ (22.1.8) |
| cmake | cmake version 4.4.4 |
| cores | 12 |
| cpu | 12th Gen Intel(R) Core(TM) i7-1260P |
| hyperfine | hyperfine 1.18.0 |
| jobs | 12 |
| memory | 11 GiB |
| ninja | 1.13.2 |
| os | Linux 6.18.33.2-microsoft-standard-WSL2 x86_64 |

### legacy — 100 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 16.31 s ± 205 ms (n=5) | — |
| `noop` | 6.1 ms ± 0.4 ms (n=5) | 11 ms ± 0.5 ms (n=5) | — |
| `touch` | 16.05 s ± 129 ms (n=5) | — | — |
| `leaf-impl` | — | 582 ms ± 7.0 ms (n=5) | — |
| `leaf-iface` | — | 655 ms ± 8.1 ms (n=5) | — |
| `impl-1pct` | — | 570 ms ± 3.9 ms (n=5) | — |
| `impl-10pct` | — | 1.67 s ± 17 ms (n=5) | — |
| `mid-iface` | — | 8.36 s ± 23 ms (n=5) | — |
| `root-iface` | — | 16.09 s ± 120 ms (n=5) | — |
| `add-unit` | — | 689 ms ± 8.7 ms (n=5) | — |

### legacy — 1000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 156.67 s ± 6.39 s (n=2) | — |
| `noop` | 35 ms ± 1.6 ms (n=5) | 39 ms ± 1.1 ms (n=5) | — |
| `touch` | 162.01 s ± 9.62 s (n=2) | — | — |
| `leaf-impl` | — | 819 ms ± 4.8 ms (n=5) | — |
| `leaf-iface` | — | 917 ms ± 22 ms (n=5) | — |
| `impl-1pct` | — | 1.90 s ± 22 ms (n=5) | — |
| `impl-10pct` | — | 16.34 s ± 199 ms (n=5) | — |
| `mid-iface` | — | 85.98 s ± 520 ms (n=2) | — |
| `root-iface` | — | 161.83 s ± 1.42 s (n=2) | — |
| `add-unit` | — | 897 ms ± 9.2 ms (n=5) | — |

### legacy — 10000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 1687.06 s ± 6.68 s (n=2) | — |
| `noop` | 509 ms ± 25 ms (n=5) | 488 ms ± 18 ms (n=5) | — |
| `touch` | 1720.02 s ± 7.49 s (n=2) | — | — |
| `leaf-impl` | — | 5.04 s ± 923 ms (n=5) | — |
| `leaf-iface` | — | 5.13 s ± 264 ms (n=5) | — |
| `impl-1pct` | — | 21.98 s ± 1.03 s (n=5) | — |
| `impl-10pct` | — | 177.74 s ± 530 ms (n=5) | — |
| `mid-iface` | — | 704.82 s ± 1.96 s (n=2) | — |
| `root-iface` | — | 1745.80 s ± 6.31 s (n=2) | — |
| `add-unit` | — | 5.19 s ± 160 ms (n=5) | — |

### modules — 100 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 6.91 s ± 314 ms (n=5) | — |
| `noop` | 8.3 ms ± 0.4 ms (n=5) | 13 ms ± 0.4 ms (n=5) | — |
| `touch` | 4.38 s ± 171 ms (n=5) | — | — |
| `leaf-impl` | — | 240 ms ± 2.7 ms (n=5) | — |
| `leaf-iface` | — | 811 ms ± 13 ms (n=5) | — |
| `impl-1pct` | — | 236 ms ± 1.6 ms (n=5) | — |
| `impl-10pct` | — | 471 ms ± 20 ms (n=5) | — |
| `mid-iface` | — | 3.00 s ± 111 ms (n=5) | — |
| `root-iface` | — | 4.94 s ± 89 ms (n=5) | — |
| `add-unit` | — | 838 ms ± 6.0 ms (n=5) | — |

### modules — 1000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 55.47 s ± 2.33 s (n=2) | — |
| `noop` | 54 ms ± 1.0 ms (n=5) | 59 ms ± 1.5 ms (n=5) | — |
| `touch` | 42.00 s ± 569 ms (n=2) | — | — |
| `leaf-impl` | — | 754 ms ± 6.6 ms (n=5) | — |
| `leaf-iface` | — | 1.39 s ± 7.8 ms (n=5) | — |
| `impl-1pct` | — | 941 ms ± 8.7 ms (n=5) | — |
| `impl-10pct` | — | 4.35 s ± 375 ms (n=5) | — |
| `mid-iface` | — | 28.23 s ± 1.73 s (n=2) | — |
| `root-iface` | — | 52.19 s ± 1.67 s (n=2) | — |
| `add-unit` | — | 2.17 s ± 135 ms (n=5) | — |

### modules — 10000 units

| Scenario | ninja | cmake --build | yam build |
|---|---|---|---|
| `cold` | — | 619.92 s ± 14.52 s (n=2) | — |
| `noop` | 1.16 s ± 83 ms (n=5) | 1.17 s ± 31 ms (n=5) | — |
| `touch` | 544.01 s ± 26.86 s (n=2) | — | — |
| `leaf-impl` | — | 13.18 s ± 203 ms (n=5) | — |
| `leaf-iface` | — | 16.30 s ± 207 ms (n=5) | — |
| `impl-1pct` | — | 15.05 s ± 1.06 s (n=5) | — |
| `impl-10pct` | — | 53.39 s ± 1.50 s (n=5) | — |
| `mid-iface` | — | 285.17 s ± 205 ms (n=2) | — |
| `root-iface` | — | 562.11 s ± 21 ms (n=2) | — |
| `add-unit` | — | 21.12 s ± 224 ms (n=5) | — |
