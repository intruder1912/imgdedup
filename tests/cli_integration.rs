/// Integration tests for the imgdedup CLI.
///
/// These tests run the real binary via `assert_cmd` and verify process exit
/// codes and stdout/stderr content.  They map directly to the acceptance
/// criteria in TASK-0301, ADR-0008, and PRD-0001 §8/§9.
mod support;

use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::PathBuf;
use support::images::{ImageFormat, image_bytes};
use support::tree::{FileSpec, materialize};

fn cmd() -> Command {
    Command::cargo_bin("imgdedup").unwrap()
}

// ── Exit-code invariants (ADR-0008, AC-12) ────────────────────────────────

/// A successful invocation (valid path, no dedup logic yet) exits 0.
/// Maps to: AC-12 ("a successful run exits 0"), exit_code::SUCCESS.
#[test]
fn successful_invocation_exits_0() {
    cmd().arg(".").assert().code(0);
}

/// Invoking with no path argument errors with a non-zero exit.
/// clap exits 2 on parse errors.
/// Maps to: "invoking with none errors clearly", exit_code::USAGE (2).
#[test]
fn no_path_exits_nonzero() {
    cmd().assert().failure().code(2);
}

/// `--delete` without `--apply` exits 2 (usage error, TASK-0323 — owner
/// ruling 2026-08-03: a refused flag *combination* is a usage error, the
/// same bucket as clap's own parse-time argument errors, not a run-level
/// error). Caught by post-parse semantic validation (`cli::validate()`)
/// rather than by clap itself, but both land on the same code because both
/// mean "the invocation itself was wrong." Maps to: AC-12 ("--delete
/// without --apply is rejected"), exit_code::USAGE (2).
#[test]
fn delete_without_apply_exits_2() {
    cmd().arg(".").arg("--delete").assert().failure().code(2);
}

/// `--delete` without `--apply` prints a clear error message mentioning --apply.
/// Maps to: AC-12 ("with a clear error").
///
/// Also pins the `error: ` prefix on the *printed* line: `cli::validate()`
/// returns the bare message and `main.rs` adds the prefix at the stderr call
/// site, uniformly with every other diagnostic (TASK-0217). The unit test in
/// `cli.rs` pins the other half (that the returned message has no prefix), so
/// only the pair of assertions keeps the prefix from silently vanishing.
#[test]
fn delete_without_apply_prints_clear_error() {
    cmd()
        .arg(".")
        .arg("--delete")
        .assert()
        .failure()
        .stderr(predicate::str::contains("error: --delete"))
        .stderr(predicate::str::contains("--apply"));
}

/// An unknown flag exits 2 (clap parse error).
/// Maps to: "a clap parse error (unknown flag) exits 2".
#[test]
fn unknown_flag_exits_2() {
    cmd()
        .arg(".")
        .arg("--not-a-real-flag")
        .assert()
        .failure()
        .code(2);
}

/// A bad `--keep` value exits 2 (clap parse error).
/// Maps to: "`--keep` rejects values other than shortest|oldest|newest".
#[test]
fn bad_keep_value_exits_2() {
    cmd()
        .arg(".")
        .arg("--keep")
        .arg("invalid-strategy")
        .assert()
        .failure()
        .code(2);
}

// ── --version / -V (ADR-0014 TASK-0219 amendment) ─────────────────────────
//
// `src/cli.rs`'s own unit tests already pin the exact rendered strings via
// clap's `render_long_version()`/`render_version()`; these two run the real
// binary end to end, the same way every other exit-code/stdout contract in
// this file is verified through the actual process rather than the library
// surface alone.

/// `imgdedup --version` exits 0, writes nothing to stderr, and stdout is
/// exactly the 6-line GNU-style license/copyright block. The version and the
/// Source URL are the two things a `Cargo.toml` change could actually drift,
/// so both are interpolated from `env!` rather than hand-typed here.
#[test]
fn version_flag_prints_the_full_license_block_and_exits_0() {
    let expected = format!(
        "imgdedup {}\n\
         Copyright (C) 2026 the imgdedup authors\n\
         License MIT OR Apache-2.0: see LICENSE-MIT and LICENSE-APACHE\n\
         This is free software: you are free to change and redistribute it.\n\
         There is NO WARRANTY, to the extent permitted by law.\n\
         Source: {}\n",
        env!("CARGO_PKG_VERSION"),
        env!("CARGO_PKG_REPOSITORY"),
    );

    cmd()
        .arg("--version")
        .assert()
        .code(0)
        .stderr("")
        .stdout(expected);
}

/// `imgdedup -V` exits 0 and stdout is exactly `imgdedup <version>\n` — the
/// stable, one-line, machine-readable form `scripts/build-release-artifact.sh`
/// and the Claude plugin's preflight both depend on.
#[test]
fn short_version_flag_prints_exactly_one_line_and_exits_0() {
    let expected = format!("imgdedup {}\n", env!("CARGO_PKG_VERSION"));

    cmd().arg("-V").assert().code(0).stderr("").stdout(expected);
}

// ── --help surface (TASK-0301 AC) ─────────────────────────────────────────

/// `--help` and `-h` are user-facing text: they must not cite the project's
/// internal requirement, criterion, decision or task identifiers (TASK-0344).
#[test]
fn help_text_cites_no_internal_identifiers() {
    for flag in ["--help", "-h"] {
        let output = cmd().arg(flag).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("--output"), "{flag} printed the help text");
        for prefix in ["FR-", "AC-", "NFR-", "ADR-", "TASK-", "PRD-"] {
            let hit = stdout.lines().find(|line| {
                line.match_indices(prefix).any(|(i, _)| {
                    let before_ok = !line[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric());
                    let after_digit = line[i + prefix.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_digit());
                    before_ok && after_digit
                })
            });
            assert_eq!(hit, None, "{flag} cites an internal `{prefix}` id");
        }
    }
}

/// `--overwrite-output` only means something next to `--output` (TASK-0342).
#[test]
fn overwrite_output_without_output_is_a_usage_error() {
    let dir = tempfile::tempdir().unwrap();
    let output = cmd()
        .arg(dir.path())
        .arg("--overwrite-output")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--overwrite-output requires --output"),
        "{stderr}"
    );
    let help = cmd().arg("--help").output().unwrap();
    assert!(String::from_utf8_lossy(&help.stdout).contains("--overwrite-output"));
}

/// `--help` lists every PRD §8 flag.
/// Maps to: "imgdedup --help lists every PRD §8 flag".
#[test]
fn help_lists_all_flags() {
    let output = cmd().arg("--help").output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);

    // Positional argument
    assert!(
        stdout.contains("PATH"),
        "--help must mention the PATH positional argument"
    );

    // Scope flags
    assert!(
        stdout.contains("--no-recurse"),
        "--help must list --no-recurse"
    );
    assert!(stdout.contains("--hidden"), "--help must list --hidden");
    assert!(
        stdout.contains("--follow-symlinks"),
        "--help must list --follow-symlinks"
    );
    assert!(stdout.contains("--ext"), "--help must list --ext");

    // Keeper selection
    assert!(stdout.contains("--keep"), "--help must list --keep");
    assert!(
        stdout.contains("shortest"),
        "--help must mention the 'shortest' keep rule"
    );
    assert!(
        stdout.contains("oldest"),
        "--help must mention the 'oldest' keep rule"
    );
    assert!(
        stdout.contains("newest"),
        "--help must mention the 'newest' keep rule"
    );

    // Actions
    assert!(stdout.contains("--apply"), "--help must list --apply");
    assert!(stdout.contains("--delete"), "--help must list --delete");

    // Output flags
    assert!(stdout.contains("--json"), "--help must list --json");
    assert!(
        stdout.contains("--exit-code"),
        "--help must list --exit-code"
    );
    assert!(
        stdout.contains("--no-progress"),
        "--help must list --no-progress"
    );
    assert!(
        stdout.contains("--timings"),
        "--help must list --timings (ADR-0017)"
    );
}

