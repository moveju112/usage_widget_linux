#![cfg(windows)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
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

fn send_json(command: &mut Command, data: &Value) -> std::process::Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(data.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn windows_queues_and_receives_the_same_ssh_packet_as_linux() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let sender = root.join("data/ai-usage-tray/sender");
    fs::create_dir_all(&sender).unwrap();
    fs::create_dir_all(root.join(".claude")).unwrap();
    let account = format!(
        "{:x}",
        Sha256::digest("ai-usage-tray/claude/v1/test-account")
    );
    fs::write(
        root.join(".claude/.claude.json"),
        json!({"oauthAccount":{"accountUuid":"test-account"}}).to_string(),
    )
    .unwrap();
    fs::write(
        sender.join("sender.json"),
        json!({"account":account}).to_string(),
    )
    .unwrap();
    let payload = json!({"rate_limits":{"five_hour":{"used_percentage":42}}});
    let captured = send_json(tray(root, "sender").arg("forward"), &payload);
    assert!(captured.status.success());
    assert_eq!(captured.stdout, payload.to_string().as_bytes());
    let packet: Value =
        serde_json::from_slice(&fs::read(sender.join("pending.json")).unwrap()).unwrap();
    let ack = send_json(tray(root, "receive").arg(&account), &packet);
    assert!(ack.status.success(), "{ack:?}");
    assert_eq!(ack.stdout, b"ok\n");
    let view = tray(root, "once").output().unwrap();
    let state: Value = serde_json::from_slice(&view.stdout).unwrap();
    assert_eq!(state["claude"]["windows"][0]["percent"], 42);

    let other = "b".repeat(64);
    let refused = send_json(
        tray(root, "receive").arg(&other),
        &json!({"v":1,"account":other,"received":SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs(),"windows":packet["windows"]}),
    );
    assert!(!refused.status.success());
    assert!(refused.stdout.is_empty());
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
