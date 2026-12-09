use crate::{
    common::{atomic, json_file, now, windows_data},
    schedule::config_dir,
    update::{self, Check, Package},
};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub(super) const VERSION: &str = env!("CARGO_PKG_VERSION");
const INTERVAL: Duration = Duration::from_secs(30 * 60);
const INITIAL_DELAY: Duration = Duration::from_secs(20);
const LAUNCHER: &str = "AI_USAGE_TRAY_LAUNCHER";

fn directory() -> PathBuf {
    windows_data().join("updates")
}

fn setting() -> PathBuf {
    config_dir().join("auto-update.json")
}

fn enabled() -> bool {
    json_file(&setting())
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

fn installation_lock(dir: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(dir)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("install.lock"))?;
    file.lock()?;
    Ok(file)
}

fn selected(dir: &Path, value: &Value, running: &str) -> Option<PathBuf> {
    let version = update::version(value["version"].as_str()?)?;
    let sha = value["sha256"].as_str()?;
    let size = value["size"].as_u64()?;
    if version <= update::version(running)?
        || sha.len() != 64
        || !sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    let binary = dir.join(sha).join(update::executable_name());
    update::verify(&binary, size, sha).ok()?;
    Some(binary)
}

fn install(dir: &Path, package: &Package) -> io::Result<()> {
    let _lock = installation_lock(dir)?;
    let active = dir.join("active.json");
    let previous = json_file(&active);
    if previous.as_ref().is_some_and(|v| {
        v["version"].as_str().and_then(update::version) >= update::version(&package.number)
            && selected(dir, v, "0.0.0").is_some()
    }) {
        return Ok(());
    }
    let source = package.binary();
    let version = Command::new(&source).arg("--version").output()?;
    if !version.status.success()
        || std::str::from_utf8(&version.stdout).map(str::trim) != Ok(package.number.as_str())
    {
        return Err(io::Error::other("실행 파일 버전이 릴리스 버전과 달라요."));
    }
    let folder = dir.join(&package.sha);
    fs::create_dir_all(&folder)?;
    let binary = folder.join(update::executable_name());
    if update::verify(&binary, package.size, &package.sha).is_err() {
        atomic(&binary, &fs::read(source)?, 0o700)?;
        update::verify(&binary, package.size, &package.sha)?;
    }
    let mut value = json!({"version":package.number,"sha256":package.sha,"size":package.size});
    if let Some(mut previous) = previous.filter(|v| selected(dir, v, "0.0.0").is_some()) {
        previous.as_object_mut().unwrap().remove("previous");
        value["previous"] = previous;
    }
    atomic(&active, &serde_json::to_vec(&value)?, 0o600)
}

pub(crate) fn launcher() -> io::Result<PathBuf> {
    Ok(env::var_os(LAUNCHER)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_file())
        .unwrap_or(env::current_exe()?))
}

pub(super) fn start_selected() -> io::Result<bool> {
    let dir = directory();
    let active = dir.join("active.json");
    while let Some(value) = json_file(&active) {
        let binary = selected(&dir, &value, VERSION);
        let claims_newer =
            value["version"].as_str().and_then(update::version) > update::version(VERSION);
        if !claims_newer {
            break;
        }
        if let Some(binary) = binary {
            if let Ok(path) = fs::canonicalize(&binary)
                && fs::canonicalize(env::current_exe()?).is_ok_and(|current| path == current)
            {
                break;
            }
            let result = Command::new(binary)
                .env(LAUNCHER, launcher()?)
                .arg("start")
                .stdin(Stdio::null())
                .status();
            if result.is_ok_and(|status| status.success()) {
                return Ok(true);
            }
        }
        // Leave a concurrently selected release alone and try it on the next pass.
        let _lock = installation_lock(&dir)?;
        if json_file(&active).as_ref() == Some(&value) {
            if selected(&dir, &value["previous"], VERSION).is_some() {
                atomic(&active, &serde_json::to_vec(&value["previous"])?, 0o600)?;
            } else {
                fs::remove_file(&active)?;
            }
        }
    }
    Ok(false)
}

pub(super) fn restart() -> io::Result<()> {
    Command::new(launcher()?)
        .env_remove(LAUNCHER)
        .arg("start")
        .spawn()?;
    Ok(())
}

enum ResultState {
    Unpublished,
    Current,
    Available(String),
    Installed(String),
}