// ── Valid flag combinations ───────────────────────────────────────────────

// ── Destructive actions (slice S3) ───────────────────────────────────────────
//
// **Every test in this section scans a temporary directory it created.** One of
// these used to run `imgdedup . --apply --delete` against the repository
// working directory; that was harmless only while both flags were inert, and
// became a real removal the moment TASK-0309 wired `--apply` up. No test may
// point a destructive flag at a directory it does not own.

/// Builds a tree with one duplicate pair (`a.png` ≡ `b.png`) plus a unique
/// file, and returns the temp dir with the three paths. `a.png` is the keeper
/// under the default `shortest` rule (equal depth, equal length, lexicographic
/// tie-break).
fn duplicate_tree() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let dup_bytes = image_bytes(ImageFormat::Png, 21, 64);
    let other = image_bytes(ImageFormat::Png, 22, 64);
    let a = dir.path().join("a.png");
    let b = dir.path().join("b.png");
    let u = dir.path().join("u.png");
    fs::write(&a, &dup_bytes).unwrap();
    fs::write(&b, &dup_bytes).unwrap();
    fs::write(&u, &other).unwrap();
    (dir, a, b, u)
}

/// AC-7 (FR-11): `--apply --delete` permanently removes the non-keeper. Uses
/// the delete path rather than the trash path because deletion is deterministic
/// on every platform, so "it is really gone" can be asserted strictly.
#[test]
fn apply_delete_permanently_removes_non_keepers_and_keeps_the_keeper() {
    let (dir, a, b, u) = duplicate_tree();

    cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .assert()
        .code(0)
        .stdout(predicate::str::contains("Deleted 1 file:"))
        .stdout(predicate::str::contains("b.png"));

    assert!(a.exists(), "the keeper must survive (NFR-1)");
    assert!(!b.exists(), "the non-keeper must be gone (AC-7)");
    assert!(u.exists(), "an unrelated file must not be touched");
}

/// AC-3 (FR-10, NFR-1): `--apply` moves the non-keeper to the OS trash.
///
/// The safety invariants are asserted unconditionally; whether trashing
/// *succeeds* is environment-dependent by design (ADR-0009 — a box with no
/// usable trash reports a per-file skip and the run continues), so the
/// non-keeper is allowed to be either trashed or reported as skipped. What is
/// never allowed is the keeper disappearing, an unrelated file being touched,
/// or a trash failure escalating into a deletion.
#[test]
fn apply_trashes_non_keepers_or_reports_why_not() {
    let (dir, a, b, u) = duplicate_tree();

    let out = cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--no-progress")
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(a.exists(), "the keeper must survive (NFR-1)");
    assert!(u.exists(), "an unrelated file must not be touched");

    if b.exists() {
        // Trash unavailable: it must have been reported, not silently ignored,
        // and above all not deleted instead.
        assert!(
            stdout.contains("Trashed 0 files.") && stdout.contains("Skipped (left in place):"),
            "an untrashed file must be reported as skipped; stdout:\n{stdout}\nstderr:\n{stderr}"
        );
    } else {
        assert!(
            stdout.contains("Trashed 1 file:") && stdout.contains("b.png"),
            "a trashed file must be reported; stdout:\n{stdout}"
        );
    }
}

/// A run whose scan was incomplete must not act. A root that could not be read
/// means the tool did not see what it was asked to see, which is a poor basis
/// for an irreversible action — and the most likely cause is a typo in one of
/// several paths.
#[test]
fn a_scan_root_that_cannot_be_read_blocks_the_apply() {
    let (dir, a, b, u) = duplicate_tree();

    cmd()
        .arg(dir.path())
        .arg("/definitely/not/a/real/path-imgdedup")
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("not applying"));

    assert!(a.exists(), "nothing may be removed from a partial scan");
    assert!(b.exists(), "including the otherwise-removable duplicate");
    assert!(u.exists());
}

/// FR-21 (ADR-0018 §9 #6): an apply-time removal line is routine status, not
/// a failure. With stdout not an interactive terminal — as here, and always
/// under `--json` — it is written to **neither** stream: stderr is reserved
/// for genuine failures, and stdout must stay exactly the report. The report's
/// performed-actions section remains the authoritative record of the removal
/// (and `--output` captures each one as it happens, for a run that is killed
/// partway through).
#[test]
fn removal_lines_are_not_written_when_stdout_is_not_a_terminal() {
    let (dir, _a, b, _u) = duplicate_tree();

    let out = cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        !stderr.contains("deleted: "),
        "apply-time removal lines are routine status: with stdout not a \
         terminal they are written to neither stream; got stderr:\n{stderr}"
    );
    assert!(
        stdout.contains("b.png"),
        "the report's performed-actions section remains the authoritative \
         record of the removal; got stdout:\n{stdout}"
    );
    assert!(!b.exists());
}

/// AC-29's other half, observable without a pty: with nothing going wrong,
/// an `--apply` run with `--no-progress` leaves stderr completely empty —
/// stderr carries genuine failures only (FR-21).
#[test]
fn clean_apply_run_writes_nothing_to_stderr_without_progress() {
    let (dir, _a, _b, _u) = duplicate_tree();

    let out = cmd()
        .arg(dir.path())
        .args(["--apply", "--delete", "--no-progress"])
        .output()
        .expect("imgdedup must spawn");

    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "expected an empty stderr; got:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// AC-5 (FR-12): re-running `--apply` on an already-deduplicated tree takes
/// zero actions and changes nothing.
#[test]
fn a_second_apply_run_is_a_no_op() {
    let (dir, a, b, u) = duplicate_tree();

    cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .assert()
        .code(0);
    assert!(!b.exists());

    // Second run: nothing left to group, so nothing to do.
    cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .assert()
        .code(0)
        .stdout(predicate::str::contains("No duplicate groups found."))
        .stdout(predicate::str::contains("Deleted 0 files."));

    assert!(a.exists(), "the keeper still stands after a second run");
    assert!(u.exists());
}

/// AC-11 (FR-9 → FR-10 parity): for an unchanged tree, what the dry run says it
/// would remove is exactly what the apply removes.
#[test]
fn the_dry_run_predicts_exactly_what_apply_removes() {
    let (dir, _a, b, _u) = duplicate_tree();

    let dry = cmd()
        .arg(dir.path())
        .arg("--json")
        .arg("--no-progress")
        .output()
        .expect("run");
    let dry: serde_json::Value = serde_json::from_slice(&dry.stdout).expect("valid JSON");
    assert_eq!(dry["mode"], "dry-run", "a plain run must not claim to act");
    let intended: Vec<String> = dry["groups"][0]["removable"]
        .as_array()
        .expect("removable array")
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_owned())
        .collect();

    let applied = cmd()
        .arg(dir.path())
        .arg("--json")
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .output()
        .expect("run");
    let applied: serde_json::Value = serde_json::from_slice(&applied.stdout).expect("valid JSON");
    assert_eq!(applied["mode"], "delete", "the mode reports what happened");
    let removed: Vec<String> = applied["actions"]["removed"]
        .as_array()
        .expect("actions.removed array")
        .iter()
        .map(|p| p.as_str().unwrap().to_owned())
        .collect();

    assert_eq!(
        intended, removed,
        "the dry run's intended removals must match what apply actually removed"
    );
    assert!(!b.exists());
}

