#!/usr/bin/env bash
# Stamp, build, verify and package one release artifact for one target triple.
#
# This is the shared implementation behind .github/workflows/release.yml's
# `assets` job and scripts/release-preflight.sh (TASK-0334). It knows nothing
# about GitHub Actions or podman — it only assumes a checked-out working tree
# at CWD, a Rust toolchain matching this repo's rust-toolchain.toml already on
# PATH, and (on the linux-gnu leg) the C toolchain blake3 needs to build.
# Extracting exactly this logic — never the checks-green verification or the
# `gh release upload` step, which stay inline in release.yml — means the local
# pre-flight tool and the CI job that publishes real binaries cannot drift
# apart on the part that is expensive to get wrong twice (version stamping,
# archive layout, checksum format) while the privileged, credentialed steps
# never run outside the workflow.
#
# Usage: build-release-artifact.sh <target> <version> <tag> <archive> <out-dir>
#   target   Rust target triple, e.g. x86_64-unknown-linux-gnu. Must match the
#            host's own triple (rustc -vV), with one exception: a
#            <arch>-unknown-linux-musl target on its <arch>-unknown-linux-gnu
#            host (same CPU, other libc; ADR-0022). This script never builds
#            for another architecture.
#   version  SemVer to stamp into Cargo.toml and Cargo.lock, and assert in `-V` output,
#            without a leading 'v' (e.g. 1.2.3).
#   tag      Release tag used only in the archive's filename stem, e.g.
#            v1.2.3 or a preflight/<sha> placeholder — never parsed or
#            validated as SemVer here.
#   archive  tar.gz or zip.
#   out-dir  Directory the .{tar.gz,zip} and its .sha256 are written into;
#            created if missing. Also gets a .artifact-filename manifest file
#            containing exactly the archive's own filename (no directory, no
#            trailing newline captured by callers via $(cat ...)), so a
#            caller that needs the exact name never has to reconstruct it.

set -euo pipefail

if [ "$#" -ne 5 ]; then
  echo "usage: $0 <target> <version> <tag> <archive:tar.gz|zip> <out-dir>" >&2
  exit 2
fi

target="$1"
version="$2"
tag="$3"
archive="$4"
out_dir="$5"

case "$archive" in
tar.gz | zip) ;;
*)
  echo "::error::unsupported archive type '$archive' (want tar.gz or zip)" >&2
  exit 2
  ;;
esac

# Resolved once, up front: every later step but this one may `cd` (the
# packaging step below cds into a staging directory), so out-dir must be
# absolute before that happens or a relative path would resolve against the
# wrong directory.
mkdir -p "$out_dir"
out_dir="$(cd "$out_dir" && pwd)"

# Forced, not inherited: a caller's ambient CARGO_TARGET_DIR/RUSTFLAGS/etc.
# (plausible when scripts/release-preflight.sh runs the macOS leg natively in
# a developer's own shell — release.yml's runners never set these, so this is
# a no-op there) would otherwise change what gets built, or move the binary
# release.yml (and $bin below) expects to find at target/release/.
export CARGO_TARGET_DIR=target

# Guards against a mismatched toolchain/runner silently producing a binary
# whose filename claims an architecture it doesn't contain — the same check
# release.yml ran inline before this extraction, now shared instead of
# duplicated per matrix leg.
#
# The musl exception (ADR-0022) keeps the CPU architecture fixed: the binary
# is built for the machine it is built on and runs there below, it just links
# musl statically instead of glibc dynamically. Building musl needs the
# target's standard library (`rustup target add`) and a musl C compiler
# (`musl-tools`) for blake3's and mimalloc's C code; the workflow installs both.
host="$(rustc -vV | sed -n 's/^host: //p')"
cross_libc=""
if [ "$host" != "$target" ]; then
  case "$target" in
  *-unknown-linux-musl)
    if [ "$host" = "${target%-musl}-gnu" ]; then
      cross_libc=1
    fi
    ;;
  esac
  if [ -z "$cross_libc" ]; then
    echo "::error::host toolchain ($host) does not match requested target ($target); this script does not cross-compile" >&2
    exit 1
  fi
fi

# Cargo.toml's `version` is a permanent development placeholder — the release
# process never commits a bump back to `main` (ADR-0015). This rewrite must
# only ever touch a disposable checkout: release.yml's ephemeral runner, or
# (locally) the throwaway git-worktree release-preflight.sh builds in. Never
# run this script against your own working tree: it rewrites Cargo.toml and
# (below) Cargo.lock in place.
test "$(grep -c '^version = ' Cargo.toml)" -eq 1
sed -e "s/^version = .*/version = \"$version\"/" Cargo.toml >Cargo.toml.stamped
mv Cargo.toml.stamped Cargo.toml
grep -qx "version = \"$version\"" Cargo.toml

# The same stamp for Cargo.lock's own `imgdedup` entry (the `version` line
# right after `name = "imgdedup"`), so the build below can be --locked
# (issue #154): cargo then refuses to re-resolve anything, and the binary is
# built from exactly the dependency pins cargo-deny audited. Without this the
# stamp leaves that one entry stale and --locked fails on it.
test "$(grep -cx 'name = "imgdedup"' Cargo.lock)" -eq 1
awk -v v="$version" '
  stamp && /^version = / { print "version = \"" v "\""; stamp = 0; next }
  { print }
  $0 == "name = \"imgdedup\"" { stamp = 1 }
