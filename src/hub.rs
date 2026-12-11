use crate::{cli, common::*, relay, schedule};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::AtomicBool,
    time::Duration,
};

mod https;
mod pairing;
pub use https::{invite, listen, revoke};
pub use pairing::{register, setup};

pub const INTERVAL: Duration = Duration::from_secs(30);
const DEADLINE: Duration = Duration::from_secs(10);
const MAX_PACKET: u64 = 32 * 1024;
const PROVIDERS: [&str; 2] = ["claude", "codex"];

fn invalid() -> io::Error {
    io::Error::other("허브 설정 또는 사용량 패킷을 읽을 수 없어.")
}

fn hash(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}

fn config_file() -> PathBuf {
    schedule::config_dir().join("hub.json")
}

fn cache_file() -> PathBuf {
    cache().join("hub.json")
}

// A local request to take or hand back the hub's schedule runner role. It stays until the hub
// reports the requested role, so an offline or interrupted toggle converges on a later sync.
fn runner_request_file() -> PathBuf {
    schedule::config_dir().join("hub-runner.json")
}

fn runner_request() -> Option<bool> {
    json_file(&runner_request_file()).and_then(|value| value["runner"].as_bool())
}

pub fn request_runner(on: bool) -> io::Result<()> {
    if Client::load().and_then(|hub| hub.endpoint).is_none() {
        return Err(io::Error::other("허브에 먼저 연결해줘."));
    }
    write(&runner_request_file(), &json!({"runner":on}))
}

fn write(path: &Path, value: &Value) -> io::Result<()> {
    fs::create_dir_all(path.parent().ok_or_else(invalid)?)?;
    atomic(path, &serde_json::to_vec(value)?, 0o600)
}