/// A removal that *fails* is reported and the file is left in place — and the
/// run never falls back to a different mechanism (NFR-1, ADR-0009).
///
/// Genuine end-to-end coverage of the failure path: the duplicate lives in a
/// sub-directory made read-only after the files are written, so the scan can
/// still read it (read permission on the directory and the file) while
/// `remove_file` cannot unlink it (that needs write permission on the parent).
/// Unix-only because Windows permissions do not model this the same way.
#[cfg(unix)]
#[test]
fn a_removal_that_fails_is_reported_and_the_file_survives() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = image_bytes(ImageFormat::Png, 24, 64);
    let keeper = dir.path().join("a.png");
    let locked_dir = dir.path().join("sub");
    fs::create_dir(&locked_dir).unwrap();
    let victim = locked_dir.join("b.png");
    fs::write(&keeper, &bytes).unwrap();
    fs::write(&victim, &bytes).unwrap();

    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o555)).unwrap();

    let out = cmd()
        .arg(dir.path())
        .arg("--apply")
        .arg("--delete")
        .arg("--no-progress")
        .output()
        .expect("run");
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Restore permissions so the temp dir can be cleaned up.
    fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o755)).unwrap();

    assert!(
        victim.exists(),
        "a file whose removal failed must still be there; stdout:\n{stdout}"
    );
    assert!(keeper.exists(), "the keeper is untouched");
    assert!(
        stdout.contains("Deleted 0 files.") && stdout.contains("Skipped (left in place):"),
        "the failure must be reported, not swallowed; stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("removal failed"),
        "the reason must say the removal failed; stdout:\n{stdout}"
    );
}

/// `--keep newest` is accepted.
#[test]
fn keep_newest_is_accepted() {
    cmd().arg(".").arg("--keep").arg("newest").assert().code(0);
}

/// `--keep oldest` is accepted.
#[test]
fn keep_oldest_is_accepted() {
    cmd().arg(".").arg("--keep").arg("oldest").assert().code(0);
}

/// `--exit-code` flag is accepted (constant defined; behavior wired in TASK-0311).
///
/// Scans an empty temp dir, not the repository root: with `--exit-code` the
/// exit status depends on whether duplicates are *found*, so pointing it at the
/// working tree makes the assertion depend on whatever happens to sit in the
/// repo (`target/`, and — since the release tooling landed — `node_modules/`,
/// which does contain duplicate images). The flag-acceptance assertion needs a
/// controlled, duplicate-free input.
#[test]
fn exit_code_flag_is_accepted() {
    let dir = tempfile::tempdir().expect("tempdir");
    cmd().arg(dir.path()).arg("--exit-code").assert().code(0);
}

/// `--json` flag is accepted.
#[test]
fn json_flag_is_accepted() {
    cmd().arg(".").arg("--json").assert().code(0);
}

/// Multiple paths are accepted.
#[test]
fn multiple_paths_are_accepted() {
    cmd().arg(".").arg(".").assert().code(0);
}

/// All scope flags together are accepted.
#[test]
fn all_scope_flags_accepted() {
    cmd()
        .arg(".")
        .arg("--no-recurse")
        .arg("--hidden")
        .arg("--follow-symlinks")
        .arg("--ext")
        .arg("jpg,png")
        .assert()
        .code(0);
}

// ── TASK-0319: overlapping/duplicate scan roots ───────────────────────────

/// `imgdedup <dir> <dir>` must not report the tree's own files as
/// hard-linked to themselves. Before the fix, walking the same root twice
/// gave every file two identical `Candidate`s, which the engine's identity
/// collapse correctly (but misleadingly) reported as a hard-link set of one
/// file to itself — masking the fact that nothing was actually checked
/// against anything.
#[test]
fn same_root_given_twice_reports_no_duplicates_not_a_self_hard_link() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize(
        dir.path(),
        &[FileSpec {
            rel_path: "a.png".into(),
            bytes: image_bytes(ImageFormat::Png, 1, 64),
            mtime: 1_700_000_000,
        }],
        &[],
    );

    cmd()
        .arg(dir.path())
        .arg(dir.path())
        .assert()
        .code(0)
        .stdout(predicate::str::contains("No duplicate groups found."))
        .stdout(predicate::str::contains("hard-link").not());
}

/// Overlapping roots (`<dir> <dir>/sub`) must not double-count `sub`'s
/// files, and a genuine duplicate elsewhere in the tree must still be
/// detected — proving the root-level dedup neither creates false hard-link
/// sets nor hides real ones.
#[test]
fn overlapping_roots_do_not_double_count_and_still_find_real_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = image_bytes(ImageFormat::Png, 1, 64);
    materialize(
        dir.path(),
        &[
            FileSpec {
                rel_path: "top.png".into(),
                bytes: payload.clone(),
                mtime: 1_700_000_000,
            },
            FileSpec {
                rel_path: "dup_of_top.png".into(),
                bytes: payload,
                mtime: 1_700_000_000,
            },
            FileSpec {
                rel_path: "sub/nested.png".into(),
                bytes: image_bytes(ImageFormat::Png, 2, 64),
                mtime: 1_700_000_000,
            },
        ],
        &[],
    );

    cmd()
        .arg(dir.path())
        .arg(dir.path().join("sub"))
        .assert()
        .code(0)
        .stdout(predicate::str::contains(
            "Summary: 1 duplicate group, 2 files, 64 bytes reclaimable.",
        ))
        // Review finding: this substring alone also matches the buggy
        // behavior (main's summary reads "...; 1 already-deduplicated
        // hard-link set (nothing to reclaim)." because sub/nested.png was
        // walked twice and collapsed with itself). The exact trailing
        // period above already rules that out, but assert the absence of
        // any hard-link mention explicitly so this test actually pins the
        // double-count bug rather than only the "real duplicates still
        // found" half.
        .stdout(predicate::str::contains("hard-link").not());
}

/// A nonexistent scan root must exit 1 AND explain itself on stderr
/// (run-level error, ADR-0008; resilience review 2026-07 finding F1 —
/// previously the run failed silently).
#[test]
fn nonexistent_root_prints_error_to_stderr_and_exits_1() {
    cmd()
        .arg("/definitely/not/a/real/path-imgdedup-f1")
        .assert()
        .code(1)
        .stderr(predicates::str::contains("not/a/real/path-imgdedup-f1"));
}

/// TASK-0318: a hostile path containing a raw control character must never
/// reach the terminal verbatim via stderr — that would let a malicious
/// argument (or, via the same code path, a malicious filename) inject
/// terminal escape sequences. No filesystem write is needed: the nonexistent-
/// root error path (above) already prints the path back on stderr, so a
/// control character can ride directly in the CLI argument.
#[test]
fn nonexistent_root_with_control_char_is_escaped_not_raw_on_stderr() {
    let evil_path = "/definitely/not/a/real/evil\u{1b}[2Jpath-imgdedup-f2";
    let out = cmd().arg(evil_path).output().unwrap();

    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    // Also relies on progress emitting no ANSI under `.output()` capture
    // (stderr is not a TTY here, so `Progress` never writes `\x1b[K`,
    // progress.rs). If that ever regressed, this assertion would fail too —
    // noted so a future failure here is diagnosable rather than puzzling.
    assert!(
        !stderr.contains('\u{1b}'),
        "the raw ESC byte must never reach stderr; got {stderr:?}"
    );
    assert!(
        stderr.contains("\\u{1b}"),
        "the ESC must render as a visible escape instead; got {stderr:?}"
    );
    assert!(
        stderr.contains("evil") && stderr.contains("path-imgdedup-f2"),
        "the rest of the path must still be visible; got {stderr:?}"
    );
}

/// `--json` must emit a single valid JSON document on stdout (FR-14, AC-8),
/// with the stable top-level fields present.
#[test]
fn json_flag_emits_valid_json_document() {
    let out = cmd().arg(".").arg("--json").output().unwrap();
    assert!(out.status.success());
    let v: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json stdout must parse as JSON");
    assert_eq!(v["schema_version"], 1);
    assert!(v["groups"].is_array());
    assert!(v["totals"].is_object());
    assert!(v["warnings"].is_array());
    assert!(v["root_errors"].is_array());
}

// ── Progress indication (FR-19, TASK-0315, AC-20..AC-24) ──────────────────
//
// `src/progress.rs` unit tests already cover the renderer in isolation
// (AC-21 TTY, AC-22 non-TTY, AC-23 disabled) with an injected writer/tty
// flag; `src/engine.rs` unit tests already cover the "advances sum to the
// total" invariant. These tests instead exercise the real binary end to
// end: the stdout-purity contract (AC-20), the output-only guarantee
// (AC-24), and the non-TTY fallback / opt-out as observed through an actual
// child process's stdio pipes (AC-22 / AC-23).