fn check(dir: &Path, download: bool, manual: bool) -> io::Result<ResultState> {
    fs::create_dir_all(dir)?;
    let active = json_file(&dir.join("active.json"));
    let selected_version = active
        .as_ref()
        .filter(|value| selected(dir, value, VERSION).is_some())
        .and_then(|value| value["version"].as_str());
    Ok(
        match update::check(selected_version.unwrap_or(VERSION), dir, || {
            download && (manual || enabled())
        })? {
            Check::Unpublished => ResultState::Unpublished,
            Check::Current => selected_version
                .map(|version| ResultState::Installed(version.into()))
                .unwrap_or(ResultState::Current),
            Check::Available(version) => ResultState::Available(version),
            Check::Downloaded(package) if manual || enabled() => {
                install(dir, &package)?;
                ResultState::Installed(package.number)
            }
            Check::Downloaded(package) => ResultState::Available(package.number),
        },
    )
}

pub(crate) fn command(action: &str, as_json: bool) -> io::Result<()> {
    let result = check(&directory(), action == "update", true)?;
    let (state, version) = match &result {
        ResultState::Unpublished => ("unpublished", VERSION),
        ResultState::Current => ("current", VERSION),
        ResultState::Available(version) => ("available", version.as_str()),
        ResultState::Installed(version) => ("installed", version.as_str()),
    };
    if as_json {
        println!("{}", json!({"state":state,"version":version}));
    } else {
        println!("{}", label(Ok(result)));
    }
    Ok(())
}

fn label(result: io::Result<ResultState>) -> String {
    match result {
        Ok(ResultState::Unpublished) => "공개된 안정 릴리스 없음".into(),
        Ok(ResultState::Current) => format!("v{VERSION} 최신 버전"),
        Ok(ResultState::Available(version)) => format!("v{version} 업데이트 가능"),
        Ok(ResultState::Installed(version)) => format!("v{version} 설치됨 · 다시 시작 대기"),
        Err(error) => format!("업데이트 실패 · {error}"),
    }
}

pub(super) struct Updates {
    worker: Option<Receiver<io::Result<ResultState>>>,
    due: Instant,
    pub(super) label: String,
    pub(super) automatic: bool,
}

impl Updates {
    pub(super) fn new() -> Self {
        let elapsed = json_file(&directory().join("last-check.json"))
            .and_then(|v| v.as_f64())
            .map_or(INTERVAL.as_secs_f64(), |at| now() - at);
        let delay = if elapsed < 0.0 {
            INITIAL_DELAY
        } else {
            INTERVAL
                .saturating_sub(Duration::from_secs_f64(elapsed.min(INTERVAL.as_secs_f64())))
                .max(INITIAL_DELAY)
        };
        Self {
            worker: None,
            due: Instant::now() + delay,
            label: format!("실행 중 v{VERSION}"),
            automatic: enabled(),
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn toggle(&mut self) -> io::Result<()> {
        fs::create_dir_all(config_dir())?;
        atomic(
            &setting(),
            if self.automatic { b"false" } else { b"true" },
            0o600,
        )?;
        self.automatic = !self.automatic;
        if self.automatic {
            self.due = self.due.max(Instant::now() + INITIAL_DELAY);
        }
        Ok(())
    }

    pub(super) fn start(&mut self, manual: bool) {
        if self.busy() {
            return;
        }
        let (send, receive) = mpsc::channel();
        self.worker = Some(receive);
        self.label = "새 버전 확인 중…".into();
        self.due = Instant::now() + INTERVAL;
        thread::spawn(move || {
            let dir = directory();
            let result = fs::create_dir_all(&dir)
                .and_then(|()| {
                    atomic(
                        &dir.join("last-check.json"),
                        now().to_string().as_bytes(),
                        0o600,
                    )
                })
                .and_then(|()| check(&dir, true, manual));
            let _ = send.send(result);
        });
    }

    pub(super) fn poll(&mut self) -> bool {
        if let Some(worker) = &self.worker {
            let result = match worker.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => {
                    Err(io::Error::other("업데이트를 확인하지 못했어요."))
                }
            };
            let installed = matches!(result, Ok(ResultState::Installed(_)));
            self.label = label(result);
            self.worker = None;
            return installed;
        }
        if self.automatic && Instant::now() >= self.due {
            self.start(false);
        }
        false
    }
}
