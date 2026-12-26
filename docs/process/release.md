# Release Process

`imgdedup` uses [Semantic Versioning](https://semver.org/) with **automated**
releases derived from the [Conventional Commit](commits.md) history, via
[semantic-release](https://semantic-release.gitbook.io/). **Every releasable
merge to `main` publishes a version** (owner ruling, 2026-11-29). Each release
is built as a **draft**, verified, and only then published. Once published it
is **immutable**. The mechanism is decided in
[ADR-0004](../adr/0004-conventional-commits-semver-and-releases.md) and
[ADR-0015](../adr/0015-release-publishing-tag-and-github-release.md).

## How it works

1. PRs are squash-merged into `main`; each merge adds one Conventional Commit.
   The `CI` and `Security` workflows run on the push to `main`.
2. Each of them, on completing, triggers the release workflow
   ([`../../.github/workflows/release.yml`](../../.github/workflows/release.yml)).
   Its first step checks that the required contexts `ci-gate` and `security`
   are both recorded `completed` + `success` for the merged commit. The
   attempt triggered by whichever workflow finished first normally finds the
   other still running, and finishes green having done nothing. The second
   attempt finds both green and goes on. A red or cancelled `CI`/`Security`
   run does not trigger a release at all.
3. It refuses to go on while a **draft release** exists: that means an earlier
   release did not finish (see [Recovering a release that did not
   finish](#recovering-a-release-that-did-not-finish)).
4. It runs semantic-release against that commit:
   - analyzes commits since the last release,
   - computes the next SemVer version (`fix:` → patch, `feat:` → minor,
     `BREAKING CHANGE` → major),
   - creates and pushes the `v<version>` Git tag,
   - creates the GitHub Release with the generated notes, **as a draft**.
5. The `assets` job builds the platform binaries, one matrix leg per target,
   with a **read-only** token, and hands each archive on as a workflow
   artifact (TASK-0211; see [Distribution targets](#distribution-targets)
   below). The `upload` job, the only one that can write to the draft, then
   attaches them all. The split keeps the write token out of the job that
   compiles every dependency and so runs their build scripts (issue #157).
6. The `publish` job checks the draft has exactly the expected archives and
   checksums, downloads them, verifies every checksum and every archive's
   build provenance (created by the `upload` job, issue #156), and only then
   publishes the release. It then confirms the release is immutable and
   verifies GitHub's release attestation for every archive.

No release happens when only release-neutral commits (`docs`, `chore`, `ci`,
`build`, `test`, `refactor`, `style`) are present since the last tag: the run
finishes green having published nothing. A merge that lands while another one's
checks are still running can also make an attempt find nothing new to release,
because the next merge's attempt releases everything accumulated.

### Releasing by hand

The workflow can still be dispatched, e.g. to release a commit whose automatic
attempt was skipped:

```sh
gh workflow run release.yml --ref main   # then: gh run watch
```

A dispatch goes through the same gate, but **fails** with a clear error
rather than skipping when the ref is not `refs/heads/main` or the checks are
not all green (still running, red, never ran, cancelled).

### Why automatic again

Releases were cut by hand from 2026-08-05 to 2026-11-29 because the
four-platform `assets` matrix cost 27% of the then-private repository's
Actions bill. Standard GitHub-hosted runners are free for public repositories,
and the repository has been public since 2026-11-15, so that reason no longer
holds ([ADR-0015, amendment
2026-11-29](../adr/0015-release-publishing-tag-and-github-release.md#amendment-2026-11-29--draft-first-publishing-release-immutability-automatic-releases-again-issue-130)).

### Release immutability

The repository has GitHub's
[release immutability](https://docs.github.com/en/code-security/supply-chain-security/understanding-your-software-supply-chain/immutable-releases)
enabled. Once a release is published, its assets cannot be added, replaced or
deleted, and its tag cannot be moved or deleted, by anyone. The title and notes
stay editable. This applies to releases published after the setting was
switched on: `v0.7.0` is not immutable.

What it means in practice:

- **A published release cannot be repaired.** A wrong or broken release is
  fixed by merging the fix and letting the next patch version ship.
- **Deleting a published release does not free its version.** The tag name can
  never be used again.
- **Users can verify a download** against GitHub's release attestation, and
  (releases from `v0.9.0` on) its build provenance with `gh attestation verify`:

  ```sh
  gh release verify v<version> -R intruder1912/imgdedup
  gh release verify-asset v<version> imgdedup-v<version>-<target>.tar.gz \
    -R intruder1912/imgdedup
  gh attestation verify imgdedup-v<version>-<target>.tar.gz \
    -R intruder1912/imgdedup \
    --signer-workflow intruder1912/imgdedup/.github/workflows/release.yml@refs/heads/main \
    --deny-self-hosted-runners
  ```

Check that the setting is on (it needs admin access, so the workflow cannot
check it before publishing; its `publish` job fails right after publishing a
release that came out mutable):

```sh
gh api repos/intruder1912/imgdedup/immutable-releases   # {"enabled":true,...}
```

## Why nothing is committed back to `main`

`main` is protected and forbids direct pushes (ADR-0003). semantic-release does
not need to push to it: the tag it creates lives in `refs/tags/*`, and the
`main` ruleset targets `refs/heads/main`. So the release runs on the workflow's own
`GITHUB_TOKEN` with `contents: write` — **no release bot, GitHub App, personal
access token, or protection bypass**. The plugins that would commit back
(`@semantic-release/git`, `@semantic-release/changelog`) are deliberately not
used. Full reasoning and trade-offs: [ADR-0015](../adr/0015-release-publishing-tag-and-github-release.md).

Release tags are protected from the other side: the `release-tags` ruleset
blocks moving and deleting any `v*` tag and has no bypass, the owner included
(ADR-0003, amendment 2026-11-15). Creating a tag stays open, which is all a
release does. A tag published by mistake cannot simply be deleted — the
ruleset has to be disabled first, deliberately.

Two consequences worth remembering:

- **`CHANGELOG.md` is not generated.** Release notes live on the GitHub Release
  (`gh release view v<version>`); the in-tree file just points there.
- **`Cargo.toml`'s `version` is not bumped by a release.** The released version
  is the tag. The `assets` job stamps the version into the binaries at build
  time (TASK-0211), so a published binary reports its own version even though
  the in-tree value never changes.

## Versioning policy

- Pre-`1.0.0`: the API/CLI is considered unstable; `feat:` bumps the minor,
  `fix:` the patch. A `BREAKING CHANGE` before 1.0.0 would jump straight to
  `1.0.0`, so mark breaking changes deliberately while in 0.x.
- `1.0.0` marks the first stable, supported release (target: end of Phase 5).

## Status

Automated publishing is **wired, enabled, and has shipped its first release**:
`v0.0.0` was pushed as the one-time baseline tag on 2026-08-02, and the next
green CI run on `main` published **v0.1.0** the same day — both steps verified
in advance by dry run (see below). The bootstrap guard (skip green, with a
`::notice::`, while no `v*` tag exists) stays in the workflow permanently as a
harmless no-op safeguard; it never triggers again once tags accumulate.

Releases up to and including **v0.5.1** (2026-08-05) were published
automatically on merge. From 2026-08-05 to 2026-11-29 the workflow was
dispatched by hand. Since then it is automatic again, draft-first and immutable,
as described above.

### Verifying a release without publishing

```sh
npm ci --ignore-scripts
GITHUB_TOKEN=$(gh auth token) npx semantic-release --dry-run --no-ci
```

A dry run creates and pushes nothing; it prints the version it *would* release
and the notes it *would* write.

### Node version of the release tooling

semantic-release and its plugins run on the Node version in
[`.node-version`](../../.node-version), the one file every `setup-node` step
in the workflows reads. `package.json`'s `engines` states the same floor. When
a release-tooling change touches `package.json`, `package-lock.json`,
`.node-version`, `.releaserc.json` or `release.yml`, CI's `checks` job installs
the locked tooling with `npm ci --engine-strict` on that Node and starts
semantic-release, so a bump that needs a newer Node fails its own PR. It used
to fail the next release instead (issue #147).

When a Dependabot bump of the tooling fails there, raise Node in a separate
`chore` PR first: `.node-version` (major.minor, e.g. `26.13`, so runners still
supply patch releases) and `engines` in `package.json`, plus the root copy of
`engines` in `package-lock.json` (`npm install --package-lock-only`; npm does
not flag that copy when it is stale). Merge it, then comment
`@dependabot rebase` on the bump. Pushing to Dependabot's own branch instead
stops it from rebasing that PR.

### Known advisories in the release tooling

`npm audit` reports two moderate DoS advisories, `glob`
(GHSA-3g3m-2fjr-6pw4) and `minimatch` (GHSA-g3hv-75wg-m249), inside the `npm`
CLI that ships as a dependency of `@semantic-release/npm`; every other finding
it lists is a package that depends on those two. That plugin is **not** in our
plugin list and the `npm` CLI is never invoked by a release, so the code is
unreachable here. It also cannot be patched independently: both packages are
bundled inside the `npm` package, which an `overrides` entry does not reach,
and no `npm` release bundles the fixed versions yet (checked 2026-11-15 with
`npm` 11.21.2, the newest the plugin's range allows, and 12.2.2). Everything
else Dependabot reported on that date was cleared by refreshing the lockfile
(#127). Re-check on each Dependabot bump of `semantic-release`. No CI check
gates on `npm audit`.

## Distribution targets

- **GitHub Releases** with generated notes (always).
- **Prebuilt cross-platform binaries** attached to each release (TASK-0211;
  design recorded in the
  [2026-08 amendment to ADR-0015](../adr/0015-release-publishing-tag-and-github-release.md#amendment-2026-08-02--binary-artifacts-task-0211)).
  Built inside the `release` workflow's `assets` job (a tag pushed with
  `GITHUB_TOKEN` triggers no further workflow, so there is no separate
  `on: push: tags:` build), gated on the `release` job detecting that a new
  tag was actually published.

### Artifacts

Seven targets, each built on a GitHub-hosted runner of its own CPU
architecture (no cross-compilation to another architecture):

| Target | Runner | Archive |
|---|---|---|
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` | `.tar.gz` |
| `aarch64-apple-darwin` | `macos-latest` (Apple Silicon) | `.tar.gz` |
| `x86_64-apple-darwin` | `macos-15-intel` | `.tar.gz` |
| `x86_64-pc-windows-msvc` | `windows-latest` | `.zip` |
| `x86_64-unknown-linux-musl` | `ubuntu-24.04` | `.tar.gz` |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | `.tar.gz` |
| `aarch64-pc-windows-msvc` | `windows-11-arm` | `.zip` |

The last three were added by
[ADR-0022](../adr/0022-musl-and-arm-release-targets.md) (issue #119) and ship
from the release after `v0.7.0` on. The `x86_64-unknown-linux-gnu` artifact
carries a **glibc ≥ 2.39** floor (Ubuntu 24.04/Debian 13/Fedora 40+). The
`musl` artifacts are statically linked (the build script refuses to package
one that is not) and run on any Linux; they are built on a glibc runner of the
same architecture, with `musl-tools` installed for the C code in blake3 and
mimalloc. musl builds use mimalloc instead of musl's own allocator, which made
a parallel scan about 2.6 to 3.4× slower (ADR-0022). There is no `aarch64` glibc
Linux build: the static one covers every ARM64 Linux. CI's `rust` job tests
both ARM architectures and both musl targets on every PR.

Each archive is named `imgdedup-v<version>-<target-triple>.{tar.gz,zip}` and
contains one top-level directory of the same name holding the `imgdedup`
binary, `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD-PARTY-LICENSES.txt` (from the
release after `v0.7.0` on; `v0.7.0` carries it as a separate release asset),
and `README.md`. A same-named `.sha256` file (one per
artifact, `sha256sum -c` format) accompanies each archive:

```sh
# verify a downloaded artifact (macOS lacks sha256sum: use `shasum -a 256 -c`)
sha256sum -c imgdedup-v0.1.0-x86_64-unknown-linux-gnu.tar.gz.sha256
```

The binary's own version is stamped with the real released version at build
time (see the Cargo.toml comment above `version` and the `assets` job in
`release.yml`) — Cargo.toml's in-tree value never changes. This is asserted
via `imgdedup -V`, which prints exactly `imgdedup <version>`; `imgdedup
--version` additionally carries a GNU-style license/copyright block (ADR-0014's
TASK-0219 amendment) whose first line is checked against the same stamped
value.

**Not in scope:** GPG signing, macOS codesigning/notarization, Windows
Authenticode. Downloaded binaries are unsigned: macOS Gatekeeper will quarantine
the archive (clear it with `xattr -d com.apple.quarantine <file>` after
verifying the checksum) and Windows SmartScreen will warn. Revisit only
with an owner-managed signing identity.

### Recovering a release that did not finish

A failed or cancelled `assets` leg, a failed `upload`, or a failed `publish`
check leaves the release as a **draft**: the tag exists, the release is
invisible to the public, and nothing is locked yet. Until it is dealt with,
every later release attempt fails with a "draft release(s) waiting" error.
Either:

- **re-run the failed jobs** of that run from the Actions UI ("Re-run failed
  jobs"); the `release` job's outputs (tag, version) are kept, and so are the
  archives the legs that did succeed handed on — for one day (the artifacts'
  retention), after which use the dispatch below; or
- **dispatch the workflow with the draft's tag**, which rebuilds all seven
  binaries, attaches them (replacing any partial upload) and publishes:

  ```sh
  gh workflow run release.yml --ref main -f tag=v<version>
  ```

The `tag` input is refused for a release that is already published, and for a
dispatch from any ref other than `main`.

A repair dispatched while a release is running waits for it, and a merge that
completes its checks in the meantime replaces it in the queue. That automatic
run then fails at the draft check. Dispatch the repair again.

**A tag with no release at all.** semantic-release pushes the tag before it
creates the draft. If the run dies in between (a GitHub API error, as with
`v0.8.2`), the tag exists with no release. The next automatic release then
fails with "the newest tag … has no release" (issue #168), and the repair path
refuses the tag until a draft exists. Create the draft by hand, then dispatch
the repair:

```sh
gh release create v<version> -R intruder1912/imgdedup --draft --verify-tag --generate-notes
gh workflow run release.yml -R intruder1912/imgdedup --ref main -f tag=v<version>
```

`--generate-notes` writes GitHub's own notes format, not semantic-release's
changelog; edit the draft's notes before dispatching the repair if they
should match the other releases.

Only the newest tag is checked: an older tag without a release (the `v0.0.0`
baseline, the pre-public history, `v0.8.2`) is history and does not block.

**A failure after publishing.** If the `publish` job fails at "Verify the
release is immutable and attested", the release is **already public**. Do not
re-run it (it would fail at "is not a draft"), and the repair path refuses it.
Instead:

- check the setting (`gh api repos/intruder1912/imgdedup/immutable-releases`);
  if it came out mutable, switch the setting on: that one release stays
  mutable;
- if an attestation check failed, see whether `gh release verify v<version>`
  passes now, since the attestation can take a moment to appear;
- if the release itself is broken, fix forward: merge a real `fix:` commit
  through a PR and the next patch version ships. Meanwhile the title and notes
  can still be edited, and the release can be taken off "Latest"
  (`gh release edit v<version> --latest=false`).

If the draft should not ship at all, delete it (`gh release delete
v<version>`). Its tag stays, because the `release-tags` ruleset forbids
deleting it, so semantic-release counts that version as taken and the next
release gets the next number.

### Local pre-flight rehearsal

Before dispatching a real release, `scripts/release-preflight.sh` (or `make
release-preflight`) rehearses the build/package/verify mechanics on this
machine, without creating a tag, touching `main`, or uploading anything:

```sh
make release-preflight                    # or: scripts/release-preflight.sh
scripts/release-preflight.sh --ref v0.5.1 --version 0.5.1 --tag v0.5.1  # rehearse a specific released ref
scripts/release-preflight.sh --keep       # keep the worktree on exit, for inspecting a failure
```

`--ref` builds from that ref's **committed** state — uncommitted working-tree
changes are never rehearsed, matching what a real release actually publishes
(`release.yml` checks out a tag, never a working tree).

It builds two of the seven legs — a glibc Linux target inside a rootless
[podman](https://podman.io/) container, and `aarch64-apple-darwin` natively
when run on Apple Silicon macOS — calling
[`scripts/build-release-artifact.sh`](../../scripts/build-release-artifact.sh),
the same script the `assets` job itself calls, so the two cannot drift apart on
stamping, building, the `--version` assertion, or packaging. Windows and Intel
macOS stay CI-only (no local host for either here). Everything runs inside a
disposable `git worktree`; the real working tree, including `Cargo.toml`, is
never touched.

**On an Apple Silicon dev machine, the Linux leg is not
`x86_64-unknown-linux-gnu`.** Measured directly: running the pinned x86_64 Rust
toolchain under podman's qemu-based emulation is not just slow but unreliable
— `rustc` itself segfaulted under emulation, before any of this project's code
was even compiled. The script does not force that emulation; it lets the
container build for its own native platform instead (`aarch64-unknown-linux-gnu`
on an Apple Silicon host) and says so plainly in its output. That still
exercises the real build/package/verify pipeline end-to-end — it just isn't the
specific leg `release.yml` ships. Run it on an x86_64 host (or trust CI) for a
byte-for-byte rehearsal of that leg. See
[ADR-0015's 2026-08-05 TASK-0334 amendment](../adr/0015-release-publishing-tag-and-github-release.md#amendment-2026-08-05--local-release-pipeline-pre-flight-task-0334)
for the full reasoning.

### Licensing note

`imgdedup` is licensed `MIT OR Apache-2.0`
([ADR-0020](../adr/0020-relicense-mit-or-apache-2.0.md)). Both licenses ask
that their text and the copyright notice travel with a copy, so every archive
bundles `LICENSE-MIT` and `LICENSE-APACHE` next to the binary. The binary
also contains code from the crates it depends on, whose licenses ask the same
for their own notices: those are collected in `THIRD-PARTY-LICENSES.txt`,
bundled beside the other two (see
[Third-party license notices](#third-party-license-notices)). Neither license
obliges the project to offer source with a binary; the earlier GPLv3 §6
analysis ([ADR-0014](../adr/0014-project-license-gpl-3.0-only.md), superseded)
applies only to the releases published under `GPL-3.0-only`, `v0.1.0` to
`v0.6.0`.

### Third-party license notices

The binary depends on about 80 crates, all under permissive licenses
(MIT, Apache-2.0, MIT-0, Unicode-3.0). All of those but MIT-0 ask that the
copyright notice and license text accompany a copy, so every archive bundles
`THIRD-PARTY-LICENSES.txt` (TASK-0348; first bundled in the release after
`v0.7.0`). The `v0.7.0` archives predate it, so the file was attached to that
release as a separate asset on 2026-11-15: `Cargo.lock` is the same at
`v0.7.0` and at the commit the file was generated from, so it is exact for
that binary.

- **The file is committed, not built at release time.**
  `scripts/build-release-artifact.sh` only copies it, so the path that
  produces published binaries runs no extra tool.
- **`make notices` regenerates it** with
  [`cargo-about`](https://github.com/EmbarkStudios/cargo-about) from
  `Cargo.lock`, [`about.toml`](../../about.toml) and the template in
  `scripts/notices/`. Generation reads only the crate sources `Cargo.lock`
  pins and does not use the network beyond fetching them. A Linux container
  and a macOS host produce the same bytes.
- **CI keeps it current.** The `security` job runs `make notices-check`'s
  script whenever a dependency file, the configuration or the file itself
  changes, and fails when the committed file differs from a fresh one.
- **One file covers all seven release targets.** A crate that only one
  platform links (the `windows*` crates, the `objc2*` crates) is listed in
  every archive. Crate versions are left out, so most version bumps do not
  change the file.

When a Dependabot cargo PR changes the notices, the `Notices` workflow
(`.github/workflows/notices.yml`,
[ADR-0026](../adr/0026-regenerate-license-notices-on-dependabot-prs.md))
commits the regenerated file to its branch. GitHub does not start CI by itself
for that commit, so:

1. **Read the notices diff.** No check covers its content. Look for a crate
   newly listed under a text with a placeholder such as
   `<year> <copyright holders>` (its package holds no license file the tool
   finds: check whether its sources name a holder, and name them in the
   template's introduction), and for a changed copyright holder.
2. Select **Approve workflows to run** on the PR.
3. Merge when the checks pass.

Dependabot stops rebasing a PR once someone else has pushed to its branch, and
that includes this workflow; comment `@dependabot recreate` to have it start
again from `main`, which discards every other commit on the branch. To
regenerate by hand instead, check out the branch, run `make notices` and push.
Use the `cargo-about` version pinned in `scripts/install-cargo-about.sh`;
another version may format the file differently.

Known limits:

- Procedural-macro crates, and `core-foundation-sys`, are listed although
  they are not in the binary.
- The Rust standard library and the crates bundled with it are linked into
  the binary, but `cargo-about` cannot see them. The file names them in one
  fixed paragraph that points to `rust-lang/rust` for their license files; it
  does not reproduce those files.
- `blake3`, `mimalloc`, `objc2`, `objc2-encode` and `objc2-foundation` appear with the
  standard text of their license, because their packages hold no license
  file the tool finds. `blake3`'s own file is that same standard text
  with its copyright line filled in, which the introduction repeats. The
  three `objc2` crates ship no license file and name no copyright holder, so
  their section shows the MIT text with its `<year> <copyright holders>`
  placeholder; the file's introduction explains this. `mimalloc` (since 3.7.3)
  ships no license file either and shares that section, but its sources do name
  their holders, so the introduction names them and points to the full notice
  under `libmimalloc-sys`.