/// Fixed mtime for the progress fixture tree — arbitrary but constant, so
/// the tree (and therefore every run over it) is fully deterministic.
const PROGRESS_MTIME: i64 = 1_700_000_000;

/// Materialize a small tree with three genuine duplicate pairs across three
/// distinct image formats (six confirmed files total). This is large enough
/// to drive the pipeline through Scanning -> Hashing -> Verifying with more
/// than one file per phase (so a real run actually produces progress
/// output and multiple duplicate groups), while staying small enough that
/// the exact stderr shape stays predictable across platforms/CI. Every file
/// is a genuinely valid, sniff-confirmed image, and the tree contains no
/// unreadable files, symlinks, or nonexistent paths — so a run over it is
/// guaranteed (by construction) to produce zero warnings and zero root
/// errors, which is exactly what the AC-23 test below relies on.
fn materialize_progress_fixture(root: &std::path::Path) {
    let pairs = [
        (ImageFormat::Png, 1u8),
        (ImageFormat::Jpeg, 2u8),
        (ImageFormat::Bmp, 3u8),
    ];
    let mut files = Vec::new();
    for (i, (format, seed)) in pairs.into_iter().enumerate() {
        let ext = format.extension();
        let bytes = image_bytes(format, seed, 64);
        files.push(FileSpec {
            rel_path: format!("dir{i}/a.{ext}"),
            bytes: bytes.clone(),
            mtime: PROGRESS_MTIME,
        });
        files.push(FileSpec {
            rel_path: format!("dir{i}/copy.{ext}"),
            bytes,
            mtime: PROGRESS_MTIME,
        });
    }
    materialize(root, &files, &[]);
}

/// Progress phase labels (`src/progress.rs` `Phase::label`), used to detect
/// any progress text that leaked onto a stream it must not touch.
const PROGRESS_MARKERS: [&str; 3] = ["scanning", "hashing", "verifying"];

/// AC-20 (FR-19, stdout purity, default report): with progress enabled (the
/// default), a completed run's stdout is **exactly** the human report — no
/// progress text anywhere in it — while the progress phases appear on
/// stderr instead (positive control proving progress actually ran, so the
/// stdout-purity assertion above cannot pass vacuously because progress was
/// silent for some unrelated reason).
#[test]
fn progress_enabled_default_report_stdout_has_no_progress_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    // Positive control: the tree really was scanned and really did produce
    // a report (three duplicate pairs, one per format).
    assert!(
        stdout.contains("Group 1/3") && stdout.contains("Summary: 3 duplicate groups"),
        "expected the real report on stdout; got:\n{stdout}"
    );

    for marker in PROGRESS_MARKERS.iter().copied().chain(["\r", "\x1b"]) {
        assert!(
            !stdout.contains(marker),
            "stdout must not contain progress marker {marker:?} (AC-20); got:\n{stdout:?}"
        );
    }

    assert!(
        PROGRESS_MARKERS.iter().any(|m| stderr.contains(m)),
        "expected progress phase text on stderr instead (positive control); got:\n{stderr}"
    );
}

/// AC-20 (FR-19, stdout purity, `--json`): the same guarantee holds for
/// `--json` — stdout is a single valid JSON document with no progress text
/// mixed in, verified by actually parsing it rather than string-matching.
#[test]
fn progress_enabled_json_stdout_is_single_valid_json_with_no_progress_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd()
        .arg(dir.path())
        .arg("--json")
        .output()
        .expect("imgdedup must spawn");
    assert!(out.status.success());

    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .expect("--json stdout must parse as a single JSON document even with progress enabled");
    let groups = doc["groups"]
        .as_array()
        .expect("groups must be a JSON array");
    assert_eq!(
        groups.len(),
        3,
        "positive control: 3 duplicate groups expected"
    );

    let stdout = String::from_utf8_lossy(&out.stdout);
    for marker in PROGRESS_MARKERS.iter().copied().chain(["\r", "\x1b"]) {
        assert!(
            !stdout.contains(marker),
            "--json stdout must not contain progress marker {marker:?} (AC-20); got:\n{stdout:?}"
        );
    }

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        PROGRESS_MARKERS.iter().any(|m| stderr.contains(m)),
        "expected progress phase text on stderr even in --json mode; got:\n{stderr}"
    );
}

/// TASK-0317, end-to-end through the real binary (piped/non-TTY capture, as
/// with every other progress CLI test — the live in-place TTY count itself
/// is exercised directly against `Progress<Vec<u8>>` in `progress.rs`'s and
/// `enumerate.rs`'s own unit tests, which can observe intermediate values; a
/// subprocess's captured output can only ever show the final state on each
/// stream). Two regressions an architect review caught, both now pinned
/// here as the end-to-end guard for the whole class of bug:
///
/// 1. Non-TTY output must **not** show the new "files found" count — a
///    non-TTY repaint of Scanning happens at most once, at phase entry
///    before anything is counted, so including it there would freeze at a
///    permanently false "0 files found" instead of the old, neutral
///    "scanning..." (which made no claim at all).
/// 2. Hashing must start at `0 of N (0%)`, not carry Scanning's internal
///    "files found" counter forward — `set_total` must reset the numerator,
///    or the whole hashing phase renders as already-100%-complete from its
///    first repaint.
#[test]
fn scanning_stays_bare_on_non_tty_and_hashing_starts_at_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("scanning...\n"),
        "non-TTY scanning must stay the bare, neutral line; got:\n{stderr:?}"
    );
    assert!(
        !stderr.contains("found"),
        "non-TTY must never show the found-count (it would be stale/false); got:\n{stderr:?}"
    );
    assert!(
        stderr.contains("hashing: 0 of 6 (0%)"),
        "hashing must start at 0, not carry Scanning's internal counter \
         forward (the 6-format progress fixture has 6 confirmed files); got:\n{stderr}"
    );
}

/// AC-24 (FR-19, output-only), default report: for identical inputs/flags,
/// stdout is **byte-identical** whether progress is on (default) or off
/// (`--no-progress`). This is the load-bearing test for the whole unit —
/// progress must perturb neither results nor stdout ordering. It would
/// catch, for example: progress writes mistakenly routed to stdout, a
/// shared buffer/lock accidentally serializing output differently under
/// the two sinks, or a progress call site that (bug) mutates pipeline state
/// as a side effect instead of being a pure observer.
#[test]
fn progress_on_off_default_report_stdout_is_byte_identical() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let with_progress = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    let without_progress = cmd()
        .arg(dir.path())
        .arg("--no-progress")
        .output()
        .expect("imgdedup must spawn");

    assert!(with_progress.status.success());
    assert!(without_progress.status.success());
    assert_eq!(
        with_progress.stdout, without_progress.stdout,
        "AC-24: default-report stdout must be byte-identical whether progress is on or off"
    );
}

/// AC-24 (FR-19, output-only), `--json`: the same byte-identical guarantee
/// holds for the machine-readable format.
#[test]
fn progress_on_off_json_stdout_is_byte_identical() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let with_progress = cmd()
        .arg(dir.path())
        .arg("--json")
        .output()
        .expect("imgdedup must spawn");
    let without_progress = cmd()
        .arg(dir.path())
        .arg("--json")
        .arg("--no-progress")
        .output()
        .expect("imgdedup must spawn");

    assert!(with_progress.status.success());
    assert!(without_progress.status.success());
    assert_eq!(
        with_progress.stdout, without_progress.stdout,
        "AC-24: --json stdout must be byte-identical whether progress is on or off"
    );
}

