# ADR-0023: Test coverage floor and reporting

- **Status:** accepted
- **Date:** 2026-11-29
- **Deciders:** human owner, architect
- **Implements:** [ADR-0005](0005-mandatory-tdd-and-security-gate.md)
  ("a coverage threshold is enforced once the stack exists")
- **Related:** issue #143, [ADR-0007](0007-technology-stack-rust-clap.md)
  (cargo-llvm-cov), TASK-0301 (which deferred the floor), `Makefile`
  (`make coverage`), `.github/workflows/ci.yml` (`coverage` job), `codecov.yml`

## Context and problem statement

ADR-0005 makes TDD mandatory and promises "a coverage threshold … enforced once
the stack exists … a floor, not a substitute for meaningful assertions".
ADR-0007 chose cargo-llvm-cov to measure it. TASK-0301 wired a `make coverage`
convenience target and deferred the floor "until real deduplication logic
exists". That logic has existed since Phase 3, and nothing enforces coverage.

`make coverage` was also broken. Three tests run the binary under `ulimit -f 1`
to provoke "File too large" write errors. The limit also truncates the
instrumented binary's own `.profraw` profile, and a single corrupt profile makes
`llvm-profdata merge` fail for the whole run, so no report was produced.

Measured on 2026-11-29 by this ADR's own CI job on Linux (`ubuntu-latest`;
those three tests and the test-only `trace_test_support.rs` excluded): **97.15%
of lines, 97.58% of regions, 93.87% of functions**. The lowest file, `apply.rs`,
was at 92.89% of lines. macOS measured almost the same (97.07% of lines).

## Decision drivers

- Fulfil ADR-0005's floor without turning a percentage into the goal.
- The gate must not depend on a third party being up, or on a secret that a
  fork's pull request does not get.
- Visible coverage (a README badge, PR feedback) for a public project.
- Cheap: one extra CI job, run only when code changes.

## Considered options

1. **A fixed floor on line coverage, enforced in CI, with Codecov for display
   (chosen).**
2. A no-regression gate (a PR may not lower coverage against `main`).
3. Reporting only, with no gate.
4. Self-hosted display (job summary only, or a badge written to a branch by
   CI).

## Decision outcome

**Owner rulings, 2026-11-29: option 1, Linux only, on every PR that changes
code.**

- **The floor is 95% of lines**, about two points under the measured baseline,
  so ordinary changes do not trip it. It is raised deliberately when the
  baseline rises and is **never lowered to let a PR pass**. A PR that falls
  under it adds tests or explains in its review why the code is untestable.
  Lines are the measure because they are the one users of the badge read.
  Regions and functions are reported but not gated.
- **CI's `coverage` job** (Linux, `ubuntu-latest`) runs the whole suite once
  under cargo-llvm-cov, using the same trigger as the `rust` job (the `code`
  path filter, or a manual run). It:
  1. writes `lcov.info` and puts the per-file summary in the job summary;
  2. uploads to Codecov, **for display only**: the step is
     `continue-on-error`, so a failed upload never fails the job. The action's
     verification of the Codecov CLI it downloads stays fail-closed
     (`fail_ci_if_error: true`); with `false`, a failed GPG or SHA-256 check
     would only print a message and the unverified CLI would still run with the
     token. The CLI version is pinned (`version:`), and the action uploads only
     `lcov.info` (`disable_search`). A fork's PR uploads tokenless, which Codecov
     allows for public repositories. A same-repository PR without the secret,
     such as Dependabot's, fails to upload, harmlessly;
  3. enforces the floor itself (`cargo llvm-cov report --fail-under-lines`).
  `ci-gate` requires `coverage` to succeed or be skipped, as it does for
  `rust`. No new required context is added to the ruleset.
- **Codecov's own statuses are informational** (`codecov.yml`), so Codecov can
  never block or pass a merge. It provides the README badge, a condensed PR
  comment when coverage changes, and history.
- **Pinned tools:** cargo-llvm-cov 0.9.2 is downloaded as a release binary and
  checked against a SHA-256 pinned by hand. Upstream publishes neither a
  checksums file nor an attestation for it, the same situation as
  `TYPOS_SHA256` in `ci.yml`. `codecov/codecov-action` is pinned by commit and
  kept current by Dependabot. `llvm-tools` is added with `rustup component add`
  in the job only, not in `rust-toolchain.toml`, so the other jobs and the
  release legs do not install it.
- **The three `ulimit -f` tests are skipped under coverage only**:
  `#[cfg_attr(coverage, ignore = "…")]`, where `cfg(coverage)` is set by
  cargo-llvm-cov and declared in `Cargo.toml`'s `[lints.rust]`. They still run
  in every normal `cargo test` and CI test leg, so what they verify is still
  checked. On Linux, their `/dev/full` counterparts still exercise most of the
  same write-error paths, and anything left uncovered is absorbed by the
  floor's margin.
- **Excluded from the measurement:** `src/trace_test_support.rs`, test-only
  support code compiled only under `cfg(test)`.
- **`make coverage`** runs exactly what CI enforces, with the same floor and
  the same exclusion. `COVERAGE_FLOOR_LINES` lives in the Makefile and in
  `ci.yml`, and both say to keep them in step.

### Consequences

- ADR-0005's floor exists. A PR that drops line coverage under 95% fails
  `ci-gate`.
- **Linux only:** code compiled only for macOS or Windows is not measured, and
  `cfg(unix)` tests count but Windows-only ones do not. That is acceptable for a
  floor, and the platform test legs still run everything.
- **Owner setup, outside the repository:** install the Codecov GitHub app for
  the repository and add `CODECOV_TOKEN` as an Actions secret (optionally also
  as a Dependabot secret, so Dependabot's PRs upload too). Until then the
  upload step fails without failing the job, and the badge shows "unknown".
  Coverage data goes to Codecov, a third party; the code is public.
- One extra CI job per code PR, 45 s measured (an uncached, instrumented
  build), free on a public repository.

## Pros and cons of the options

### Option 1: fixed floor in CI, Codecov for display (chosen)

- Good: a simple, predictable rule; the gate is self-contained.
- Good: a badge and PR feedback come with no self-hosted infrastructure.
- Bad: a fixed floor allows slow erosion down to 95%. It is mitigated by the
  Codecov PR comment and by raising the floor deliberately.

### Option 2: no-regression gate

- Good: no erosion.
- Bad: needs `main`'s figure stored and compared, and it fails on harmless
  refactors that delete covered lines. Too strict for a floor.

### Option 3: reporting only

- Good: never in the way.
- Bad: leaves ADR-0005's promise unfulfilled.

### Option 4: self-hosted display

- Good: no third party.
- Bad: either no badge (job summary only), or a CI job with write access to the
  repository to publish one, which adds risk to a repository that keeps write
  access to the release jobs.

## Links

- [cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov)
- [Codecov: commit status configuration](https://docs.codecov.com/docs/commit-status)
