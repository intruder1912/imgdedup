#!/bin/sh
# PreToolUse guard for the plugin's imgdedup-operator subagent (issue #153,
# ADR-0016 amendment 2026-11-29).
#
# The operator is a scan-only subagent. Its instructions forbid --apply and
# --delete, but instructions can be argued with — for example by a crafted
# file name in the scan output it reads. This hook turns the rule into a
# check: a Bash call from that subagent runs only if it is exactly
# `imgdedup --version` / `imgdedup -V`, or a plain `imgdedup ... --json` scan
# without --apply, --delete, --output or --overwrite-output and without any
# shell syntax that could run or rewrite something else.
#
# Contract: exit 2 (with the reason on stderr) blocks the call. Exit 0 with no
# output means "no decision": the normal permission flow continues — this
# hook never approves anything. Calls from anywhere other than the operator
# (the main conversation, other subagents) always get exit 0.
#
# Deliberately strict and fail-closed for the operator: a command it cannot
# read confidently is blocked, not guessed at. POSIX sh, sed, awk and tr
# only, so it needs nothing installed beyond the base system. A text check is a
# guardrail, not a sandbox: it covers the commands a model writes, which is
# the failure it exists for.

# Byte-wise text tools: no locale may make tr/sed stop at a byte it dislikes.
LC_ALL=C
export LC_ALL

input=$(tr '\n' ' ')

# Not the operator: no decision. The key is matched with its quotes, so the
# text "agent_type" inside a (JSON-escaped) command string cannot match.
agent=$(printf '%s' "$input" |
  sed -nE 's/.*"agent_type"[[:space:]]*:[[:space:]]*"([^"\\]*)".*/\1/p')
case $agent in
  imgdedup-operator | *:imgdedup-operator) ;;
  *) exit 0 ;;
esac

block() {
  echo "imgdedup-operator guard: blocked — $1. This subagent may only run 'imgdedup --version' or a dry-run scan 'imgdedup <path>... --json'; applying, deleting and writing files happen in the main conversation, after the user confirms." >&2
  exit 2
}

# The command string. Only the JSON escape \" is understood (a quoted path);
# any other escape (\\, \n, \u...) means the command is not a plain scan.
cmd=$(printf '%s' "$input" |
  sed -nE 's/.*"command"[[:space:]]*:[[:space:]]*"(([^"\\]|\\")*)".*/\1/p' |
  sed 's/\\"/"/g')
[ -n "$cmd" ] || block "the command could not be read"

case $cmd in
  'imgdedup --version' | 'imgdedup -V') exit 0 ;;
esac

case $cmd in
  'imgdedup '*) ;;
  *) block "only the imgdedup command itself may run" ;;
esac

# No command chaining, substitution, redirection, grouping or globbing (a glob
# could expand to a file named --apply). Checked on the command with the
# contents of single-quoted strings removed — inside '...' nothing is special,
# so a path like '/photos/Trip (2023) & more' is fine — tracking quote state so
# a ' inside "..." is not mistaken for one. Double-quoted text is checked as
# is: $, `, \ and ! stay special there.
outside_single=$(printf '%s' "$cmd" | awk '{
  out = ""; q = ""
  for (i = 1; i <= length($0); i++) {
    c = substr($0, i, 1)
    if (q == "\047") { if (c == "\047") q = ""; continue }
    if (q == "\"") { if (c == "\"") q = ""; out = out c; continue }
    if (c == "\047") { q = c; continue }
    if (c == "\"") q = c
    out = out c
  }
  print out
}')
# A grep bracket expression, not a `case` pattern: dash (Debian/Ubuntu's sh)
# does not honour backslash escapes inside a case bracket and would let most
# of these through. `]` first and `[` anywhere are literal in a bracket.
if printf '%s' "$outside_single" | grep -q '[][;&|$`<>(){}*?\!]'; then
  block "shell syntax is not allowed (put a path with special characters in single quotes)"
fi

# The flags, checked on the command with every quote character removed: the
# shell joins --ap''ply or --app"ly" back into --apply. (A quoted path that
# itself contains " --apply " is blocked too — a false block, and a safe one.)
flat=$(printf '%s' "$cmd" | tr -d "\"'")
for flag in --apply --delete --output --overwrite-output; do
  case " $flat " in
    *" $flag "* | *" $flag="*) block "$flag is not allowed" ;;
  esac
done

case " $cmd " in
  *' --json '*) ;;
  *) block "the scan must use --json" ;;
esac

exit 0
