#![cfg(windows)]

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    os::windows::process::CommandExt,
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

#[test]
fn windows_hub_pairing_and_exchange_share_the_common_protocol() {
    let client = tempdir().unwrap();
    let hub = tempfile::Builder::new()
        .prefix("usage hub ")
        .tempdir()
        .unwrap();
    let private = client.path().join("fixture");
    fs::write(&private, b"local fixture").unwrap();
    fs::write(
        private.with_extension("pub"),
        format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "A".repeat(43)),
    )
    .unwrap();
    let pairing = tray(client.path(), "hub-connect")
        .arg("tray@hub")
        .arg(private)
        .output()
        .unwrap();
    assert!(pairing.status.success(), "{pairing:?}");
    let pair = serde_json::from_slice(&pairing.stdout).unwrap();
    let auth = send_json(tray(hub.path(), "hub-key").arg("--runner"), &pair);
    assert!(auth.status.success(), "{auth:?}");
    let line = String::from_utf8(auth.stdout).unwrap();
    assert!(line.starts_with("restrict,command="));
    assert!(line.ends_with(" ai-usage-tray-hub\n") || line.ends_with(" ai-usage-tray-hub\r\n"));
    let program_data = hub.path().join("program data");
    let admin_keys = program_data.join("ssh/administrators_authorized_keys");
    let user_keys = hub.path().join(".ssh/authorized_keys");
    for file in [&admin_keys, &user_keys] {
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, b"# existing entries").unwrap();
    }
    for _ in 0..2 {
        let result = send_json(
            tray(hub.path(), "hub-register").env("ProgramData", &program_data),
            &pair,
        );
        assert!(
            result.status.success(),
            "SSH registration failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let contents = [&admin_keys, &user_keys].map(|path| fs::read_to_string(path).unwrap());
    assert!(
        contents
            .iter()
            .all(|text| text.starts_with("# existing entries"))
    );
    assert_eq!(
        contents
            .iter()
            .map(|text| text.matches("restrict,command=").count())
            .sum::<usize>(),
        1
    );
    let (forced, _) = line
        .strip_prefix("restrict,command=\"")
        .unwrap()
        .split_once("\" ssh-ed25519 ")
        .unwrap();
    let forced = forced.replace("\\\"", "\"");
    let dir = hub.path().join("data/ai-usage-tray/state/hub");
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let packet = json!({"version":1,"providers":{"codex":{"account":"a".repeat(64),"usage":{
        "received":at,"windows":[{"minutes":300,"percent":42}],"models":[{"name":"Fixture","minutes":10080,"percent":7}]
    }}}});
    let reply = send_json(
        Command::new("cmd.exe")
            .current_dir(hub.path())
            .args(["/d", "/c"])
            .raw_arg(&forced),
        &packet,
    );
    assert!(reply.status.success(), "{forced:?} {reply:?}");
    let runner: Value = serde_json::from_slice(&reply.stdout).unwrap();
    assert_eq!(runner["runner"], true);
    assert_eq!(
        runner["providers"]["codex"]["usage"]["windows"][0]["percent"],
        42
    );
    let peer = "b".repeat(64);
    let response = send_json(
        tray(hub.path(), "hub-exchange").arg(peer).arg(dir),
        &json!({"version":1,"providers":{}}),
    );
    assert!(response.status.success(), "{response:?}");
    let fetched: Value = serde_json::from_slice(&response.stdout).unwrap();
    assert_eq!(fetched["runner"], false);
    assert_eq!(runner["providers"], fetched["providers"]);
    assert!(
        tray(client.path(), "hub-disconnect")
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(
        !client
            .path()
            .join("data/ai-usage-tray/config/hub.json")
            .exists()
    );
}

#[test]
fn windows_weekly_wake_logs_drift_and_result() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let state = root.join("data/ai-usage-tray/state");
    fs::create_dir_all(&state).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    fs::write(
        state.join("codex-weekly-wake.json"),
        r#"{"percent":9,"resets":1}"#,
    )
    .unwrap();
    let shim = r#"@echo off
set /p initialize=
echo {"id":1,"result":{}}
if exist "%USERPROFILE%\checked" goto wake
echo checked > "%USERPROFILE%\checked"
echo {"id":2,"result":{"rateLimits":{"secondary":{"windowDurationMins":10080,"usedPercent":0,"resetsAt":2200000000}}}}
goto done
:wake
echo {"id":2,"result":{"account":{"type":"chatgpt"}}}
echo {"id":5,"result":{"rateLimits":{"secondary":{"windowDurationMins":10080,"usedPercent":0,"resetsAt":2200000005}}}}
echo {"id":6,"result":{"data":[{"model":"gpt-5.10-luna"}]}}
echo {"id":3,"result":{"thread":{"id":"thread"},"model":"gpt-5.10-luna","modelProvider":"openai"}}
echo {"id":4,"result":{"turn":{"id":"turn"}}}
echo {"method":"turn/completed","params":{"threadId":"thread","turn":{"id":"turn","status":"completed"}}}
:done
"%SystemRoot%\System32\find.exe" /v "ai-usage-fixture" >nul
"#;
    fs::write(root.join("bin/codex.cmd"), shim.replace('\n', "\r\n")).unwrap();
    let mut child = tray(root, "serve")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let log = loop {
        let data: Value = fs::read(state.join("codex-weekly-wake-log.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        if data["events"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(|r| r["event"] == "result"))
            || std::time::Instant::now() >= deadline
        {
            break data;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    drop(child.stdin.take());
    assert!(child.wait().unwrap().success());
    assert_eq!(log["events"][2]["event"], "dispatch", "{log}");
    assert_eq!(log["events"][3]["status"], "ok", "{log}");
}