' Cargo.lock >Cargo.lock.stamped
mv Cargo.lock.stamped Cargo.lock
# Here-string, not a pipe: `grep -q` may exit before the first grep finishes
# writing, and under pipefail that SIGPIPE would fail the build (SC2337).
grep -qx "version = \"$version\"" <<<"$(grep -A1 -x 'name = "imgdedup"' Cargo.lock)"

if [ -n "$cross_libc" ]; then
  cargo build --release --locked --target "$target"
  bin_dir="target/$target/release"
else
  cargo build --release --locked
  bin_dir="target/release"
fi

bin_suffix=""
case "$target" in
*windows*) bin_suffix=".exe" ;;
esac
bin="$bin_dir/imgdedup${bin_suffix}"
if [ ! -x "$bin" ]; then
  echo "::error::expected binary not found at $bin after 'cargo build --release'" >&2
  exit 1
fi

# A musl archive is published as the build that runs on any Linux, so it must
# not depend on a dynamic loader or shared library: no PT_INTERP program
# header and no DT_NEEDED entry. (readelf is part of binutils, present on
# every Ubuntu runner and in the pre-flight container.) Keyed on the target,
# not on how it was built: a musl archive must be static wherever it is made.
#
# readelf's output is captured first, outside any `if`, so that a readelf
# failure (missing, not an ELF file) aborts under `set -e` instead of reading
# as "static"; and matched without a pipe, for the SIGPIPE reason given at the
# --version check below. The ELF type is asserted positively as well.
# (static-pie, Rust's default for musl, has a dynamic section but neither
# INTERP nor NEEDED, so it passes.)
case "$target" in
*-musl)
  elf_header="$(readelf -hW "$bin")"
  program_headers="$(readelf -lW "$bin")"
  dynamic_section="$(readelf -dW "$bin")"
  if ! grep -Eq '^ *Type: +(EXEC|DYN) ' <<<"$elf_header"; then
    echo "::error::$bin is not an ELF executable; refusing to package it as $target" >&2
    exit 1
  fi
  if grep -q '^ *INTERP ' <<<"$program_headers" || grep -q '(NEEDED)' <<<"$dynamic_section"; then
    echo "::error::$bin is not statically linked; refusing to package it as $target" >&2
    exit 1
  fi
  ;;
esac

# `-V` is the stable, one-line, machine-readable form: exactly
# "imgdedup <version>" with no trailing content. This is the assertion that
# catches a version-stamping failure before a mislabeled binary is published
# (ADR-0015); `--version` (below) is the separate GNU-style multi-line
# license/copyright block (ADR-0014's TASK-0219 amendment, ADR-0020), which cannot be
# compared by exact equality against a one-liner.
got="$("$bin" -V)"
want="imgdedup $version"
if [ "$got" != "$want" ]; then
  echo "::error::binary reports '$got' for -V, expected '$want'" >&2
  exit 1
fi

# `--version`'s first line must still be exactly the same one-liner — this
# verifies the long-form block is actually wired to the stamped version too,
# without piping through `head` (a SIGPIPE there is a live footgun under
# `set -o pipefail`): capture the full output into a variable and slice out
# the first line via bash parameter expansion instead.
long_version_output="$("$bin" --version)"
long_version_first_line="${long_version_output%%$'\n'*}"
if [ "$long_version_first_line" != "$want" ]; then
  echo "::error::binary's --version first line is '$long_version_first_line', expected '$want'" >&2
  exit 1
fi

stem="imgdedup-${tag}-${target}"
# Staged inside out-dir itself, not a system tmp dir: keeps the final `mv`
# below on one filesystem (a cross-volume mktemp-to-out-dir move is a real
# risk on the Windows leg, where out-dir is $RUNNER_TEMP on a different drive
# than a Git-Bash /tmp) and matches the pre-extraction behavior, which staged
# directly in $RUNNER_TEMP.
stage="$out_dir/.stage-$$"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/$stem"
cp "$bin" "$stage/$stem/"
# THIRD-PARTY-LICENSES.txt holds the license notices of the crates linked
# into the binary (TASK-0348). It is a committed file that the `security` CI
# job keeps in step with Cargo.lock (scripts/notices.sh), so this script only
# copies it and needs no generator on the release path.
cp LICENSE-MIT LICENSE-APACHE THIRD-PARTY-LICENSES.txt README.md "$stage/$stem/"

(
  cd "$stage"
  if [ "$archive" = "zip" ]; then
    file="$stem.zip"
    7z a -tzip "$file" "$stem" >/dev/null
  else
    file="$stem.tar.gz"
    COPYFILE_DISABLE=1 tar -czf "$file" "$stem" # COPYFILE_DISABLE: no macOS ._ AppleDouble entries
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$file" >"$file.sha256"
  else
    shasum -a 256 "$file" >"$file.sha256" # macOS has no sha256sum
  fi

  mv "$file" "$file.sha256" "$out_dir/"
)

# Written, not reconstructed: a caller that needs the exact filename (e.g.
# release.yml's `gh release upload`) should read this rather than rebuild
# "imgdedup-$tag-$target.$archive" itself — this is the one value a second
# hand-written copy of could someday drift from what was actually produced.
echo "$stem.$archive" >"$out_dir/.artifact-filename"

echo "built: $out_dir/$stem.$archive (+ .sha256)"
