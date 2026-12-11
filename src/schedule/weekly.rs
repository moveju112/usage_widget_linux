use super::{read_optional, record, state_dir};
use crate::common::now;
use serde_json::{Value, json};
#[cfg(unix)]
use std::{env, process::Command};
use std::{fs, io};

pub const RECORD: &str = "codex-weekly-wake.json";
const MAX_AGE: f64 = 15.0 * 60.0;

pub struct Reset {
    observed: f64,
    resets: Option<f64>,
}

impl Reset {
    pub fn still_empty(&self, windows: &[Value]) -> bool {
        weekly_window(windows).is_some_and(|window| {
            window["percent"].as_f64() == Some(0.0)
                && self
                    .resets
                    .is_none_or(|at| window["resets"].as_f64() == Some(at))
        })
    }

    pub fn skipped(&self) -> Option<&'static str> {
        if now() - self.observed >= MAX_AGE {
            return Some("expired");
        }
        (enabled().ok() != Some(true)).then_some("changed")
    }
}

fn weekly_window(windows: &[Value]) -> Option<&Value> {
    windows.iter().find(|window| window["minutes"] == 10080)
}

#[cfg(unix)]
fn enabled() -> io::Result<bool> {
    let exe = env::current_exe()?;
    let schemas = exe.with_file_name("schemas");
    if !schemas.join("gschemas.compiled").try_exists()? {
        return Ok(true);
    }
    let output = Command::new("gsettings")
        .arg("--schemadir")
        .arg(schemas)
        .args([
            "get",
            "org.gnome.shell.extensions.ai-usage-tray",
            "codex-weekly-wake",
        ])
        .output()?;
    match (output.status.success(), output.stdout.as_slice()) {
        (true, b"true\n") => Ok(true),
        (true, b"false\n") => Ok(false),
        _ => Err(io::Error::other("주간 초기화 설정을 읽을 수 없어.")),
    }
}

#[cfg(windows)]
pub fn enabled() -> io::Result<bool> {
    match read_optional(&super::config_dir().join(RECORD))? {
        value if value.is_null() => Ok(true),
        value => value["enabled"]
            .as_bool()
            .ok_or_else(|| io::Error::other("주간 초기화 설정을 읽을 수 없어.")),
    }
}

#[cfg(windows)]
pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let dir = super::config_dir();
    fs::create_dir_all(&dir)?;
    record(&dir.join(RECORD), &json!({"enabled": enabled}))
}

pub fn observe(snapshot: &Value, account: Option<&str>) -> io::Result<Option<Reset>> {
    let Some(window) = snapshot["windows"]
        .as_array()
        .and_then(|rows| weekly_window(rows))
    else {
        return Ok(None);
    };
    let Some(observed) = window["received"]
        .as_f64()
        .or_else(|| snapshot["received"].as_f64())
    else {
        return Ok(None);
    };
    if snapshot["status"] != "ok" || !(0.0..MAX_AGE).contains(&(now() - observed)) {
        return Ok(None);
    }
    let Some(percent) = window["percent"].as_f64() else {
        return Ok(None);
    };
    let resets = window["resets"].as_f64();
    let dir = state_dir();
    fs::create_dir_all(&dir)?;
    let path = dir.join(RECORD);
    let lock = fs::OpenOptions::new()
        .write(true)
        .truncate(false)
        .create(true)
        .open(path.with_extension("lock"))?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(None),
        Err(fs::TryLockError::Error(err)) => return Err(err),
    }
    let previous = read_optional(&path)?;
    let previous = if previous["account"].as_str() == account {
        previous
    } else {
        Value::Null
    };
    if previous["observed"]
        .as_f64()
        .is_some_and(|at| at >= observed)
        || previous["percent"].as_f64() == Some(percent) && previous["resets"].as_f64() == resets
    {
        return Ok(None);
    }
    let mut next = json!({"observed":observed,"percent":percent,"resets":resets,
        "handled":previous["handled"]});
    if let Some(account) = account {
        next["account"] = account.into();
    }
    let mut pending = None;
    if percent == 0.0
        && previous["percent"]
            .as_f64()
            .is_some_and(|value| value > 0.0)
    {
        let previous_reset = previous["resets"].as_f64();
        let due = previous_reset.is_none_or(|at| at <= observed + 5.0 * 60.0);
        let advanced = previous_reset
            .zip(resets)
            .is_some_and(|(before, after)| after > before + 24.0 * 60.0 * 60.0);
        let event = match (previous_reset, resets) {
            (Some(at), _) => format!("after:{at}"),
            (None, Some(at)) => format!("window:{at}"),
            (None, None) => format!("zero:{observed}"),
        };
        if (due || advanced) && previous["handled"] != event && enabled()? {
            next["handled"] = event.into();
            pending = Some(Reset { observed, resets });
        }
    }
    // Save the claim before dispatch so failures and restarts cannot replay it.
    record(&path, &next)?;
    Ok(pending)
}
