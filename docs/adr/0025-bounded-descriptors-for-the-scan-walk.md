# ADR-0025: Bounded file descriptors for the scan walk

- **Status:** accepted
- **Date:** 2026-12-12
- **Deciders:** architect, human owner
- **Related:** issue #193; PR #187 (walkdir 3); issue #176 and ADR-0024
  (root handles held by `--apply --delete`); PRD-0001 FR-1, FR-6

## Context and problem statement

walkdir 3 (PR #187) opens each folder relative to its parent's handle. This
closes walkdir 2's race, in which a folder swapped for a symlink during the
walk could be followed even with `--follow-symlinks` off. To do so it keeps
one file descriptor per open ancestor folder (two under `--follow-symlinks`),
and its default `max_open` is unlimited, where walkdir 2's was 10.

A tree nested deeper than the soft open-file limit allows therefore loses its
deeper subtrees, each reported only as a `Too many open files (os error 24)`
warning. With macOS's default soft limit of 256 that is about 250 levels
(about 125 under `--follow-symlinks`); with `ulimit -n 64` a 120-deep tree was
cut off around depth 60. walkdir 2 scanned such trees completely. A plain scan
does not raise the limit; only `--apply --delete` does (issue #176).

Pathological trees, but a scan that silently covers less than its scope is a
correctness problem for a duplicate finder.

## Decision drivers

- Scope correctness: every folder in scope is scanned, at any depth.
- Keep walkdir 3's handle-relative protection for ordinary trees.
- Same behaviour on every platform; no process-wide side effects for a scan.

## Considered options

1. **Cap the walk's descriptors (`max_open`).**
2. **Raise the soft `RLIMIT_NOFILE` at startup**, as `--apply --delete`
   already does.
3. **Accept the limit and document it.**

## Decision outcome

**Chosen option:** 1, cap the walk's descriptors, chosen by the human owner on
issue #193. The cap is `min(128, soft limit / 4)`, never below 2 (walkdir's
floor under `--follow-symlinks`, where one open folder takes two
descriptors); where there is no soft limit (Windows) or it is unlimited, it
is 128 (`enumerate::walk_max_open`). A quarter of the limit leaves the rest
to the root handles `--apply --delete` holds (up to half, issue #176), stdio
and the `--output` file, with headroom: sniffing and hashing run only after
the walk has finished and closed its descriptors. The limit is read per root, after any
raise, so a `--apply --delete` run uses its raised limit.

### What happens at the cap

At the cap walkdir closes the **shallowest** open folder, not the deepest
(`Cursor::make_room` closes the oldest open stream). It buffers that folder's
remaining entries in memory and later opens their subfolders, checks loops and
resolves links **by full path**. So, in a tree deeper than the cap, the folders
whose streams were closed lose the handle-relative protection for the rest of
their walk: a folder renamed, removed or replaced by a symlink after its
stream was closed can be reached, or missed, through the path. That is the
same exposure walkdir 2 had in every tree, now confined to trees deeper than
the cap. Trees shallower than the cap keep handle-relative traversal.

### Consequences

- Positive: deep trees are scanned completely again, under any open-file
  limit, without touching the process limit for a plain scan.
- Positive: ordinary trees (under 128 levels with a limit of 512 or more;
  under 64 levels at macOS's default 256; half those depths under
  `--follow-symlinks`) keep walkdir 3's handle-relative traversal.
- Negative / trade-offs: under `--follow-symlinks`, in every tree, the loop
  check against the folders *above* the scan root now opens them by path at
  check time, once per such folder for each followed folder link: walkdir
  caches their handles only when `max_open` is unlimited
  (`Ancestor::above_root`). A small race on a loop check, not on traversal,
  and an open plus fstat per check.
- Negative / trade-offs: in a tree deeper than the cap, the path-based
  traversal race returns for the folders whose streams were closed, near the
  top of the tree rather than below the cap. The walk is read-only, and
  removals stay guarded by the ADR-0008 re-checks and ADR-0024's handle-based
  delete, so the race can at worst change what is reported, not what is
  removed without a check.
- Negative / trade-offs: only in trees deeper than the cap, memory for the
  buffered entries of closed folders (proportional to their remaining
  entries), and under `--follow-symlinks` one by-path open per closed
  ancestor for each followed folder link below them (O(depth) loop checks).
- Follow-ups: none.

## Pros and cons of the options

### Option 1 — cap the walk's descriptors

- Good: contained in the walk; same on every platform; bounded descriptor use
  whatever the tree.
- Bad: the race returns, for closed folders, in trees deeper than the cap.

### Option 2 — raise the soft limit at startup

- Good: keeps full protection up to the raised limit.
- Bad: a process-wide change for every run; does nothing where the hard limit
  is also low; a deep enough tree still exhausts it; no effect on Windows.

### Option 3 — accept and document

- Good: no code.
- Bad: a scan silently covers less than its scope; walkdir 2 did not.

## Links

- walkdir 3.1.0, `WalkDir::max_open` and `CursorBuilder::max_open` docs;
  `Cursor::make_room` in `src/cursor/traversal.rs`.
- Regression test: `a_tree_deeper_than_the_open_file_limit_is_scanned_completely`
  (`tests/cli_integration.rs`).
