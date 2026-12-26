# ADR-0022: musl and ARM release targets

- **Status:** accepted
- **Date:** 2026-11-29
- **Deciders:** human owner, architect
- **Amends:** [ADR-0015](0015-release-publishing-tag-and-github-release.md)
  (amendment 2026-08-02: the target matrix)
- **Related:** issue #119 (formerly TASK-0326),
  [ADR-0005](0005-mandatory-tdd-and-security-gate.md),
  [ADR-0020](0020-relicense-mit-or-apache-2.0.md),
  `docs/process/release.md`

## Context and problem statement

Releases ship four targets: `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`,
`x86_64-apple-darwin` and `x86_64-pc-windows-msvc`. That leaves out three
groups of users:

- **Linux systems without glibc 2.39.** The gnu build is linked against the
  `ubuntu-24.04` runner's glibc, so it does not run on Alpine, on older
  distributions, or in minimal containers.
- **ARM64 Linux**: Raspberry Pi 4/5 with a 64-bit OS, ARM servers, ARM
  containers on Apple Silicon.
- **Windows on ARM**, where the x64 build runs only under emulation.

ADR-0015 builds every target natively, on a runner of its own platform. It
does not cross-compile. Until 2026 that ruled out ARM on Linux and Windows,
because no hosted ARM runner was available to this repository. The repository
has been public since 2026-11-15, and GitHub's `ubuntu-24.04-arm` and
`windows-11-arm` runners are free for public repositories.

## Decision drivers

- Keep building natively: what is built is what runs on the build machine and
  is checked there (`-V`, `--version`), with no emulator or cross linker in the
  path that produces the published binaries.
- One Linux download that works everywhere, without a glibc floor.
- Every shipped architecture is tested in CI before a release, not first seen
  at release time, when a failure strands a draft (ADR-0015, amendment
  2026-11-29).
- No meaningful speed loss for a tool whose job is parallel hashing.

## Considered options

1. **musl x86_64 and aarch64 plus Windows on ARM, built natively (chosen).**
2. aarch64 glibc Linux only: covers ARM, keeps the glibc floor.
3. All of option 1 plus aarch64 glibc Linux.
4. Cross-compile from the existing x64 runners (`cross`, `cargo-zigbuild`).

## Decision outcome

**Owner rulings, 2026-11-29: option 1, and CI runs the test suite on both ARM
architectures.**

Three targets are added to `release.yml`'s `assets` matrix, each on a runner of
its own CPU architecture:

| Target | Runner | Archive |
|---|---|---|
| `x86_64-unknown-linux-musl` | `ubuntu-24.04` | `.tar.gz` |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | `.tar.gz` |
| `aarch64-pc-windows-msvc` | `windows-11-arm` | `.zip` |

Rust's platform support lists `aarch64-pc-windows-msvc` as Tier 1 with host
tools, and both musl targets as Tier 2 with host tools. Both ARM runner images
come with rustup, cargo, `gh`, Git Bash and 7-Zip (the Windows image), which is
everything the `assets` steps use.

### The musl builds

**Same CPU, other libc: the one exception to "host = target".** A musl binary
is built on a glibc runner of the same architecture with `cargo build --target
<arch>-unknown-linux-musl`. `scripts/build-release-artifact.sh` still refuses
any target whose triple differs from the host's, except exactly that pair
(`<arch>-unknown-linux-musl` on `<arch>-unknown-linux-gnu`). The binary still
runs on the build machine, so the `-V`/`--version` checks still execute it. The
workflow installs the musl standard library (`rustup target add`) and
`musl-tools` from Ubuntu's archive. `musl-gcc` is needed because blake3
compiles C (NEON intrinsics on aarch64) and assembly (SSE/AVX on x86_64), and
mimalloc is C (its default v3 line).

**Statically linked, and checked.** A musl archive is published as the build
that runs on any Linux. The build script refuses to package one that has a
`PT_INTERP` header or a `DT_NEEDED` entry (`readelf`, whose failure aborts the build rather than passing the check).
Verified before this
ADR: an `aarch64-unknown-linux-musl` archive built by the script in an
`ubuntu:24.04` container runs on Alpine, which has no glibc loader.

**mimalloc replaces musl's allocator, on musl targets only.** musl's own
`malloc` is known to scale poorly under many threads, and imgdedup hashes in
parallel with rayon. Measured on 2026-11-29: an aarch64 Linux container, 5
cores, a fixture of 60,000 small and 40 large PNG-magic files (2.3 GB, warm
page cache), three runs each; the table gives the median. All three builds
produced byte-identical `--json` output.

| Build | Time |
|---|---|
| `aarch64-unknown-linux-gnu` (glibc malloc) | 0.68 s |
| `aarch64-unknown-linux-musl`, musl malloc | 2.32 s (3.4×) |
| `aarch64-unknown-linux-musl`, mimalloc | 0.87 s (1.28×) |

