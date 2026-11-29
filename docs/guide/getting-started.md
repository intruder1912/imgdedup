# Getting started

[← Guide index](README.md)

This page gets you from nothing to a first, safe scan.

## Install

### Prebuilt binary (recommended)

Each [GitHub Release](https://github.com/intruder1912/imgdedup/releases)
carries a binary archive per platform. Pick the target for your system:

| System | Target |
|---|---|
| Linux, x86_64, glibc 2.39 or newer (Ubuntu 24.04, Debian 13, Fedora 40+) | `x86_64-unknown-linux-gnu` |
| Linux, x86_64, any distribution (static; Alpine, older glibc) | `x86_64-unknown-linux-musl` |
| Linux, ARM64 (e.g. Raspberry Pi 4/5 with a 64-bit OS, ARM servers) | `aarch64-unknown-linux-musl` |
| macOS, Apple Silicon | `aarch64-apple-darwin` |
| macOS, Intel | `x86_64-apple-darwin` |
| Windows, x64 | `x86_64-pc-windows-msvc` |
| Windows on ARM | `aarch64-pc-windows-msvc` |

The two `musl` targets and the Windows-on-ARM target ship from the release
after `v0.7.0` on; `v0.7.0` has the other four. The `musl` builds are statically
linked, so they run on any Linux; on x86_64 the `gnu` build is somewhat
faster where your system can run it. Download the archive for your platform and the
`.sha256` file next to it from the
[latest release](https://github.com/intruder1912/imgdedup/releases/latest),
in a browser or with `curl`:

```sh
# Example: Linux. Set the version shown on the releases page and the target
# for your platform.
version=vX.Y.Z
target=x86_64-unknown-linux-gnu
base="https://github.com/intruder1912/imgdedup/releases/download/$version"
curl -LO "$base/imgdedup-$version-$target.tar.gz"
curl -LO "$base/imgdedup-$version-$target.tar.gz.sha256"
sha256sum -c "imgdedup-$version-$target.tar.gz.sha256"  # macOS: shasum -a 256 -c
tar -xzf "imgdedup-$version-$target.tar.gz"
# the imgdedup binary is now in imgdedup-$version-$target/
```

Windows artifacts are `.zip` rather than `.tar.gz` (unzip instead of `tar`);
in PowerShell, use `curl.exe -LO` with the two URLs written out.
If you use the [`gh`](https://cli.github.com) CLI (signed in once with
`gh auth login`), it fetches the latest archive and its checksum in one step,
with no version to fill in:

```sh
gh release download --repo intruder1912/imgdedup \
  --pattern 'imgdedup-*-x86_64-unknown-linux-gnu.tar.gz*'
```

For a stronger, optional check, `gh` can also verify the download against
GitHub's release attestation. The `.sha256` file only shows that the archive
matches the checksum published next to it, and anyone able to replace one
could replace the other. `gh release verify` confirms the release is
immutable (its tag and files locked since publication), and
`gh release verify-asset` confirms your file is the one GitHub recorded for
that release in a signed attestation. Releases from `v0.8.0` on carry an
attestation; `v0.7.0` predates this and does not.

```sh
# $version and $target as set in the curl example above (set them first if
# you used gh release download). On Windows the archive ends in .zip.
gh release verify "$version" -R intruder1912/imgdedup
# Tag first, then the local file.
gh release verify-asset "$version" "imgdedup-$version-$target.tar.gz" \
  -R intruder1912/imgdedup
```

A match prints `Verification succeeded!`. How the release side works is in
[Release immutability](../process/release.md#release-immutability).

Those two checks prove the file is the one published for that release. To
check *where it came from* as well, verify its build provenance: a signed
statement, made by this repository's release workflow during the run that
produced the release, that binds the archive's checksum to that workflow and
run. Releases from `v0.9.0` on carry it; earlier releases do not. The
`--signer-workflow` flag accepts only this repository's release workflow on
`main`, and `--deny-self-hosted-runners` rejects anything not built on
GitHub's own runners.

```sh
gh attestation verify "imgdedup-$version-$target.tar.gz" \
  -R intruder1912/imgdedup \
  --signer-workflow intruder1912/imgdedup/.github/workflows/release.yml@refs/heads/main \
  --deny-self-hosted-runners
```

In a terminal, a match prints the build and signer repository and workflow
(`release.yml@refs/heads/main`); in a script or pipe it prints nothing on
success, so check for exit code 0. Add `--format json` to see the run and the
commit it is attributed to — the commit `main` was at when the release run
started, which can be newer than the commit the release's tag points to. That
difference is expected and not a sign of tampering: the tag is what was
built. Like the checks above, this proves origin, not that the
code is free of bugs.

The archive also contains `LICENSE-MIT`, `LICENSE-APACHE`,
`THIRD-PARTY-LICENSES.txt` (the licenses of the libraries built into the
binary; in releases after `v0.7.0`, while `v0.7.0` has it as a separate file
on its release page) and `README.md`. Binaries are unsigned:
on macOS, a browser-downloaded archive is quarantined by Gatekeeper — clear
the flag after verifying the checksum (`xattr -d com.apple.quarantine
./imgdedup`; `gh`/`curl` downloads are not quarantined, so the attribute may
simply not be there); on Windows, SmartScreen may warn on first run. Full
detail — the target matrix, checksum format, and why these two caveats exist —
is in [Distribution targets](../process/release.md#distribution-targets).

### Build from source

`imgdedup` is written in Rust ([ADR-0007](../adr/0007-technology-stack-rust-clap.md)).
You need a Rust toolchain — install one from [rustup.rs](https://rustup.rs).
The repository pins the exact toolchain via `rust-toolchain.toml`, so `rustup`
fetches the right version automatically.

```sh
git clone https://github.com/intruder1912/imgdedup.git
cd imgdedup
cargo build --release
# the binary is now at ./target/release/imgdedup
```

Either way, optionally put the binary on your `PATH`, or run it directly
(`./imgdedup` or `./target/release/imgdedup`).

## Your first scan

`imgdedup` is **safe by default**: a plain run is a dry run that only reports what
it would do — it never changes anything on disk unless you ask it to (see
[Removing duplicates safely](removing-duplicates-safely.md)).

```sh
imgdedup ./photos
```

This scans `./photos` (recursively) for images and reports the duplicate groups it
finds. You can pass more than one path:

```sh
imgdedup ~/Pictures /mnt/backup/photos
```

A path can be a directory or a single file.

## Reading the report

A run prints a **dry-run report** and changes nothing on disk. For each group of
byte-for-byte identical images it shows the file it would keep (`KEEP`) and the
duplicates it would remove (`REMOVE`), then a one-line summary:

```text
Group 1/2 (3 files, 2048 bytes reclaimable):
  KEEP  /photos/cat.jpg
  REMOVE /photos/backup/cat.jpg
  REMOVE /photos/old/cat (1).jpg
Group 2/2 (2 files, 1024 bytes reclaimable):
  KEEP  /photos/dog.png
  REMOVE /photos/dog-copy.png

Summary: 2 duplicate groups, 5 files, 3072 bytes reclaimable.
```

Reading it:

- **Group header** — `Group 1/2 (3 files, 2048 bytes reclaimable)` numbers the
  group out of the total, then gives that group's file count (the keeper plus the
  files that would be removed) and the bytes you would reclaim by removing the
  duplicates.
- **`KEEP`** — the one file kept per group. How it is chosen is covered in
  [Choosing what to keep](choosing-what-to-keep.md).
- **`REMOVE`** — each duplicate that *would* be removed. Nothing is removed today;
  this is a report only.
- **Summary** — totals across all groups: number of groups, total files (keepers
  plus removable), and total reclaimable space.

If nothing matches, the report is simply:

```text
No duplicate groups found.
```

### Hard-linked copies

If some of the matching files are **hard links** to the same physical file, they
are already a single file on disk — removing one frees nothing. `imgdedup` keeps
them and labels them `PROTECT` rather than `REMOVE`:

```text
Group 1/1 (2 files, 1024 bytes reclaimable):
  KEEP  /photos/cat.jpg
  REMOVE /photos/backup/cat.jpg
  PROTECT /photos/also-cat.jpg  (hard-linked; removing it frees no space)
  NOTE  hard-link set: /photos/also-cat.jpg → /photos/cat-link.jpg
```

A `PROTECT` file is never proposed for removal and is never counted in the
group's file count or reclaimable bytes. When an entire match is *only*
hard-linked copies — there is nothing genuinely separate to remove — it is not
reported as a duplicate group at all; instead it appears under an informational
block:

```text
Already deduplicated (hard-linked) — nothing to reclaim:
  /photos/beach.jpg
    hard-linked: /photos/beach-hardlink.jpg, /photos/beach.jpg

Summary: no duplicate groups to remove; 1 already-deduplicated hard-link set.
```

See [Choosing what to keep](choosing-what-to-keep.md#hard-links-are-never-collateral)
for the full hard-link behavior.

### Warnings

Files that cannot be read or are not recognized as supported images are **skipped,
not fatal** — the run continues and lists them in a `Warnings:` section at the top
of the report:

```text
Warnings:
  SKIP  /photos/locked.jpg: could not hash file: permission denied
  SKIP  /photos/notes.txt: content not recognized as a supported image format

Group 1/1 (2 files, 1024 bytes reclaimable):
  ...
```

A skipped file never changes the exit code on its own (see
[Output and exit codes](output-and-exit-codes.md)).

## Watching a long run

While the scan works, a live progress line shows the current phase, how far
along it is, and how long the run has been going — for example
`hashing: 1200 of 28450 (4%) (12s elapsed)` — on your terminal, ahead of the
report it eventually prints, and finishes on a `done:` line with the run's
total time. If you redirect the report to a file
(`imgdedup ./photos > report.txt`), the progress line moves to standard error
instead, so it still shows on your terminal while the file stays a clean
report.

A long run is also worth recording. `--output` writes what the run produces to
a file **as it goes** — progress milestones, each duplicate group as it is
confirmed, warnings, and finally the full report — so a scan you interrupt, or
that dies, still leaves what it had found:

```sh
imgdedup --output run.txt ./photos
```

A record that ends with a `===== RESULT` banner and the report is from a run
that finished; one without it is from a run that did not. Groups are confirmed
near the end of a run, after hashing, so a run stopped early may have recorded
progress but no groups yet. Running the same command again replaces the
record and keeps the previous one as `run.txt.bak`; a file at that path that
is not an `imgdedup` record is never replaced unless you pass
`--overwrite-output` — the run stops instead, before scanning anything.
See [`--output`: a durable record of the run](output-and-exit-codes.md#--output-file-a-durable-record-of-the-run)
for everything that lands in the file and what survives an interrupted run.

## Where to go next

- Control what gets scanned → [Scanning and scope](scanning-and-scope.md)
- Decide which copy is kept → [Choosing what to keep](choosing-what-to-keep.md)
- Actually reclaim space → [Removing duplicates safely](removing-duplicates-safely.md)
- Script against the output → [Output and exit codes](output-and-exit-codes.md)
- Keep a durable record of a long run → [`--output`](output-and-exit-codes.md#--output-file-a-durable-record-of-the-run)
