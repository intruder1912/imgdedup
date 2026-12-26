# ADR-0026: Regenerate the license notices on Dependabot cargo PRs

- **Status:** accepted
- **Date:** 2026-12-26
- **Deciders:** architect, human owner
- **Related:** issue #207; ADR-0005 (security gate), ADR-0020 (license),
  ADR-0003 (merge model); PRs #179, #183, #184, #187, #202, #208

## Context and problem statement

`THIRD-PARTY-LICENSES.txt` is generated from `Cargo.lock` and committed. The
required `security` job fails when it is stale. Our own changes are caught
earlier, by `make validate` (#179), but Dependabot runs nothing locally: when
one of its cargo bumps changes the notices, its PR stays red until someone
checks out the branch, runs `make notices` and pushes.

Of the 12 cargo PRs Dependabot opened between 2026-11-28 and 2026-12-26, four
needed new notices:

| PR | Bump | Needed by hand |
|---|---|---|
| #183 | blake3 1.8.7 → 1.8.9 | notices only |
| #202 | mimalloc 0.1.52 → 3.7.3 | notices (and an ADR link we chose to update) |
| #184 | windows-sys 0.61 → 0.101 | notices and code |
| #187 | walkdir 2 → 3 | notices, code and configuration |

So automation would have made two of the twelve PRs green without manual work.
The other two needed a person anyway.

One more fact weighs against treating this as pure toil. In #202 the
regenerated file was *current* but its introduction had become *wrong*: the new
crate ships no license file, and the text said such crates name no copyright
holder. A review found that (#208); no check did.

**Question:** should a workflow regenerate the file on Dependabot's PRs, and if
so, with which trigger and credentials?

## Decision drivers

- Security: no job that handles an unreviewed dependency change should hold
  write access while doing so, and no new long-lived credential.
- Required checks must run on the commit that is merged (ADR-0003, ADR-0005).
- A person still sees what changed in the published notices.
- Effort in proportion to about two PRs a month.

## Considered options

1. **Keep the manual step.**
2. **A workflow that regenerates and pushes with the built-in `GITHUB_TOKEN`.**
3. **The same, pushing with a GitHub App token or personal access token.**
4. **Generate the file at release time** instead of committing it.

## Decision outcome

**Chosen option:** 2, a workflow using `GITHUB_TOKEN`, split into two jobs,
chosen by the human owner on 2026-12-26. It replaces a checkout, a tool run and
a push with one click, and adds no credential.

### Design

A new workflow, separate from `security.yml` so the required job keeps its
read-only token:

- **Trigger:** `pull_request`, limited to changes in `Cargo.toml` or
  `Cargo.lock`. Its jobs run only when the PR's *author* is `dependabot[bot]`
  and its branch is in this repository. The author is tested, not
  `github.actor`, because the actor changes with whoever pushes.
- **Job 1, `generate`** (`contents: read`, no token left on disk): checks out
  the PR's head commit, not the merge commit, runs `scripts/notices.sh` with the
  pinned `cargo-about`, and uploads the file as an artifact if it changed.
- **Job 2, `commit`** (`contents: write`): runs only if job 1 found a change. It
  checks nothing out and runs nothing from the branch. It takes one regular
  file of the expected name from the artifact and commits it under a fixed path
  through GitHub's `createCommitOnBranch` API. The request names the head
  commit job 1 used, so GitHub refuses it if the branch has moved meanwhile,
  and the run for the newer commit does the work.
- **One pin:** `security.yml` and the new workflow install `cargo-about`
  through one shared script, so version and checksum are stated once. The
  script is in `security.yml`'s `notices` path filter, so changing the pin runs
  the check.
- **The check stays.** `security` still runs `scripts/notices.sh --check`. The
  workflow only repairs the file; it is not trusted to have done so. It checks
  the merge commit, so a branch far enough behind `main` can still be red.
- **No `[dependabot skip]` marker.** Dependabot stops rebasing a PR once anyone
  else has pushed to it. The marker would let it overwrite this workflow's
  commit, but GitHub does not say what then happens to a person's later commit
  on the same branch. `@dependabot recreate` is the explicit way to start over.

### What the owner does on such a PR

GitHub does not start CI by itself for a push made with `GITHUB_TOKEN`. For a
pull request it creates the runs in an *approval-required* state, and the merge
box shows **Approve workflows to run**. Until that is clicked, the new commit
has no passing required checks and cannot be merged without the owner's bypass
(ADR-0003). The steps become: read the notices diff, click approve, merge when
green.

### Why the write access is acceptable

- Generation runs no code from the updated crates: `cargo fetch` downloads
  sources, and `cargo-about` reads metadata and license texts. Build scripts
  and procedural macros are not compiled. The split is a second layer, in case
  that changes or `cargo-about` has a defect.
- **The token could do more than this workflow does.** `contents: write` also
  covers merging a PR whose required checks are green, creating tags and
  editing releases; ADR-0003 requires no approval that would stop it. The
  protection is therefore that job 2 runs no untrusted code, not that the token
  is harmless. `release.yml` already holds a token of the same kind.
- Job 2 treats the artifact as data. It never executes or interprets it, and a
  compromised job 1 could still only change the content of one file. A hostile
  crate can put unwanted text in the notices, visible in the diff.
- `pull_request` is enough, because GitHub lets a workflow raise the token of a
  Dependabot-triggered run with `permissions:`. The riskier
  `pull_request_target` and `workflow_run` triggers are not needed.
- The token expires with the job, and the ruleset refuses direct pushes to
  `main`.

### Consequences

- Positive: bumps that need only new notices take one click.
- Negative: a second workflow to maintain, and one more job with a
  `contents: write` token.
- Negative: Dependabot no longer rebases a PR this workflow has committed to,
  the same as after a manual fix today.
- Negative: the red check no longer prompts anyone to look at the notices. The
  commit message therefore asks for the diff to be read, and `release.md` says
  what to look for: a crate newly listed under a placeholder text, or a changed
  holder.
- Neutral: bumps that also need code still need a person, who pushes on top of
  the regenerated file.

### To verify on the first affected Dependabot PR

The jobs run only on Dependabot's PRs, so the PR that adds the workflow cannot
exercise them. One thing rests on GitHub's documentation alone: that the
approval prompt appears for a commit to a PR *Dependabot* opened. The
documentation describes a workflow that "creates or updates a pull request".

If the prompt does not appear, the fallback is the manual step, as before, and
this decision goes back to the owner.

## Pros and cons of the options

### Option 1: keep the manual step

- Good: nothing to build, no write access, and a person always looks.
- Bad: every affected PR needs a local checkout with the pinned tool version.

### Option 2: workflow with `GITHUB_TOKEN`

- Good: no stored credential; the approval click keeps a person in the loop.
- Bad: not fully automatic; depends on GitHub's approval behaviour.

### Option 3: workflow with an App token or personal access token

- Good: CI starts without a click.
- Bad: a long-lived credential with write access to the repository, made
  available to Dependabot-triggered runs, to be stored, rotated and protected.
  That is out of proportion to saving a click.

### Option 4: generate at release time

- Good: the file can never be stale, and no PR fails over it.
- Bad: it puts another tool on the path that builds published binaries, which
  `release.md` deliberately avoids. Problems would surface during a release
  instead of on the PR that caused them, and nobody would review the text.

## Links

- [Third-party license notices](../process/release.md#third-party-license-notices)
- [Triggering a workflow from a workflow](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow)
  — `GITHUB_TOKEN` pushes and the approval-required state.
- [Troubleshooting Dependabot on GitHub Actions](https://docs.github.com/en/code-security/dependabot/troubleshooting-dependabot/troubleshooting-dependabot-on-github-actions)
  — default token, secrets, `permissions:`.
- [Managing pull requests for dependency updates](https://docs.github.com/en/code-security/dependabot/working-with-dependabot/managing-pull-requests-for-dependency-updates)
  — rebasing and `[dependabot skip]`.