*Re-measured on 2026-12-26 (issue #206)* after mimalloc moved from 0.1.52 to
3.7.3, the first crate release from Microsoft's own repository (#202). Same
kind of container and 5 cores, the same source apart from the allocator, a newly
generated fixture (60,000 small and 40 large files, 2.4 GB, warm page cache),
median of twelve shuffled rounds, byte-identical `--json` output:

| Build | Time | Peak memory |
|---|---|---|
| `aarch64-unknown-linux-gnu` (glibc malloc) | 0.97 s | 41 MiB |
| `aarch64-unknown-linux-musl`, musl malloc | 2.53 s (2.60×) | 38 MiB |
| `aarch64-unknown-linux-musl`, mimalloc 0.1.52 | 1.25 s (1.29×) | 60 MiB |
| `aarch64-unknown-linux-musl`, mimalloc 3.7.3 | 1.23 s (1.26×) | 62 MiB |

The two mimalloc versions do not differ measurably: the paired time ratio is
0.98, with a 95% interval of 0.95 to 1.04. Absolute times are not comparable
with the first table (new fixture, separate run). The mimalloc ratio reproduced
(1.28× then, 1.29× now for the same version); the musl malloc ratio did not
(3.4× then, 2.60× now), and the cause was not investigated. The conclusion is
unchanged. x86_64 was not measured.

So `Cargo.toml` adds `mimalloc` under `[target.'cfg(target_env =
"musl")'.dependencies]`, and `src/main.rs` sets it as the `#[global_allocator]`
under the same `cfg`. Every other target is unchanged and keeps its
platform's allocator. The remaining ~1.3× is musl itself (I/O and `memcpy`
paths, for example). It is accepted: on x86_64, where both builds exist, users
whose system has glibc 2.39 keep the faster gnu build, and the user guide says
so. mimalloc and its `-sys` crate are MIT, as is the Microsoft mimalloc C
source they vendor, and cargo-about includes that notice in
`THIRD-PARTY-LICENSES.txt`.

**No aarch64 glibc build** (options 2 and 3). A static build covers every ARM64
Linux, a glibc one would bring back the 2.39 floor, and two ARM Linux archives
would make users choose for a ~1.3× difference. Revisit with measurements if
users ask for it.

### Testing (ADR-0005)

CI's `rust` job matrix gains three legs, on pull requests and on `main`:

- `ubuntu-24.04-arm` with `CARGO_BUILD_TARGET=aarch64-unknown-linux-musl`: the
  ARM Linux build that actually ships, including the musl-only allocator code,
  tested natively;
- `ubuntu-latest` with `CARGO_BUILD_TARGET=x86_64-unknown-linux-musl`, because
  blake3's x86_64 assembly and mimalloc are compiled by `musl-gcc` only there;
- `windows-11-arm`.

An ARM leg first checks that the toolchain's host is `aarch64-*`, so that an
x64 toolchain under emulation cannot pass for ARM coverage. The cargo cache key
now includes `runner.arch` and the target, because the matrix builds two
architectures per OS. So every release target is compiled and tested in CI
before a release. What CI does not run is the build script's musl path itself
(stamping, static check, packaging); it was exercised by hand on aarch64 for
this ADR, and on x86_64 it first runs in a release. A failure there leaves a
draft (ADR-0015, amendment 2026-11-29). The local pre-flight (`make release-preflight`, ADR-0015 amendment 2026-08-05)
still builds only the container's gnu target.

### Consequences

- Seven archives per release instead of four. `release.yml`'s `publish` job
  lists the same seven in `EXPECTED`, so a release refuses to publish unless
  all of them were built and their checksums verify.
- **Cost:** none on a public repository (standard and arm64 hosted runners are
  free there). Release time is still set by the slowest leg, not by the number
  of legs. If the repository became private again, arm64 minutes would be
  billed, and this matrix would need revisiting together with the 2026-08-05
  cadence reasoning.
- `about.toml` lists the seven targets, so `THIRD-PARTY-LICENSES.txt` covers
  what is built into every archive, including mimalloc.
- A new `musl-tools` package comes from Ubuntu's archive on the build runner.
  It is a build tool and is not shipped. The published bytes are still checked
  as before (checksums, attestation).

## Pros and cons of the options

### Option 1: musl x86_64 + aarch64, Windows on ARM (chosen)

- Good: one Linux archive per architecture that runs anywhere, with native
  ARM builds for Linux and Windows.
- Good: stays native. No emulator or cross linker on the publishing path.
- Bad: a new dependency (mimalloc, C) is needed to keep musl fast, and the
  musl build remains ~1.3× slower than glibc.

### Option 2: aarch64 glibc only

- Good: no allocator question, and Tier 1.
- Bad: keeps the glibc 2.39 floor on ARM, and gives nothing to x86_64 users
  without it.

### Option 3: option 1 plus aarch64 glibc

- Good: the fastest build for ARM glibc systems.
- Bad: one more leg and one more archive to choose between, for ~1.3×.

### Option 4: cross-compile from x64 runners

- Good: no new runner types.
- Bad: puts a cross toolchain (and for `cross`, a container image) on the path
  that produces published binaries, and the binary cannot be run where it is
  built. Unnecessary now that native ARM runners are free.

## Links

- [GitHub-hosted runners](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)
  — arm64 labels; free for public repositories.
- [Rust platform support](https://doc.rust-lang.org/nightly/rustc/platform-support.html)
- [mimalloc (Rust crate)](https://github.com/microsoft/mimalloc/tree/dev3/contrib/rust)
- [`../process/release.md`](../process/release.md#distribution-targets)
