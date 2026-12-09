use super::*;
use crate::windows::{startup, system_directory, updates};
use std::{
    ffi::OsString,
    os::windows::process::CommandExt,
    time::{Duration, Instant},
};
use windows_sys::{Win32::System::Threading::CREATE_NO_WINDOW, w};

const ENTRY: *const u16 = w!("AI Usage Tray Sender");
const MARK: &str = ".ai-usage-tray-sender";
const OWNER: &[u8] = b"ai-usage-tray-sender";

fn owned(dir: &Path) -> io::Result<()> {
    if dir.is_symlink() || fs::read(dir.join(MARK)).ok().as_deref() != Some(OWNER) {
        return Err(io::Error::other("송신기 설치 경로에 다른 파일이 있어."));
    }
    Ok(())
}

pub fn install(paths: &Paths, args: &[OsString]) -> io::Result<()> {
    let (config, hints, pair) = sender_settings(paths, args)?;
    if !system_directory()?.join("OpenSSH/ssh.exe").is_file() {
        return Err(io::Error::other("Windows OpenSSH 클라이언트를 설치해줘."));
    }
    let launcher = updates::launcher()?;
    let command = startup::entry_command(launcher.as_os_str(), " sender-worker");
    let dir = sender_dir();
    let parent = windows_data();
    fs::create_dir_all(&parent)?;
    let _install = locked(&parent.join("sender-install.lock"))?;
    if startup::entry(ENTRY)?.is_some_and(|previous| previous != command) {
        return Err(io::Error::other(
            "다른 경로의 송신기가 이미 시작 프로그램에 등록돼 있어.",
        ));
    }
    match fs::create_dir(&dir) {
        Ok(()) => atomic(&dir.join(MARK), OWNER, 0o600)?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => owned(&dir)?,
        Err(error) => return Err(error),
    }
    let config_file = dir.join("sender.json");
    let hints_file = dir.join("cli-paths.json");
    if json_file(&config_file).is_some_and(|old| old != config)
        || json_file(&hints_file).is_some_and(|old| old != hints)
    {
        return Err(io::Error::other(
            "송신 설정을 바꾸려면 먼저 sender-uninstall을 실행해줘.",
        ));
    }
    atomic(&hints_file, &serde_json::to_vec(&hints)?, 0o600)?;
    atomic(&config_file, &serde_json::to_vec(&config)?, 0o600)?;
    atomic(
        &dir.join("startup.json"),
        &serde_json::to_vec(&command)?,
        0o600,
    )?;
    startup::set_entry(ENTRY, Some(&command))?;
    Command::new(launcher)
        .arg("sender-worker")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    println!("{pair}");
    Ok(())
}

pub fn uninstall() -> io::Result<()> {
    let dir = sender_dir();
    if !dir.try_exists()? {
        return Ok(());
    }
    let _install = locked(&windows_data().join("sender-install.lock"))?;
    owned(&dir)?;
    let registered = startup::entry(ENTRY)?;
    let stored: Option<Vec<u16>> =
        json_file(&dir.join("startup.json")).and_then(|value| serde_json::from_value(value).ok());
    if registered.is_some() && registered == stored {
        startup::set_entry(ENTRY, None)?;
    }
    remove_file(&dir.join("sender.json"))?;
    let _worker = locked(&dir.join("worker.lock"))?;
    let _sending = locked(&dir.join("send.lock"))?;
    let _queue = locked(&dir.join("queue.lock"))?;
    for name in [
        "startup.json",
        "cli-paths.json",
        "pending.json",
        "sent.json",
        "identity.json",
    ] {
        remove_file(&dir.join(name))?;
    }
    Ok(())
}

pub fn worker() -> io::Result<()> {
    let dir = sender_dir();
    if !dir.join("sender.json").is_file() {
        return Ok(());
    }
    let worker = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(dir.join("worker.lock"))?;
    match worker.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(error)) => return Err(error),
    }
    let mut retry = Instant::now();
    while dir.join("sender.json").is_file() {
        if Instant::now() >= retry && dir.join("pending.json").is_file() && flush().is_err() {
            retry = Instant::now() + Duration::from_secs(5 * 60);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Ok(())
}

pub fn receiver_key() -> io::Result<()> {
    let (tag, key) = pairing()?;
    let exe = updates::launcher()?;
    let path = exe
        .to_str()
        .filter(|path| {
            exe.is_absolute()
                && !path
                    .chars()
                    .any(|c| c.is_control() || r#""%!&|<>^"#.contains(c))
        })
        .ok_or_else(invalid)?;
    // The default Windows OpenSSH shell is cmd.exe. The inner quotes preserve spaces;
    // the outer quotes are consumed by cmd /c before the program is started.
    let command = format!("\"\"{path}\" receive {tag}\"");
    let escaped = command.replace('"', "\\\"");
    println!("restrict,command=\"{escaped}\" {key} ai-usage-tray-sender");
    Ok(())
}