/// AC-23 (FR-19, opt-out) through the real binary: with `--no-progress`,
/// nothing progress-related reaches stderr.
///
/// Honesty note (per the task brief): stderr is also where legitimate
/// diagnostics land (per-file warnings, `error:` root-error lines), so a
/// blanket "stderr is empty" assertion would be dishonest for an arbitrary
/// tree — it could pass merely because *nothing at all* went wrong, telling
/// us nothing about progress specifically. We deliberately use
/// `materialize_progress_fixture`, which by construction (see its doc
/// comment) is a warning-free, root-error-free tree — every file is a
/// genuinely valid, sniff-confirmed image, nothing is unreadable, and the
/// root path exists. That lets us assert stderr is fully empty here as the
/// strongest possible check for "nothing progress-related", while the
/// comment above documents why this specific assertion doesn't generalize
/// to arbitrary trees with real diagnostics.
#[test]
fn no_progress_flag_produces_no_progress_text_on_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd()
        .arg(dir.path())
        .arg("--no-progress")
        .output()
        .expect("imgdedup must spawn");

    assert!(out.status.success());
    assert!(
        out.stderr.is_empty(),
        "expected empty stderr with --no-progress on a warning-free tree (AC-23); got:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// AC-22 (FR-19, non-TTY fallback) through the real binary. A test
/// process's stderr is a pipe, so `assert_cmd`/`std::process::Command`
/// naturally drives the binary down the non-TTY path with no PTY emulation
/// needed — exactly the surface the task brief asks us to assert on
/// honestly. No in-place redraw (carriage return) or ANSI escape sequence
/// may appear, and the number of progress lines must be small and bounded —
/// a future regression that logs per-file instead of at coarse milestones
/// must fail this test.
///
/// `\r` handling / Windows note: we search for a bare `\r` byte in the raw
/// piped stderr bytes. This is safe on Linux, macOS, and Windows CI alike
/// because (a) `assert_cmd` captures the child's stderr as raw bytes with
/// no OS- or libc-level newline translation on any of the three platforms
/// (that translation only happens for files explicitly opened in "text
/// mode" by some runtimes, not for pipes), and (b) `writeln!`/`write!` in
/// Rust's std always emit a bare `\n`, never `\r\n`, regardless of target
/// OS. So on the non-TTY fallback path — which per `src/progress.rs` never
/// legitimately emits `\r` at all (that byte is reserved for the TTY
/// in-place-redraw path, AC-21) — a lone `\r` search needs no `\r\n`
/// normalization first; there is no legitimate `\r\n` in this output to
/// confuse it with.
#[test]
fn piped_stderr_has_no_redraw_or_ansi_and_bounded_line_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        !stderr.contains('\r'),
        "non-TTY stderr must never contain a carriage return (AC-22); got:\n{stderr:?}"
    );
    assert!(
        !stderr.contains('\x1b'),
        "non-TTY stderr must never contain an ANSI escape sequence (AC-22); got:\n{stderr:?}"
    );

    // Positive control: progress did produce some output (otherwise the
    // absence assertions above would pass vacuously).
    let line_count = stderr.lines().count();
    assert!(
        line_count > 0,
        "expected some non-TTY progress output for a positive control; got empty stderr"
    );

    // Bounded: coarse milestones only (phase transitions + 10%-point
    // buckets), never one line per file. Over this 6-file / 3-phase fixture
    // a correct implementation emits ~7 lines (measured); a regression that
    // logs per candidate file, per hash, or per byte would blow well past a
    // generous upper bound long before file counts got large. 20 gives
    // headroom for legitimate variance (throttling/thread scheduling)
    // without hiding a per-file-logging regression.
    assert!(
        line_count <= 20,
        "expected a small, bounded number of non-TTY progress lines, got {line_count}:\n{stderr}"
    );
}

/// AC-32 (FR-19 amended 2026-08-06) end to end, on the plain-line path:
/// every determinate progress line carries the elapsed time, and the
/// completion line carries the run's total. The one exempt line is the bare
/// non-TTY `scanning...` entry (AC-22: a clock there would be stale).
#[test]
fn non_tty_progress_lines_carry_elapsed_time_and_the_completion_line_a_total() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    let determinate: Vec<&str> = stderr.lines().filter(|l| l.contains(" of ")).collect();
    assert!(!determinate.is_empty(), "positive control; got:\n{stderr}");
    for line in &determinate {
        let ok = if line.starts_with("done:") {
            line.ends_with("s total)")
        } else {
            line.ends_with("s elapsed)")
        };
        assert!(ok, "AC-32: no elapsed time on {line:?}; all:\n{stderr}");
    }
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("done: 6 of 6 (100%) (") && l.ends_with("s total)")),
        "the completion line reports the run total; got:\n{stderr}"
    );
    assert!(
        stderr.lines().any(|l| l == "scanning..."),
        "the non-TTY indeterminate line stays bare (AC-22); got:\n{stderr}"
    );
}

// ── AC-21a (FR-19, scanning's determinate second state, TASK-0328) ────────

/// AC-21a end to end: once the walk finds `N > 0` candidates, scanning
/// leaves the indeterminate "scanning... N files found" state for a
/// determinate "scanning: x of N (p%)" state while each found file is
/// examined — on this non-TTY (piped) path that appears as a coarse
/// milestone line, at the same granularity as every other phase (AC-22),
/// distinct from both the earlier indeterminate line and from hashing's own
/// `0 of y` (`y` is the *confirmed* candidate count; `N`, scanning's own
/// denominator, is the count of files *examined* — `N >= y` in general,
/// though this particular fixture confirms every file it examines).
///
/// Both bracket renders AC-21a names are asserted, and both are
/// **deterministic** rather than throttle-dependent: entering the state and
/// leaving it are each paired with a forced repaint in `main.rs`, so neither
/// can be swallowed by the repaint throttle on a fast run (architect review,
/// TASK-0328 — the closing `N of N (100%)` render was throttle-dependent and
/// in practice never appeared: a 20 000-file run's log stopped at `91%` and
/// jumped straight to `done:`).
#[test]
fn scanning_determinate_state_appears_as_a_milestone_line_on_non_tty() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    // The 6-format progress fixture has exactly 6 candidate files, all of
    // which are genuinely confirmed images, so the determinate scanning
    // state's denominator (N, files examined) and hashing's denominator (y,
    // confirmed candidates) coincide at 6 here; the N > y case is pinned by
    // `scanning_denominator_counts_files_examined_not_files_confirmed` below.
    assert!(
        stderr.contains("scanning: 0 of 6 (0%)"),
        "expected the forced 0-of-N render on entering the determinate \
         scanning state; got:\n{stderr}"
    );
    assert!(
        stderr.contains("scanning: 6 of 6 (100%)"),
        "expected the determinate scanning state to end at N of N (100%); \
         got:\n{stderr}"
    );
    let closing = stderr
        .lines()
        .find(|l| l.starts_with("scanning: 6 of 6 (100%)"))
        .expect("closing scanning line");
    assert!(
        !closing.contains("candidates)"),
        "scanning's determinate state must never carry a (N candidates) \
         suffix (AC-21a; that suffix is Verifying-only); got:\n{stderr}"
    );
}

/// AC-21a's `N != y` clause end to end, through the real binary: scanning's
/// denominator counts files **examined**, hashing's counts files
/// **confirmed**, so the two differ whenever anything is rejected — and
/// `main.rs` must never feed the examined count forward as `y`. The unit
/// tests cover each half in isolation; only running the real binary proves
/// the two denominators are wired to different numbers.
#[test]
fn scanning_denominator_counts_files_examined_not_files_confirmed() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Two genuine images (y = 2) ...
    fs::write(
        dir.path().join("a.png"),
        image_bytes(ImageFormat::Png, 41, 64),
    )
    .unwrap();
    fs::write(
        dir.path().join("b.png"),
        image_bytes(ImageFormat::Png, 42, 64),
    )
    .unwrap();
    // ... plus three files carrying an image extension but no image content:
    // enumerated and examined (so N = 5), rejected at magic-byte
    // confirmation (so they never become candidates).
    for i in 0..3 {
        fs::write(
            dir.path().join(format!("junk{i}.jpg")),
            format!("not an image {i}"),
        )
        .unwrap();
    }

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success(), "per-file warnings never fail a run");
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        stderr.contains("scanning: 5 of 5 (100%)"),
        "scanning's denominator must be the 5 files examined; got:\n{stderr}"
    );
    assert!(
        stderr.contains("hashing: 0 of 2 (0%)"),
        "hashing's denominator must be the 2 confirmed candidates (y), not \
         the 5 files scanning examined, and must restart at 0; got:\n{stderr}"
    );
}

