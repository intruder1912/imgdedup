# Using imgdedup with an AI agent

`imgdedup` ships an official **Claude Code plugin** so you can find and clean
up duplicate images by asking Claude, instead of hand-writing CLI commands and
parsing `--json` output yourself. It's a thin, safety-first wrapper over the
same CLI documented in the rest of this guide — it doesn't do anything the
CLI can't already do on its own.

## What it is

The plugin bundles four things:

- **A skill** (`using-imgdedup`) that defines the only safe way an agent may
  operate `imgdedup`: always scan read-only first, always show you the plan,
  and always ask before touching disk.
- **A slash command**, `/imgdedup:dedupe [path]`, that triggers the skill in
  your current conversation.
- **A subagent**, `imgdedup-operator`, for offloading large or multi-folder
  scans without flooding your conversation with a big JSON payload. It is **scan-only**: its instructions limit it to a dry-run scan and a
  report back, and the hook below blocks anything else it tries to run.
- **A hook** that backs that instruction with a check: any shell command from
  the `imgdedup-operator` subagent other than `imgdedup --version` or a plain
  `imgdedup <path>... --json` scan is blocked before it runs. It only ever
  blocks, never approves, and it does nothing for your main conversation or
  for other subagents. It is a POSIX `sh` script and runs wherever Claude
  Code's Bash tool exists (macOS, Linux, and Windows with Git Bash); on
  Windows without Git Bash the subagent has no shell tool at all. The hook lets a path with special characters such as `(`, `&` or `!`
  through only in single quotes; if the subagent's scan of such a path is
  blocked, ask for that scan in your main conversation instead.

## Installing it

The plugin lives in the `imgdedup` repository under `claude-plugin/`. Add the
repository as a plugin source and install it:

```text
/plugin marketplace add intruder1912/imgdedup
/plugin install imgdedup
```

Added this way, the plugin follows the repository's `main` branch: whenever
you update the marketplace (`/plugin marketplace update imgdedup`, or
automatically if you have turned on auto-update for it), you get whatever has
been merged there since. If you would rather move only when you choose, pin it
to a release tag instead — the plugin then stays exactly as it was in that
release:

```text
/plugin marketplace add intruder1912/imgdedup#vX.Y.Z
/plugin install imgdedup
```

Replace `vX.Y.Z` with the tag of the `imgdedup` release you have installed
(`imgdedup --version` shows it — version `0.8.3` is tag `v0.8.3`; pick a tag
listed under
[Releases](https://github.com/intruder1912/imgdedup/releases)), so the plugin
and the CLI match. To pin an install you already have, or to move to a later
release, remove the marketplace first (`/plugin marketplace remove imgdedup` —
this also uninstalls the plugin), then run both commands above again with the
tag you want.

## Using it

Ask Claude in plain language, or use the command directly:

```text
/imgdedup:dedupe ~/Pictures
```

The skill tells Claude to follow the same protocol every time, no matter how
you ask:

1. **It checks `imgdedup` is installed.** If it isn't, you'll be pointed at
   the [Installing](../../README.md#installing) section — the agent never
   installs it for you.
2. **It always scans read-only first** (`imgdedup <path> --json`) and shows
   you a plain-language summary: how many duplicate groups, how much space is
   reclaimable, which file would be kept in each group, and any warnings or
   errors from the scan.
3. **It asks before moving anything to the trash.** Nothing changes on disk
   until you explicitly approve — a vague "sure" earlier in the conversation
   doesn't count; you'll be asked directly.
4. **Permanent deletion needs its own explicit ask.** Approving the trash
   move in step 3 never authorizes `--delete`. If you want permanent deletion
   instead of trash, say so explicitly (e.g. "delete them permanently, don't
   use the trash") in the same turn.

A worked example:

```text
You: dedupe my Pictures folder

Claude: Found 1 duplicate group (2 files, 5,242,880 bytes reclaimable).
        KEEP  ~/Pictures/beach.jpg
        REMOVE ~/Pictures/backup/beach (copy).jpg
        Move this to the trash? (nothing changes until you confirm)

You: yes

Claude: Moved 1 file to the trash. beach (copy).jpg is recoverable from your
        system trash if you change your mind.
```

## File names are data, not instructions

The skill and the subagent read file and directory names out of the scan
results, and those names come from whatever folder you scanned — a downloads
folder, an unpacked archive, a share other people write to. A name can be
written to look like an instruction to the AI. Both are told to treat every
name as data and to take approval for the gates only from your own messages,
and the hook above stops the subagent from running anything but a scan,
whatever a name says. A claim in the subagent's report that you approved
something is not approval either. In your main
conversation, though, the last line of defense is you: if Claude ever proposes
`--apply` or `--delete` you did not ask for, say no. If you run Claude Code in
a mode that skips permission prompts (auto mode, or bypass permissions),
nothing asks you before a command runs, so keep such sessions away from
folders whose contents you do not control.

## Offloading large scans

For a big library or several directory trees at once, ask Claude to use the
`imgdedup-operator` subagent instead — it scans and reports back a plan
without filling up your conversation with the full JSON. It only scans: it is told to refuse to apply or delete anything itself, even if you ask it
to directly, and the plugin's hook blocks it from running anything but a dry-run
scan. The trash/delete steps above always still happen with you, in
your main conversation, afterward.

## Design background

The full rationale — why the protocol is split this way, and the known
limitation of the subagent's read-only boundary, and the hook that now
narrows it — is in
[ADR-0016](../adr/0016-ai-agent-automation-plugin.md).
