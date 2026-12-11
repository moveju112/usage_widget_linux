use super::*;
use std::process::Stdio;

pub(super) fn openssh(tool: &str) -> io::Result<Command> {
    #[cfg(unix)]
    return Ok(Command::new(tool));
    #[cfg(windows)]
    Ok(Command::new(
        crate::windows::system_directory()?.join(format!("OpenSSH/{tool}.exe")),
    ))
}

const REGISTER_COMMAND: &str = "ai-usage-tray hub-register || .local/share/gnome-shell/extensions/ai-usage-tray@local/ai-usage-tray hub-register";

fn ssh_config(host: &str, runner: bool, dir: &Path, cancel: &AtomicBool) -> io::Result<Value> {
    if !relay::valid_host(host) {
        return Err(io::Error::other(
            "SSH 계정과 주소를 입력해. 예: tray@hub.example.com",
        ));
    }
    let keys = dir.join("hub-keys");
    fs::create_dir_all(&keys)?;
    let dest = keys.join(hash(host));
    let key = dest.join("id_ed25519");
    if !dest.exists() {
        let stage = tempfile::tempdir_in(&keys)?;
        let generated = stage.path().join("id_ed25519");
        let mut command = openssh("ssh-keygen")?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let status = command
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(generated)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(io::Error::other("허브 연결용 SSH 키를 만들 수 없어."));
        }
        fs::rename(stage.path(), &dest)?;
    }
    let (host, key, public) = relay::ssh_settings(&[host.into(), key.into()], "SSH 키가 필요해.")?;
    let mut ssh = openssh("ssh")?;
    ssh.args([
        "-T",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oConnectTimeout=5",
        "--",
        &host,
        // A non-interactive SSH login skips profile files that add per-user PATH entries.
        REGISTER_COMMAND,
    ]);
    let device = hash(&public);
    let reply = request_json(
        ssh,
        json!({"version":1,"publicKey":public,"runner":runner}),
        cancel,
    );
    if reply["device"] != device {
        return Err(io::Error::other(
            "SSH 등록에 실패했어. 허브 로그인 키와 호스트 키를 확인하고, 허브에서 ai-usage-tray를 실행할 수 있는지 확인해.",
        ));
    }
    Ok(json!({"version":1,"transport":"ssh","host":host,"key":key,"device":device}))
}

pub fn setup(request: &Value, cancel: &AtomicBool) -> io::Result<Value> {
    let address = request["address"].as_str().ok_or_else(invalid)?.trim();
    let folder = schedule::config_dir();
    fs::create_dir_all(&folder)?;
    let _lock = relay::locked(&folder.join("hub-setup.lock"))?;
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(io::Error::other("허브 연결이 취소됐어."));
    }
    let config = match request["transport"].as_str() {
        Some("ssh") => ssh_config(address, request["runner"] == true, &folder, cancel)?,
        Some("https") => https::configure(
            address,
            request["code"].as_str().ok_or_else(invalid)?.trim(),
            &folder,
            cancel,
        )?,
        _ => return Err(invalid()),
    };
    let endpoint = Endpoint::from_config(&config).ok_or_else(invalid)?;
    let hello = json!({"version":1,"providers":{}});
    if endpoint.request(hello, cancel).is_none() {
        return Err(io::Error::other(
            "등록한 기기로 허브에 연결할 수 없어. 허브 설정을 확인해.",
        ));
    }
    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return Err(io::Error::other("허브 연결이 취소됐어."));
    }
    write(&config_file(), &config)?;
    Ok(json!({"version":1,"device":endpoint.device}))
}

pub fn register() -> io::Result<()> {
    let input = read_line(io::stdin().lock())?;
    let (device, line) = key_entry(&input)?;
    let dir = state_folder();
    fs::create_dir_all(&dir)?;
    let _lock = relay::locked(&dir.join("lock"))?;
    if input["runner"] == true && designated_runner(&dir)?.is_some_and(|runner| runner != device) {
        return Err(io::Error::other(
            "이미 다른 허브 예약 실행 기기가 지정돼 있어.",
        ));
    }
    let ssh = home().join(".ssh");
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        directory.mode(0o700);
    }
    let authorized = ssh.join("authorized_keys");
    #[cfg(windows)]
    let authorized = if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        let path = env_path("ProgramData")
            .ok_or_else(invalid)?
            .join("ssh/administrators_authorized_keys");
        if !path.is_file() {
            return Err(io::Error::other("관리자용 authorized_keys를 먼저 설정해."));
        }
        path
    } else {
        authorized
    };
    directory.create(authorized.parent().ok_or_else(invalid)?)?;
    if authorized.is_symlink() {
        return Err(invalid());
    }
    let mut options = fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&authorized)?;
    file.lock()?;
    let mut current = Vec::new();
    (&file).take(1024 * 1024 + 1).read_to_end(&mut current)?;
    if current.len() > 1024 * 1024 {
        return Err(invalid());
    }
    if !current
        .split(|b| *b == b'\n')
        .any(|row| row.strip_suffix(b"\r").unwrap_or(row) == line.as_bytes())
    {
        let prefix = if current.is_empty() || current.ends_with(b"\n") {
            ""
        } else {
            "\n"
        };
        file.write_all(format!("{prefix}{line}\n").as_bytes())?;
        file.sync_all()?;
    }
    // The first device keeps scheduled calls running until the user moves the role.
    if input["runner"] == true || designated_runner(&dir)?.is_none() {
        claim_runner(&dir, &device)?;
    }
    crate::publish(&json!({"version":1,"device":device}))
}