fn read_line(reader: impl Read) -> io::Result<Value> {
    let mut bytes = Vec::new();
    let n = BufReader::new(reader)
        .take(MAX_PACKET + 1)
        .read_until(b'\n', &mut bytes)?;
    if n == 0 || n as u64 > MAX_PACKET {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub fn read_setup() -> io::Result<Value> {
    read_line(io::stdin().lock())
}

fn account(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| relay::valid_tag(s))
}

fn at(value: &Value, latest: f64) -> Option<f64> {
    value.as_f64().filter(|t| *t > 0.0 && *t <= latest)
}

type Rows = BTreeMap<(u64, String), Value>;

fn rows(sources: [&Value; 2], field: &str, latest: f64, limit: usize) -> Vec<Value> {
    let mut chosen = Rows::new();
    for source in sources {
        for input in source[field].as_array().into_iter().flatten() {
            let Some(mut row) = window(&input["minutes"], &input["percent"], &input["resets"])
            else {
                continue;
            };
            let Some(observed) = at(input.get("received").unwrap_or(&source["received"]), latest)
            else {
                continue;
            };
            let name = if field == "models" {
                let Some(name) = input["name"].as_str().filter(|s| {
                    !s.is_empty() && s.chars().count() <= 32 && !s.chars().any(char::is_control)
                }) else {
                    continue;
                };
                row["name"] = name.into();
                if let Some(share) = input["share"].as_f64().filter(|s| *s > 0.0 && *s < 100.0) {
                    row["share"] = share.into();
                }
                name.to_owned()
            } else {
                String::new()
            };
            let key = (row["minutes"].as_u64().unwrap(), name);
            if chosen.get(&key).and_then(|r| r["received"].as_f64()) >= Some(observed) {
                continue;
            }
            row["received"] = observed.into();
            chosen.insert(key, row);
        }
    }
    if chosen.len() > limit {
        let mut ordered: Vec<_> = chosen.iter().collect();
        ordered.sort_by(|(_, left), (_, right)| {
            right["received"]
                .as_f64()
                .unwrap()
                .total_cmp(&left["received"].as_f64().unwrap())
        });
        let discard: Vec<_> = ordered
            .into_iter()
            .skip(limit)
            .map(|(key, _)| key.clone())
            .collect();
        for key in discard {
            chosen.remove(&key);
        }
    }
    chosen.into_values().collect()
}

fn merge(before: &Value, incoming: &Value, latest: f64) -> Option<Value> {
    let windows = rows([before, incoming], "windows", latest, 8);
    let models = rows([before, incoming], "models", latest, 32);
    let received = windows
        .iter()
        .chain(&models)
        .filter_map(|row| row["received"].as_f64())
        .max_by(f64::total_cmp)?;
    let mut result = snapshot("허브", windows, Some(received), "ok");
    if !models.is_empty() {
        result["models"] = models.into();
    }
    Some(result)
}

#[derive(Clone)]
enum Identity {
    Unknown,
    Missing,
    Verified(String),
}

impl Identity {
    fn local(snapshot: &Value, tag: Option<&str>) -> Self {
        if let Some(tag) = tag {
            Self::Verified(tag.to_owned())
        } else if matches!(snapshot["status"].as_str(), Some("missing" | "login")) {
            Self::Missing
        } else {
            Self::Unknown
        }
    }
}

#[derive(Clone)]
pub struct Samples {
    identities: [Identity; 2],
    providers: Value,
}

impl Samples {
    pub fn new(state: &Value, claude: Option<&str>, codex: Option<&str>) -> Self {
        let identities = [
            Identity::local(&state["claude"], claude),
            Identity::local(&state["codex"], codex),
        ];
        let mut providers = json!({});
        for (name, identity) in PROVIDERS.into_iter().zip(&identities) {
            if let Identity::Verified(id) = identity
                && state[name]["status"] == "ok"
                && let Some(usage) = merge(&Value::Null, &state[name], now() + 5.0)
            {
                providers[name] = json!({"account":id,"usage":usage});
            }
        }
        Self {
            identities,
            providers,
        }
    }

    fn request(&self) -> Value {
        json!({"version":1,"providers":self.providers})
    }
}

fn payload(current: &Value, request: &Value, at: f64) -> io::Result<Value> {
    if request["version"] != 1 || !request["providers"].is_object() {
        return Err(invalid());
    }
    let mut next = current.clone();
    for name in PROVIDERS {
        let member = &request["providers"][name];
        let Some(tag) = account(&member["account"]) else {
            continue;
        };
        let existing = &current[name];
        if account(&existing["account"]).is_some_and(|bound| bound != tag) {
            continue;
        }
        if let Some(usage) = merge(&existing["usage"], &member["usage"], at + 5.0) {
            next[name] = json!({"account":tag,"usage":usage});
        }
    }
    Ok(next)
}

fn state_folder() -> PathBuf {
    schedule::state_dir().join("hub")
}

fn command_path(path: &Path) -> io::Result<String> {
    let s = path
        .to_str()
        .filter(|s| path.is_absolute() && !s.chars().any(char::is_control))
        .ok_or_else(invalid)?;
    #[cfg(unix)]
    {
        let _ = s;
        Ok(crate::install::shell_quote(path))
    }
    #[cfg(windows)]
    {
        if s.chars().any(|c| r#""%!&|<>^"#.contains(c)) {
            return Err(invalid());
        }
        Ok(format!("\"{s}\""))
    }
}

fn forced_command(dir: &Path, id: &str) -> io::Result<String> {
    #[cfg(unix)]
    let exe = std::env::current_exe()?;
    #[cfg(windows)]
    let exe = crate::windows::updates::launcher()?;
    let command = format!(
        "{} hub-exchange {id} {}",
        command_path(&exe)?,
        command_path(dir)?
    );
    #[cfg(unix)]
    return Ok(format!("/usr/bin/timeout -k 2s 15s {command}")
        .replace('\\', "\\\\")
        .replace('"', "\\\""));
    #[cfg(windows)]
    // Start with a cmd.exe built-in so the quoted executable and state paths stay separate.
    Ok(format!("call {command}").replace('"', "\\\""))
}

pub fn key(runner: bool) -> io::Result<()> {
    let (device, line) = key_entry(&read_line(io::stdin().lock())?)?;
    if runner {
        let dir = state_folder();
        fs::create_dir_all(&dir)?;
        let _lock = relay::locked(&dir.join("lock"))?;
        claim_runner(&dir, &device)?;
    }
    println!("{line}");
    Ok(())
}

fn key_entry(pair: &Value) -> io::Result<(String, String)> {
    if pair["version"] != 1 {
        return Err(invalid());
    }
    let key = relay::public_key(pair["publicKey"].as_str().ok_or_else(invalid)?)?;
    let device = hash(&key);
    let dir = state_folder();
    let command = forced_command(&dir, &device)?;
    Ok((
        device,
        format!("restrict,command=\"{command}\" {key} ai-usage-tray-hub"),
    ))
}

// The latest device that asks for the runner role takes it over, so one toggle moves it.
fn set_runner(dir: &Path, device: &str, on: bool) -> io::Result<()> {
    if on == (designated_runner(dir)?.as_deref() == Some(device)) {
        return Ok(());
    }
    if on {
        write(&dir.join("runner.json"), &json!({"device":device}))?;
    } else {
        remove_file(&dir.join("runner.json"))?;
    }
    https::clear_runner(dir)
}

fn claim_runner(dir: &Path, device: &str) -> io::Result<()> {
    match designated_runner(dir)?.as_deref() {
        None => write(&dir.join("runner.json"), &json!({"device":device})),
        Some(current) if current == device => Ok(()),
        _ => Err(io::Error::other(
            "이미 다른 허브 예약 실행 기기가 지정돼 있어.",
        )),
    }
}

fn designated_runner(dir: &Path) -> io::Result<Option<String>> {
    let ssh = schedule::read_optional(&dir.join("runner.json"))?;
    if let Some(device) = account(&ssh["device"]) {
        return Ok(Some(device.to_owned()));
    }
    https::runner(dir)
}

pub fn receive(device: &str, dir: &Path) -> io::Result<Value> {
    if !relay::valid_tag(device) || !dir.is_absolute() {
        return Err(invalid());
    }
    let request = read_line(io::stdin().lock())?;
    fs::create_dir_all(dir)?;
    let _lock = relay::locked(&dir.join("lock"))?;
    exchange_locked(device, dir, &request)
}

fn local_device() -> String {
    hash("ai-usage-tray/hub-host/v1")
}

// The hub host joins like the first remote device: it takes the schedule role only when it
// has never synced and nobody holds the role, so a later hand-off is never taken back.
fn exchange_local(dir: &Path, device: &str, mut request: Value, first: bool) -> io::Result<Value> {
    let _lock = relay::locked(&dir.join("lock"))?;
    if first && request["runner"].is_null() && designated_runner(dir)?.is_none() {
        request["runner"] = true.into();
    }
    exchange_locked(device, dir, &request)
}

fn exchange_locked(device: &str, dir: &Path, request: &Value) -> io::Result<Value> {
    let file = dir.join("usage.json");
    let old = schedule::read_optional(&file)?;
    let current = if old.is_null() { json!({}) } else { old };
    let next = payload(&current, request, now())?;
    if let Some(on) = request["runner"].as_bool() {
        set_runner(dir, device, on)?;
    }
    let runner = designated_runner(dir)?;
    if next != current {
        write(&file, &next)?;
    }
    Ok(
        json!({"version":1,"device":device,"providers":next,"runner":runner.as_deref() == Some(device)}),
    )
}

pub fn connect(args: &[OsString]) -> io::Result<()> {
    let (host, key, public) =
        relay::ssh_settings(args, "사용법: hub-connect SSH_HOST ED25519_PRIVATE_KEY")?;
    if key.to_str().is_none() {
        return Err(invalid());
    }
    write(
        &config_file(),
        &json!({"version":1,"host":host,"key":key,"device":hash(&public)}),
    )?;
    crate::publish(&json!({"version":1,"publicKey":public}))
}

pub fn disconnect() -> io::Result<()> {
    remove_file(&config_file())?;
    remove_file(&runner_request_file())?;
    remove_file(&cache_file())
}

#[derive(Clone)]
pub struct Endpoint {
    transport: Transport,
    device: String,
}

#[derive(Clone)]
enum Transport {
    Ssh { host: String, key: PathBuf },
    Https { url: String, credential: String },
    // The hub's own tray writes to the hub store directly, so it needs no SSH key for itself.
    Local,
}

impl Endpoint {
    fn from_config(cfg: &Value) -> Option<Self> {
        if cfg["version"] != 1 {
            return None;
        }
        let device = account(&cfg["device"])?.to_owned();
        let transport = match cfg["transport"].as_str() {
            None | Some("ssh") => {
                let host = cfg["host"]
                    .as_str()
                    .filter(|s| relay::valid_host(s))?
                    .to_owned();
                let key = PathBuf::from(cfg["key"].as_str()?);
                if !key.is_absolute() {
                    return None;
                }
                Transport::Ssh { host, key }
            }
            Some("local") if device == local_device() => Transport::Local,
            Some("https") => {
                let url = https::origin(cfg["url"].as_str()?)?;
                let credential = account(&cfg["credential"])?;
                if hash(credential) != device {
                    return None;
                }
                Transport::Https {
                    url,
                    credential: credential.to_owned(),
                }
            }
            _ => return None,
        };
        Some(Self { transport, device })
    }

    fn describe(&self) -> Value {
        match &self.transport {
            Transport::Ssh { host, .. } => json!({"transport":"ssh","address":host}),
            Transport::Https { url, .. } => json!({"transport":"https","address":url}),
            Transport::Local => json!({"transport":"local","address":"이 기기"}),
        }
    }

    pub fn exchange(&self, samples: &Samples, cancel: &AtomicBool) -> Option<Value> {
        let mut request = samples.request();
        let wanted = runner_request();
        if let Some(on) = wanted {
            request["runner"] = on.into();
        }
        let reply = self.request(request, cancel)?;
        // A toggle made during this exchange is kept for the next one.
        if wanted.is_some_and(|on| reply["runner"] == on) && runner_request() == wanted {
            let _ = remove_file(&runner_request_file());
        }
        Some(reply)
    }

    fn request(&self, request: Value, cancel: &AtomicBool) -> Option<Value> {
        let reply = match &self.transport {
            Transport::Ssh { host, key } => {
                let mut cmd = pairing::openssh("ssh").ok()?;
                relay::ssh_args(&mut cmd, host, key, "ai-usage-tray-hub");
                request_json(cmd, request, cancel)
            }
            Transport::Https { url, credential } => https::post(
                url,
                "/v1/exchange",
                json!({"credential":credential,"usage":request}),
                cancel,
            )
            .ok()?,
            Transport::Local => {
                let first = !cache_file().exists();
                exchange_local(&state_folder(), &self.device, request, first).ok()?
            }
        };
        normalize_reply(&reply, &self.device)
    }
}

fn request_json(cmd: Command, request: Value, cancel: &AtomicBool) -> Value {
    cli::run(cmd, cancel, DEADLINE, "허브", move |mut input, output| {
        if serde_json::to_writer(&mut input, &request).is_err() || input.write_all(b"\n").is_err() {
            return Value::Null;
        }
        drop(input);
        read_line(output).unwrap_or_default()
    })
}

fn normalize_reply(reply: &Value, expected_device: &str) -> Option<Value> {
    if reply["device"] != expected_device {
        return None;
    }
    let runner = reply["runner"].as_bool()?;
    let providers = payload(&json!({}), reply, 253402300800.0).ok()?;
    Some(json!({"version":1,"device":expected_device,"providers":providers,"runner":runner}))
}

pub struct Client {
    pub endpoint: Option<Endpoint>,
    cache_scope: String,
    reply: Value,
    synced: Option<f64>,
    online: bool,
}

impl Client {
    pub fn load() -> Option<Self> {
        let cfg = match schedule::read_optional(&config_file()) {
            // A device that hosts the hub joins it without a saved connection.
            Ok(cfg) if cfg.is_null() && state_folder().is_dir() => {
                json!({"version":1,"transport":"local","device":local_device()})
            }
            Ok(cfg) if cfg.is_null() => return None,
            Ok(cfg) => cfg,
            Err(_) => Value::Null,
        };
        let endpoint = Endpoint::from_config(&cfg);
        let cache_scope = hash(&cfg.to_string());
        let cached = json_file(&cache_file())
            .filter(|value| endpoint.is_some() && value["scope"] == cache_scope)
            .unwrap_or_default();
        let reply = endpoint
            .as_ref()
            .and_then(|endpoint| normalize_reply(&cached["reply"], &endpoint.device))
            .unwrap_or_default();
        Some(Self {
            endpoint,
            cache_scope,
            reply,
            synced: timestamp(&cached["synced"]),
            online: false,
        })
    }

    pub fn update(&mut self, reply: Option<Value>) {
        self.online = reply.is_some();
        if let Some(reply) = reply {
            self.reply = reply;
            self.synced = Some(now());
            let _ = write(
                &cache_file(),
                &json!({"scope":self.cache_scope,"reply":self.reply,"synced":self.synced}),
            );
        }
    }

    pub fn runner_account(&self, samples: &Samples, i: usize) -> Option<String> {
        let provider = &self.reply["providers"][PROVIDERS[i]];
        if self.online
            && self.reply["runner"] == true
            && let Identity::Verified(id) = &samples.identities[i]
            && account(&provider["account"]) == Some(id.as_str())
        {
            Some(id.to_owned())
        } else {
            None
        }
    }

    pub fn present(&self, state: &Value, samples: &Samples) -> Value {
        let mut state = state.clone();
        let mut mismatch = false;
        for (name, identity) in PROVIDERS.into_iter().zip(&samples.identities) {
            let provider = &self.reply["providers"][name];
            let Some(bound) = account(&provider["account"]) else {
                continue;
            };
            match identity {
                Identity::Verified(id) if id != bound => mismatch = true,
                // A healthy but unidentified local account stays local. A fresh tray can
                // render its cache while a local probe is still in flight.
                Identity::Unknown if state[name]["status"] == "ok" => mismatch = true,
                _ => state[name] = provider["usage"].clone(),
            }
        }
        let time = self
            .synced
            .and_then(|at| DateTime::<Utc>::from_timestamp_secs(at as i64));
        let designated = self.reply["runner"] == true;
        let request = runner_request();
        let scheduling = match request {
            Some(true) => "claiming",
            Some(false) => "releasing",
            None if !self.online => "offline",
            None if designated => "runner",
            None => "standby",
        };
        state["hub"] = json!({"online":self.online,"synced":self.synced,
            "runner":self.online && designated,"designated":request.unwrap_or(designated),
            "scheduling":scheduling,"accountMismatch":mismatch});
        if let Some(endpoint) = &self.endpoint {
            state["hub"]["transport"] = endpoint.describe()["transport"].clone();
            state["hub"]["address"] = endpoint.describe()["address"].clone();
        }
        let mut notice = match (self.endpoint.is_some(), self.online) {
            (false, _) => "허브 설정 오류".into(),
            (true, true) => "허브 연결됨".to_owned(),
            (true, false) => "허브 연결 안 됨".to_owned(),
        };
        if let Some(time) = time {
            notice.push_str(&format!(
                " · 마지막 동기화 {}",
                time.format("%m/%d %H:%M UTC")
            ));
        }
        if mismatch {
            notice.push_str(" · 계정이 일치하지 않는 항목은 로컬 표시");
        }
        if self.online && self.reply["runner"] == true {
            notice.push_str(" · 예약 실행 기기");
        }
        state["notice"] = notice.into();
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_requests_move_and_release_the_role() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let request = |runner: Option<bool>| {
            let mut value = json!({"version":1,"providers":{}});
            if let Some(on) = runner {
                value["runner"] = on.into();
            }
            value
        };
        let first = "a".repeat(64);
        let second = "b".repeat(64);
        assert_eq!(
            exchange_locked(&first, dir, &request(Some(true))).unwrap()["runner"],
            true
        );
        // A request without the field leaves the role alone, as from an older client.
        assert_eq!(
            exchange_locked(&second, dir, &request(None)).unwrap()["runner"],
            false
        );
        assert_eq!(
            exchange_locked(&second, dir, &request(Some(true))).unwrap()["runner"],
            true
        );
        assert_eq!(
            exchange_locked(&first, dir, &request(None)).unwrap()["runner"],
            false
        );
        // Releasing a role held by another device does not take it away.
        assert_eq!(
            exchange_locked(&first, dir, &request(Some(false))).unwrap()["runner"],
            false
        );
        assert_eq!(designated_runner(dir).unwrap(), Some(second.clone()));
        assert_eq!(
            exchange_locked(&second, dir, &request(Some(false))).unwrap()["runner"],
            false
        );
        assert_eq!(designated_runner(dir).unwrap(), None);
    }

    #[test]
    fn hub_host_shares_its_usage_and_claims_only_an_unheld_role() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let at = now() - 60.0;
        let claude = "c".repeat(64);
        let host = local_device();
        let remote = "a".repeat(64);
        let sample = json!({"version":1,"providers":{"claude":{"account":claude,"usage":{
            "received":at,"windows":[{"minutes":300,"percent":12,"resets":at + 3600.0}]}}}});
        let reply = exchange_local(dir, &host, sample.clone(), true).unwrap();
        assert_eq!(reply["runner"], true);
        let shared = exchange_locked(&remote, dir, &json!({"version":1,"providers":{}})).unwrap();
        assert_eq!(shared["providers"]["claude"]["account"], claude.as_str());
        assert_eq!(
            shared["providers"]["claude"]["usage"]["windows"][0]["percent"],
            12
        );
        // Once the role is handed off or released, later syncs never take it back.
        exchange_locked(
            &remote,
            dir,
            &json!({"version":1,"providers":{},"runner":true}),
        )
        .unwrap();
        assert_eq!(
            exchange_local(dir, &host, sample.clone(), true).unwrap()["runner"],
            false
        );
        exchange_locked(
            &remote,
            dir,
            &json!({"version":1,"providers":{},"runner":false}),
        )
        .unwrap();
        assert_eq!(
            exchange_local(dir, &host, sample, false).unwrap()["runner"],
            false
        );
        assert_eq!(designated_runner(dir).unwrap(), None);
    }

    #[test]
    fn newer_observations_replace_only_the_matching_period_or_model() {
        let row = |minutes, percent, received| json!({"minutes":minutes,"percent":percent,"received":received,"note":"local fixture"});
        let old = json!({"windows":[row(300,10,900),row(10080,35,950)],"models":[
            {"name":"Fable","minutes":10080,"percent":42,"received":940,"share":50}
        ]});
        let next = json!({"windows":[row(300,0,960),row(10080,4,920),row(60,99,1100)],"models":[
            {"name":"Fable","minutes":10080,"percent":99,"received":930},
            {"name":"Other","minutes":10080,"percent":12,"received":910}
        ]});
        let merged = merge(&old, &next, 1000.0).unwrap();
        assert_eq!(merged["windows"].as_array().unwrap().len(), 2);
        assert_eq!(merged["windows"][0]["percent"], 0);
        assert_eq!(merged["windows"][1]["percent"], 35);
        assert_eq!(merged["models"][0]["percent"], 42);
        assert_eq!(merged["models"][0]["share"], 50.0);
        assert_eq!(merged["models"][1]["percent"], 12);
        assert!(merged["windows"][0].get("note").is_none());
        assert_eq!(merge(&merged, &next, 1000.0).unwrap(), merged);
    }
}
