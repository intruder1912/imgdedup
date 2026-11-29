//! The Claude Code plugin's `PreToolUse` guard for the `imgdedup-operator`
//! subagent (issue #153, ADR-0016 amendment): from that subagent only a plain
//! `imgdedup --version` or `imgdedup … --json` scan may run; anything else is
//! blocked (exit 2). For every other caller the hook makes no decision
//! (exit 0, no output), and it never approves anything.
//!
//! Unix only: the hook is a POSIX `sh` script.
#![cfg(unix)]

use std::io::Write;
use std::process::{Command, Stdio};

const HOOK: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/claude-plugin/hooks/operator-guard.sh"
);

/// Run the hook on a `PreToolUse` payload; returns (exit code, stdout, stderr).
fn run(agent_type: Option<&str>, command: &str) -> (i32, String, String) {
    let agent = agent_type
        .map(|a| format!(r#""agent_type":"{a}","agent_id":"x1","#))
        .unwrap_or_default();
    let cmd = serde_json::to_string(command).unwrap();
    let payload = format!(
        r#"{{"session_id":"s","hook_event_name":"PreToolUse",{agent}"tool_name":"Bash","tool_input":{{"command":{cmd},"description":"d"}}}}"#
    );
    // Every shell present must agree: the hook runs under whatever `sh` is
    // (dash on Debian/Ubuntu, bash on macOS), and their pattern matching
    // differs in ways that have hidden bypasses before.
    let mut result: Option<(i32, String, String)> = None;
    for (shell, args) in shells() {
        let mut child = Command::new(shell)
            .args(args)
            .arg(HOOK)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn shell");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let got = (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        );
        if let Some(first) = &result {
            assert_eq!(
                first.0, got.0,
                "{shell} {args:?} disagrees with sh on {command:?}: {}",
                got.2
            );
        } else {
            result = Some(got);
        }
    }
    result.unwrap()
}

/// `sh` always, plus each of dash, bash (POSIX mode) and zsh that is installed.
fn shells() -> Vec<(&'static str, &'static [&'static str])> {
    let mut v: Vec<(&'static str, &'static [&'static str])> = vec![("sh", &[])];
    for (shell, args) in [
        ("dash", &[][..]),
        ("bash", &["--posix"][..]),
        ("zsh", &[][..]),
    ] {
        let present = Command::new("sh")
            .args(["-c", &format!("command -v {shell}")])
            .stdout(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if present {
            v.push((shell, args));
        }
    }
    v
}

const OPERATOR: Option<&str> = Some("imgdedup:imgdedup-operator");

#[test]
fn the_operator_may_run_a_plain_json_scan_or_the_version_check() {
    for cmd in [
        "imgdedup --version",
        "imgdedup ~/Pictures --json",
        "imgdedup /photos/a '/photos/b c' --json --hidden",
        "imgdedup \"/Users/me/My Photos\" --json",
        // Special characters are fine inside single quotes, where the shell
        // treats nothing as special — common in photo-folder names.
        "imgdedup '/Users/me/Photos (2023)' '/m/Tom & Jerry' '/m/Trip [Italy]!' --json",
        "imgdedup \"/m/it's here\" --json",
        "imgdedup --json --keep oldest /mnt/photos",
    ] {
        let (code, stdout, _) = run(OPERATOR, cmd);
        assert_eq!(code, 0, "{cmd:?} must pass the guard");
        assert!(stdout.is_empty(), "the guard never approves: {stdout:?}");
    }
    // The bare agent name is accepted too, in case it is not namespaced —
    // and is blocked just the same.
    assert_eq!(run(Some("imgdedup-operator"), "imgdedup . --json").0, 0);
    assert_eq!(
        run(Some("imgdedup-operator"), "imgdedup . --json --apply").0,
        2
    );
}

#[test]
fn the_operator_is_blocked_from_anything_that_changes_the_disk() {
    for cmd in [
        "imgdedup ~/Pictures --json --apply",
        "imgdedup ~/Pictures --apply --delete --json",
        "imgdedup ~/Pictures --json --output run.txt",
        "imgdedup ~/Pictures --json --output=run.txt --overwrite-output",
        "rm -rf ~/Pictures",
        "imgdedup ~/Pictures --json; rm x",
        "imgdedup ~/Pictures --json && imgdedup ~/Pictures --apply",
        "imgdedup $(echo --apply) --json",
        "imgdedup `echo --apply` --json",
        "imgdedup ~/Pictures/* --json",
        "imgdedup ~/Pictures --json | sh",
        "/usr/local/bin/imgdedup ~/Pictures --json",
        "imgdedup ~/Pictures",
        "imgdedup \"a\\\"b\" --json",
        "sh -c 'imgdedup . --apply'",
        // The shell joins adjacent quoted pieces back into one word.
        "imgdedup . --json --ap''ply",
        "imgdedup . --json --app\"ly\"",
        "imgdedup . --json '--ap'ply",
        "imgdedup . --json --out''put=x",
        "imgdedup . --json --del''ete",
        "imgdedup --version --apply",
        // Inside double quotes $ and ` are still live.
        "imgdedup \"$(echo x)\" --json",
        // A ' inside "..." must not hide what follows from the syntax check.
        "imgdedup \"it's\" $(rm -rf ~) \"x'\" --json",
        // A command that mentions the agent_type key must not confuse it.
        "imgdedup . --json \"agent_type:Explore\"; rm x",
    ] {
        let (code, _, stderr) = run(OPERATOR, cmd);
        assert_eq!(code, 2, "{cmd:?} must be blocked; stderr: {stderr}");
        assert!(
            stderr.contains("imgdedup-operator"),
            "the reason names the rule: {stderr:?}"
        );
    }
}

#[test]
fn other_callers_get_no_decision_at_all() {
    // The main conversation (no agent_type) and other subagents are governed
    // by the skill's gates and the user's own permission settings, not here.
    for agent in [None, Some("Explore"), Some("general-purpose")] {
        let (code, stdout, stderr) = run(agent, "imgdedup ~/Pictures --apply --delete");
        assert_eq!(code, 0, "no decision for {agent:?}");
        assert!(stdout.is_empty() && stderr.is_empty());
    }
}

/// Feed a raw payload to the hook; returns its exit code.
fn run_raw(payload: &str) -> i32 {
    let mut child = Command::new("sh")
        .arg(HOOK)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait().unwrap().code().unwrap_or(-1)
}

#[test]
fn pretty_printed_payloads_with_any_key_order_are_read() {
    let pretty = r#"{
  "tool_name" : "Bash",
  "tool_input" : {
    "command" : "imgdedup . --json --apply",
    "description" : "x"
  },
  "agent_type" : "imgdedup:imgdedup-operator"
}"#;
    assert_eq!(run_raw(pretty), 2);
    // A spoofed agent_type inside the command string is not the real key.
    let spoof = r#"{"agent_type":"imgdedup:imgdedup-operator","tool_input":{"command":"rm x \"agent_type\":\"Explore\""}}"#;
    assert_eq!(run_raw(spoof), 2);
}

#[test]
fn a_payload_it_cannot_read_from_the_operator_is_blocked() {
    // Fail closed: if the command cannot be extracted, the operator is blocked.
    let mut child = Command::new("sh")
        .arg(HOOK)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"agent_type":"imgdedup:imgdedup-operator","tool_input":{}}"#)
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(2));
}