/// The worked example in PRD-0001's 2026-08-05 amendment and in
/// `docs/guide/output-and-exit-codes.md`, pinned end to end: a folder whose
/// files all carry image extensions but no image content still animates
/// scanning to `N of N (100%)` (every file is *examined*, which is the point
/// of counting examinations rather than confirmations) and then closes on
/// `done: 0 of 0 (100%)`, because `y` is zero.
#[test]
fn all_files_rejected_still_completes_scanning_then_reports_done_zero_of_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    for i in 0..3 {
        fs::write(
            dir.path().join(format!("junk{i}.jpg")),
            format!("not an image {i}"),
        )
        .unwrap();
    }

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        stderr.contains("scanning: 3 of 3 (100%)"),
        "every examined file advances the counter even when none is \
         confirmed (AC-21a); got:\n{stderr}"
    );
    assert!(
        stderr.contains("done: 0 of 0 (100%)"),
        "y is zero here, so the closing line is 0 of 0 regardless of where \
         scanning's own counter ended; got:\n{stderr}"
    );
    assert!(
        !stderr.contains("hashing:"),
        "a zero-workload hashing phase is skipped entirely; got:\n{stderr}"
    );
}

/// AC-21a's zero-workload rule: when the walk finds nothing (`N == 0`), the
/// determinate second state is skipped entirely — never a degenerate
/// `scanning: 0 of 0`, mirroring the same rule already applied to Hashing
/// and Verifying (`find_duplicates_with_progress_skips_*` in `engine.rs`).
#[test]
fn empty_scan_root_never_shows_a_degenerate_scanning_zero_of_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    // No files at all: enumeration finds N = 0 candidates.

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(
        !stderr.contains("scanning: 0 of 0"),
        "N == 0 must skip the determinate scanning state entirely, never \
         render a degenerate 0-of-0 line; got:\n{stderr}"
    );
    assert!(
        stderr.contains("scanning...\n"),
        "the indeterminate scanning line must still appear even when \
         nothing was found; got:\n{stderr}"
    );
}

// ── ADR-0017 / TASK-0338: `--timings` ─────────────────────────────────────

/// Instrumentation must never influence results (ADR-0017 §Security, the
/// AC-24 principle extended): stdout is byte-identical with and without
/// `--timings` on the same input, default report format.
#[test]
fn timings_flag_does_not_change_default_report_stdout() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let without = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    let with = cmd()
        .arg(dir.path())
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");

    assert!(without.status.success());
    assert!(with.status.success());
    assert_eq!(
        without.stdout,
        with.stdout,
        "--timings must never change stdout; got without:\n{:?}\nwith:\n{:?}",
        String::from_utf8_lossy(&without.stdout),
        String::from_utf8_lossy(&with.stdout)
    );
}

/// The same guarantee holds for `--json`.
#[test]
fn timings_flag_does_not_change_json_stdout() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let without = cmd()
        .arg(dir.path())
        .arg("--json")
        .output()
        .expect("imgdedup must spawn");
    let with = cmd()
        .arg(dir.path())
        .arg("--json")
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");

    assert!(without.status.success());
    assert!(with.status.success());
    assert_eq!(
        without.stdout, with.stdout,
        "--timings --json must produce byte-identical stdout to --json alone"
    );
}

/// `--timings --json` must still emit exactly one valid JSON document on
/// stdout — the timing consumer writes only to stderr (the S2 stdout-purity
/// contract, ADR-0017 §3).
#[test]
fn timings_with_json_still_emits_one_valid_json_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd()
        .arg(dir.path())
        .arg("--json")
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");
    assert!(out.status.success());

    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .expect("--timings --json stdout must parse as a single JSON document");
    let groups = doc["groups"]
        .as_array()
        .expect("groups must be a JSON array");
    assert_eq!(groups.len(), 3, "positive control: 3 duplicate groups");
}

/// Without `--timings`, no tracing-style timing output reaches stderr at
/// all (off by default).
#[test]
fn no_timings_flag_produces_no_timing_output_on_stderr() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd().arg(dir.path()).output().expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    for marker in ["close time.busy", " INFO ", "run{", "render{"] {
        assert!(
            !stderr.contains(marker),
            "no --timings flag: stderr must not contain timing marker \
             {marker:?}; got:\n{stderr}"
        );
    }
}

/// `--timings` produces the run-total close line (proving the root `run`
/// span's guard really is dropped inside `run()`, not lost to
/// `process::exit`'s skipped destructors — ADR-0017's hard implementation
/// constraint) and every one of the always-emitted stage spans, and implies
/// progress-off: no progress phase text or redraw appears on stderr at all.
#[test]
fn timings_flag_emits_stage_spans_and_disables_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd()
        .arg(dir.path())
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    // Positive control: the timing consumer really did install and log.
    for marker in [
        "run{",
        "enumerate{",
        "sniff{",
        "dedup{",
        "group_by_size{",
        "hash{",
        "verify{",
        "sort_canonical{",
        "render{",
    ] {
        assert!(
            stderr.contains(marker),
            "expected a {marker:?} span close line under --timings; got:\n{stderr}"
        );
    }
    // The `run` span's own close line must be the *last* line to print
    // (ADR-0017's hard constraint: `main()` ends in `process::exit`, which
    // runs no destructors, so the root `run` span's guard must be created
    // *and dropped inside `run()`* — exactly like `SinkGuard` — or this line
    // silently never fires at all). Since `run` is entered first and every
    // other span nests and closes inside it, its own close line is
    // necessarily the last one written.
    let last_line = stderr
        .lines()
        .next_back()
        .expect("stderr must not be empty");
    assert!(
        last_line.contains("run{") && last_line.contains("}: close"),
        "expected the last stderr line to be a `run` span close line; got \
         last line:\n{last_line}\nfull stderr:\n{stderr}"
    );
    for other in [
        "enumerate{",
        "sniff{",
        "dedup{",
        "group_by_size{",
        "hash{",
        "verify{",
        "sort_canonical{",
        "render{",
    ] {
        assert!(
            !last_line.contains(other),
            "the last line must be `run`'s own close, not a nested span \
             closing (found {other:?} in it); got:\n{last_line}"
        );
    }

    // progress_enabled = !no_progress && !timings (ADR-0017 §4): no progress
    // phase text, and no TTY redraw control characters, anywhere in stderr.
    for marker in PROGRESS_MARKERS.iter().copied().chain(["\r", "\x1b"]) {
        assert!(
            !stderr.contains(marker),
            "--timings must disable progress entirely; stderr must not \
             contain progress marker {marker:?}; got:\n{stderr}"
        );
    }
}

/// `--timings` alone (no `--no-progress`) must behave identically to
/// `--timings --no-progress` — the implied-off rule means the user never
/// needs to type both.
#[test]
fn timings_alone_behaves_like_timings_plus_no_progress() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let timings_alone = cmd()
        .arg(dir.path())
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");
    let timings_and_no_progress = cmd()
        .arg(dir.path())
        .arg("--timings")
        .arg("--no-progress")
        .output()
        .expect("imgdedup must spawn");

    assert!(timings_alone.status.success());
    assert!(timings_and_no_progress.status.success());
    assert_eq!(
        timings_alone.stdout, timings_and_no_progress.stdout,
        "stdout must be identical"
    );
    // Both invocations must equally have suppressed progress — asserting only
    // on stdout would pass even if `--timings` alone had left the live
    // indicator running (architect review, TASK-0338).
    for out in [&timings_alone, &timings_and_no_progress] {
        let stderr = String::from_utf8_lossy(&out.stderr);
        for marker in PROGRESS_MARKERS.iter().copied().chain(["\r"]) {
            assert!(
                !stderr.contains(marker),
                "both invocations must suppress progress; found {marker:?} \
                 in:\n{stderr}"
            );
        }
    }
}

