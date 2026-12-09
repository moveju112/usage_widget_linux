#![cfg(windows)]

use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::tempdir;

const BIN: &str = env!("CARGO_BIN_EXE_ai-usage-tray");

fn tray(root: &Path, action: &str) -> Command {
    let mut command = Command::new(BIN);
    command
        .arg(action)
        .env("USERPROFILE", root)
        .env("LOCALAPPDATA", root.join("data"))
        .env("APPDATA", root.join("roaming"))
        .env("CLAUDE_CONFIG_DIR", root.join(".claude"))
        .env("CODEX_HOME", root.join(".codex"))
        .env("PATH", root.join("bin"));
    command
}

#[test]
fn windows_reads_claude_capture_and_codex_npm_shim() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    fs::create_dir(root.join("bin")).unwrap();
    fs::create_dir(root.join(".claude")).unwrap();
    fs::copy(BIN, root.join("bin/claude.exe")).unwrap();
    fs::write(
        root.join("bin/codex.cmd"),
        concat!(
            "@echo off\r\n",
            "set /p initialize=\r\n",
            "echo {\"id\":1,\"result\":{}}\r\n",
            "echo {\"id\":2,\"result\":{\"rateLimits\":{\"primary\":{\"windowDurationMins\":300,\"usedPercent\":23}}}}\r\n",
            "\"%SystemRoot%\\System32\\find.exe\" /v \"ai-usage-fixture\" >nul\r\n",
        ),
    )
    .unwrap();

    let payload = json!({"rate_limits": {"five_hour": {"used_percentage": 42}}}).to_string();
    let mut capture = tray(root, "forward")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    capture
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let result = capture.wait_with_output().unwrap();
    assert!(result.status.success());
    assert_eq!(result.stdout, payload.as_bytes());

    let result = tray(root, "once").output().unwrap();
    assert!(result.status.success());
    let state: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(state["claude"]["windows"][0]["percent"], 42);
    assert_eq!(state["codex"]["windows"][0]["percent"], 23, "{state}");
}