/// Every stage's close line must be written **at that stage's end**, in
/// pipeline order (ADR-0017 §3, "one line per stage, at stage end").
///
/// This is a real regression guard, not a restatement of the test above
/// (architect review, TASK-0338): `FmtSpan::CLOSE` fires when the last `Span`
/// *handle* drops, not when its guard exits, so holding a stage's span in a
/// function-scope local — while still entering and exiting it around the
/// stage — silently defers its line to the end of the enclosing function. In
/// the reviewed implementation that printed the engine's four sub-stage lines
/// in reverse order at the end of `dedup_core_with_sink`
/// (`sort_canonical` → `verify` → `hash` → `group_by_size`), all sharing one
/// end-of-engine timestamp and reporting a meaningless `time.idle`
/// (`group_by_size ... time.busy=73.6µs time.idle=589ms` on a 4 000-file
/// run), against ADR-0017's stated reading contract that `time.idle ≈ 0`.
/// Ordering is the cheapest end-to-end proof that each handle's lifetime
/// really equals its stage's.
#[test]
fn timings_stage_close_lines_are_written_in_pipeline_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    materialize_progress_fixture(dir.path());

    let out = cmd()
        .arg(dir.path())
        .arg("--timings")
        .output()
        .expect("imgdedup must spawn");
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);

    // Each line looks like
    // `<ts>  INFO run{..}:dedup{..}:hash{..}: close time.busy=.. time.idle=..`
    // — the innermost span name is the last `name{` before `}: close`.
    let names: Vec<&str> = stderr
        .lines()
        .filter_map(|line| {
            let head = line.split("}: close").next()?;
            let innermost = head.rsplit(':').next()?;
            let before_fields = innermost.split('{').next()?;
            before_fields.split_whitespace().next_back()
        })
        .collect();

    assert_eq!(
        names,
        vec![
            "enumerate",
            "sniff",
            "group_by_size",
            "hash",
            "verify",
            "sort_canonical",
            "dedup",
            "render",
            "run",
        ],
        "stage close lines must appear in pipeline order, each at its own \
         stage's end (innermost first, parents after their children); got \
         stderr:\n{stderr}"
    );
}

// ── A reader that has gone away must not abort or panic a run ─────────────

/// A stream whose reader has already gone: every write to it fails with a
/// broken pipe. (Rust programs ignore `SIGPIPE`, so the failure arrives as an
/// error, which `print!` / `eprintln!` turn into a panic.)
///
/// Issue #198: dropping the read end is not enough on its own. A child that
/// another test spawns at the wrong moment can inherit the read end and keep
/// it open while it runs. One way: on macOS, which has no `pipe2`, the pipe is
/// created first and marked close-on-exec after, and a spawn in between
/// inherits it. Writes to the pipe then succeed. So each pipe is probed
/// before use. The test process ignores `SIGPIPE` too, so the probe gets an
/// error instead of a signal. A probe that fails with `BrokenPipe` proves no
/// process holds the read end any more, and none can get it later. A pipe
/// whose read end leaked is dropped, and a new one is made.
#[cfg(unix)]
fn broken_pipe() -> std::process::Stdio {
    use std::io::{ErrorKind, Write};
    for _ in 0..100 {
        let (reader, mut writer) = std::io::pipe().expect("pipe");
        drop(reader);
        match writer.write(b"x") {
            Err(e) if e.kind() == ErrorKind::BrokenPipe => return writer.into(),
            Err(e) => panic!("probing the closed pipe: {e}"),
            Ok(_) => {} // A child elsewhere still holds the read end.
        }
    }
    panic!("no pipe with its read end closed everywhere in 100 tries (#198)");
}

#[cfg(unix)]
fn raw_cmd() -> std::process::Command {
    std::process::Command::new(env!("CARGO_BIN_EXE_imgdedup"))
}

/// The architect's PR #107 finding: a diagnostic written to a closed stderr
/// panicked, which could abort an `--apply` partway through. The first
/// removal here fails (and is reported on stderr); the second must still
/// happen, and the run must end the way it does with stderr open.
#[cfg(unix)]
#[test]
fn a_closed_stderr_does_not_abort_an_apply() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let build = || {
        let dir = tempfile::tempdir().expect("tempdir");
        let bytes = image_bytes(ImageFormat::Png, 31, 64);
        let locked = dir.path().join("sub");
        let open = dir.path().join("zzz");
        fs::create_dir(&locked).unwrap();
        fs::create_dir(&open).unwrap();
        fs::write(dir.path().join("a.png"), &bytes).unwrap();
        fs::write(locked.join("b.png"), &bytes).unwrap();
        fs::write(open.join("c.png"), &bytes).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        dir
    };
    let run = |dir: &std::path::Path, stderr: Stdio| {
        let record = dir.join("run.ndjson");
        let out = raw_cmd()
            .arg(dir)
            .args(["--apply", "--delete", "--json", "--no-progress", "--output"])
            .arg(&record)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .output()
            .expect("run");
        fs::set_permissions(dir.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
        (out, fs::read_to_string(&record).unwrap())
    };

    let reference_dir = build();
    let (reference, _) = run(reference_dir.path(), Stdio::piped());
    assert!(
        String::from_utf8_lossy(&reference.stderr).contains("warning: "),
        "the fixture must produce a stderr diagnostic during the apply"
    );

    let dir = build();
    let (out, record) = run(dir.path(), broken_pipe());

    assert_eq!(out.status.code(), reference.status.code(), "same exit code");
    assert!(
        !dir.path().join("zzz/c.png").exists(),
        "the removal after the failed one still happened"
    );
    assert!(dir.path().join("sub/b.png").exists());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("stdout JSON");
    assert_eq!(doc["actions"]["removed"].as_array().unwrap().len(), 1);
    assert_eq!(doc["actions"]["skipped"].as_array().unwrap().len(), 1);
    let last: serde_json::Value = serde_json::from_str(record.lines().last().unwrap()).unwrap();
    assert_eq!(last["type"], "result", "the record is complete");
}

/// Review finding: `--timings` writes its lines through `tracing-subscriber`,
/// which by default reports a failed write with its own `eprintln!` — and so
/// panicked on the same closed stderr.
#[cfg(unix)]
#[test]
fn a_closed_stderr_does_not_abort_a_timings_run() {
    use std::process::Stdio;
    let (dir, _a, b, _u) = duplicate_tree();
    let out_dir = tempfile::tempdir().unwrap();
    let record = out_dir.path().join("run.ndjson");
    let out = raw_cmd()
        .arg(dir.path())
        .args(["--timings", "--apply", "--delete", "--json", "--output"])
        .arg(&record)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(broken_pipe())
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(0));
    assert!(!b.exists(), "the removal happened");
    let text = fs::read_to_string(&record).unwrap();
    let last: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(last["type"], "result", "the record is complete");
}

/// `imgdedup photos | head -1`: the reader stops reading. No panic, and the
/// exit code says the report was not delivered.
#[cfg(unix)]
#[test]
fn a_closed_stdout_does_not_panic_and_exits_1() {
    use std::process::Stdio;
    let (dir, ..) = duplicate_tree();
    let out = raw_cmd()
        .arg(dir.path())
        .arg("--no-progress")
        .stdin(Stdio::null())
        .stdout(broken_pipe())
        .stderr(Stdio::piped())
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "{stderr}");
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    // A reader that stopped reading did so on purpose: nothing to explain.
    assert_eq!(stderr, "", "a broken pipe is not reported");
}

/// TASK-0345: when the report cannot be written for any other reason — here
/// a file-size limit standing in for a full disk behind `> file` — the run
/// says why instead of exiting `1` in silence.
#[cfg(unix)]
#[test]
// Not under `cargo llvm-cov` (ADR-0023): the child runs with `ulimit -f 1`,
// which also truncates the instrumented binary's own .profraw file, and one
// corrupt profile makes the whole coverage report fail to merge.
#[cfg_attr(coverage, ignore = "ulimit -f also truncates the coverage profile")]
fn a_report_that_cannot_be_written_to_a_file_says_why() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Enough duplicate pairs for a report well over one `ulimit -f` block
    // (512 bytes under dash, 1024 under bash-as-sh).
    for i in 0..20u8 {
        let bytes = image_bytes(ImageFormat::Png, 100 + i, 64);
        fs::write(dir.path().join(format!("original-{i:02}.png")), &bytes).unwrap();
        fs::write(dir.path().join(format!("duplicate-{i:02}.png")), &bytes).unwrap();
    }
    let out_dir = tempfile::tempdir().unwrap();
    let report = out_dir.path().join("report.txt");

    // `SIGXFSZ` is ignored (an ignored signal survives `exec`), so the
    // over-limit write fails with an error instead of killing the process.
    let out = std::process::Command::new("sh")
        .args([
            "-c",
            r#"ulimit -f 1; trap '' XFSZ; out="$1"; shift; exec "$0" "$@" > "$out""#,
            env!("CARGO_BIN_EXE_imgdedup"),
        ])
        .arg(&report)
        .arg(dir.path())
        .arg("--no-progress")
        .stderr(std::process::Stdio::piped())
        .output()
        .expect("run");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.starts_with("error: could not write the report to standard output: "),
        "{stderr}"
    );
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
}

#[cfg(unix)]
#[test]
fn a_closed_stdout_still_completes_the_record() {
    use std::process::Stdio;
    let (dir, ..) = duplicate_tree();
    let out_dir = tempfile::tempdir().unwrap();
    let record = out_dir.path().join("run.txt");
    let out = raw_cmd()
        .arg(dir.path())
        .args(["--no-progress", "--output"])
        .arg(&record)
        .stdin(Stdio::null())
        .stdout(broken_pipe())
        .stderr(Stdio::piped())
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(1));
    let text = fs::read_to_string(&record).unwrap();
    assert!(text.contains("===== RESULT"), "{text}");
    assert!(text.contains("Summary: 1 duplicate group"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_closed_stdout_exits_1_even_with_exit_code_flag() {
    use std::process::Stdio;
    let (dir, ..) = duplicate_tree();
    let out = raw_cmd()
        .arg(dir.path())
        .args(["--no-progress", "--exit-code"])
        .stdin(Stdio::null())
        .stdout(broken_pipe())
        .stderr(Stdio::piped())
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(1), "not 3: the report was lost");
}

/// Issue #176: `--apply --delete` holds one directory handle per distinct
/// scan-root folder for the whole run. Under a hard open-file limit too low to
/// raise, a set of file roots spread over more folders than half that limit is
/// refused up front (exit 2) — before anything is scanned or removed.
#[cfg(unix)]
#[test]
fn too_many_root_folders_for_the_open_file_limit_are_refused_before_scanning() {
    let tree = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    for i in 0..40 {
        let d = tree.path().join(format!("d{i}"));
        fs::create_dir(&d).unwrap();
        let f = d.join("x.jpg");
        fs::write(&f, b"same").unwrap();
        files.push(f);
    }
    let bin = assert_cmd::cargo::cargo_bin("imgdedup");
    let mut script = format!("ulimit -n 64 && exec '{}' --apply --delete", bin.display());
    for f in &files {
        script.push_str(&format!(" '{}'", f.display()));
    }
    let out = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains("pass the folders themselves"),
        "stderr: {stderr}"
    );
    assert!(files.iter().all(|f| f.exists()), "nothing may be removed");
}

/// Issue #176, the case the limit raise exists for: a *soft* limit too low for
/// the root folders, with room above it. The raise must happen before the
/// roots are opened, so every folder gets its handle and the run succeeds.
#[cfg(unix)]
#[test]
fn a_raisable_soft_limit_is_raised_before_the_root_folders_are_opened() {
    let tree = tempfile::tempdir().unwrap();
    let mut files = Vec::new();
    for i in 0..100 {
        let d = tree.path().join(format!("d{i}"));
        fs::create_dir(&d).unwrap();
        for name in ["a.png", "b.png"] {
            let f = d.join(name);
            fs::write(&f, image_bytes(ImageFormat::Png, i, 64)).unwrap();
            files.push(f);
        }
    }
    let bin = assert_cmd::cargo::cargo_bin("imgdedup");
    let mut script = format!(
        "ulimit -S -n 64 && exec '{}' --apply --delete --no-progress",
        bin.display()
    );
    for f in &files {
        script.push_str(&format!(" '{}'", f.display()));
    }
    let out = std::process::Command::new("sh")
        .args(["-c", &script])
        .output()
        .expect("run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "stderr: {stderr}");
    assert!(!stderr.contains("Too many open files"), "stderr: {stderr}");
    let left = files.iter().filter(|f| f.exists()).count();
    assert_eq!(left, 100, "one of each pair is removed, one kept");
}

// ── Deep trees under a low open-file limit (issue #193) ───────────────────

/// Build `root/a.png`, a copy 120 folders down, and a third copy in a
/// shallow sibling folder. Returns the temp dir and the deep copy's path.
#[cfg(unix)]
fn deep_duplicate_tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    let bytes = image_bytes(ImageFormat::Png, 31, 64);
    fs::write(dir.path().join("a.png"), &bytes).unwrap();
    let mut deep = dir.path().join("deep");
    for _ in 0..120 {
        deep.push("d");
    }
    fs::create_dir_all(&deep).unwrap();
    let deep_copy = deep.join("copy.png");
    fs::write(&deep_copy, &bytes).unwrap();
    fs::create_dir(dir.path().join("zz")).unwrap();
    fs::write(dir.path().join("zz").join("copy.png"), &bytes).unwrap();
    (dir, deep_copy)
}

/// Scan `root` with the soft open-file limit lowered to 64, through the
/// shell's `ulimit` (no `unsafe` pre-exec hook needed).
#[cfg(unix)]
fn scan_under_low_fd_limit(root: &std::path::Path, extra: &str) -> std::process::Output {
    let bin = assert_cmd::cargo::cargo_bin("imgdedup");
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("ulimit -n 64 && exec \"$0\" \"$1\" --json {extra}"))
        .arg(bin)
        .arg(root)
        .output()
        .expect("run sh")
}

/// #193: walkdir 3 holds a descriptor per open ancestor folder, so without a
/// cap a tree deeper than the open-file limit loses its deep subtrees. With
/// the cap, every copy is found and no "Too many open files" warning appears,
/// with and without `--follow-symlinks` (two descriptors per folder).
#[cfg(unix)]
#[test]
fn a_tree_deeper_than_the_open_file_limit_is_scanned_completely() {
    let (dir, deep_copy) = deep_duplicate_tree();
    for extra in ["", "--follow-symlinks"] {
        let out = scan_under_low_fd_limit(dir.path(), extra);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{extra}] exit {:?}, stderr: {stderr}",
            out.status
        );
        assert!(
            !stderr.contains("os error 24"),
            "[{extra}] descriptor exhaustion: {stderr}"
        );
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
        let groups = doc["groups"].as_array().expect("groups");
        assert_eq!(groups.len(), 1, "[{extra}] {doc}");
        // Keeper plus removables, so the assertion does not depend on which
        // copy the keeper policy picks.
        let mut members: Vec<&str> = vec![groups[0]["keeper"]["path"].as_str().unwrap()];
        members.extend(
            groups[0]["removable"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["path"].as_str().unwrap()),
        );
        assert_eq!(members.len(), 3, "[{extra}] {members:?}");
        assert!(
            members.contains(&deep_copy.to_str().unwrap()),
            "[{extra}] deep copy missing: {members:?}"
        );
    }
}
