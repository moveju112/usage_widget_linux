#[cfg(target_os = "linux")]
use crate::install::{destination, installed_version};
use serde_json::Value;
#[cfg(target_os = "linux")]
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const REPO: &str = "moveju112/usage_widget_ver2";
// This tag was published before the project restarted its numbering at 0.1.0.
const LEGACY_TAG: &str = "v1.1.0";
const MAX_BINARY: u64 = 32 * 1024 * 1024;

pub fn version(text: &str) -> Option<[u64; 3]> {
    let mut numbers = [0; 3];
    let mut parts = text.split('.');
    for n in &mut numbers {
        let part = parts.next()?;
        if part.is_empty()
            || !part.bytes().all(|c| c.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

pub fn installed_order(number: &str) -> Option<[u64; 3]> {
    if LEGACY_TAG.strip_prefix('v') == Some(number) {
        Some([0, 0, 0])
    } else {
        version(number)
    }
}

pub(crate) fn curl_command() -> io::Result<Command> {
    #[cfg(target_os = "linux")]
    return Ok(Command::new("curl"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let mut command = Command::new(crate::windows::system_directory()?.join("curl.exe"));
        command.creation_flags(CREATE_NO_WINDOW);
        Ok(command)
    }
}

fn fetch(url: &str, file: &Path, limit: u64, asset: bool) -> io::Result<u16> {
    let mut curl = curl_command()?;
    curl.args([
        "-q",
        "--silent",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "8",
        "--max-time",
        if asset { "90" } else { "15" },
        "--max-filesize",
        &limit.to_string(),
        "--write-out",
        "%{http_code}",
    ]);
    if asset {
        curl.args(["--location", "--max-redirs", "5"]);
    } else {
        curl.args([
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            "X-GitHub-Api-Version: 2022-11-28",
        ]);
    }
    let out = curl
        .arg("--output")
        .arg(file)
        .arg(url)
        .stderr(Stdio::null())
        .output()
        .map_err(|_| io::Error::other("업데이트에 필요한 curl을 실행할 수 없어."))?;
    match out.status.code() {
        Some(0) => String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .map_err(|_| io::Error::other("GitHub 응답을 확인할 수 없어.")),
        Some(28) => Err(io::Error::other("GitHub 응답 시간이 초과됐어.")),
        _ => Err(io::Error::other("GitHub에서 다운로드할 수 없어.")),
    }
}

fn http_ok(code: u16) -> io::Result<()> {
    match code {
        200 => Ok(()),
        403 | 429 => Err(io::Error::other(format!(
            "GitHub 요청이 제한됐어 (HTTP {code})."
        ))),
        _ => Err(io::Error::other(format!("GitHub 요청 실패 (HTTP {code})."))),
    }
}

struct Release<'a> {
    number: &'a str,
    url: String,
    size: u64,
    sha: &'a str,
}

fn newer<'a>(data: &'a Value, installed: &str) -> io::Result<Option<Release<'a>>> {
    let bad_release = || io::Error::other("안정 릴리스 버전을 확인할 수 없어.");
    if data["draft"] != false || data["prerelease"] != false {
        return Err(bad_release());
    }
    let number = data["tag_name"]
        .as_str()
        .and_then(|s| s.strip_prefix('v'))
        .ok_or_else(bad_release)?;
    if version(number).ok_or_else(bad_release)?
        <= installed_order(installed).ok_or_else(bad_release)?
    {
        return Ok(None);
    }
    let name = asset_name();
    let asset = data["assets"]
        .as_array()
        .and_then(|assets| {
            assets
                .iter()
                .find(|a| a["name"] == name && a["state"] == "uploaded")
        })
        .ok_or_else(|| {
            io::Error::other(format!("이 릴리스에 {}용 파일이 없어.", env::consts::ARCH))
        })?;
    let url = format!("https://github.com/{REPO}/releases/download/v{number}/{name}");
    if asset["browser_download_url"] != url {
        return Err(io::Error::other("릴리스 파일 주소가 올바르지 않아."));
    }
    let size = asset["size"]
        .as_u64()
        .filter(|s| (1..=MAX_BINARY).contains(s))
        .ok_or_else(|| io::Error::other("릴리스 파일 크기가 올바르지 않아."))?;
    let sha = asset["digest"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| io::Error::other("릴리스에 SHA-256 검증값이 없어."))?;
    Ok(Some(Release {
        number,
        url,
        size,
        sha,
    }))
}

fn asset_name() -> String {
    #[cfg(windows)]
    return format!("ai-usage-tray-windows-{}.exe", env::consts::ARCH);
    #[cfg(target_os = "linux")]
    format!("ai-usage-tray-linux-{}", env::consts::ARCH)
}

pub enum Check {
    Unpublished,
    Current,
    Available(String),
    Downloaded(Package),
}

pub struct Package {
    stage: tempfile::TempDir,
    pub number: String,
    #[cfg(windows)]
    pub sha: String,
    #[cfg(windows)]
    pub size: u64,
}

impl Package {
    pub fn binary(&self) -> PathBuf {
        self.stage.path().join(executable_name())
    }
}

pub fn executable_name() -> &'static str {
    if cfg!(windows) {
        "ai-usage-tray.exe"
    } else {
        "ai-usage-tray"
    }
}

pub fn check(installed: &str, parent: &Path, download: impl FnOnce() -> bool) -> io::Result<Check> {
    check_with(installed, parent, download, fetch)
}

fn check_with(
    installed: &str,
    parent: &Path,
    download: impl FnOnce() -> bool,
    fetch: impl Fn(&str, &Path, u64, bool) -> io::Result<u16>,
) -> io::Result<Check> {
    let stage = tempfile::Builder::new()
        .prefix(".ai-usage-update-")
        .tempdir_in(parent)?;
    let index = stage.path().join("release.json");
    let code = fetch(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        &index,
        1024 * 1024,
        false,
    )?;
    if code == 404 {
        return Ok(Check::Unpublished);
    }
    http_ok(code)?;
    let data: Value = serde_json::from_reader(fs::File::open(index)?)
        .map_err(|_| io::Error::other("GitHub 릴리스 정보를 읽을 수 없어."))?;
    if data["tag_name"] == LEGACY_TAG {
        return Ok(Check::Unpublished);
    }
    let Some(release) = newer(&data, installed)? else {
        return Ok(Check::Current);
    };
    if !download() {
        return Ok(Check::Available(release.number.into()));
    }
    let package = Package {
        stage,
        number: release.number.into(),
        #[cfg(windows)]
        sha: release.sha.into(),
        #[cfg(windows)]
        size: release.size,
    };
    let candidate = package.binary();
    http_ok(fetch(&release.url, &candidate, release.size, true)?)?;
    verify(&candidate, release.size, release.sha)?;
    Ok(Check::Downloaded(package))
}

pub fn verify(candidate: &Path, size: u64, sha: &str) -> io::Result<()> {
    let file = fs::File::open(candidate)?;
    let mut hash = Sha256::new();
    if (1..=MAX_BINARY).contains(&size)
        && file.metadata()?.len() == size
        && io::copy(&mut file.take(size + 1), &mut hash)? == size
        && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(sha)
    {
        return Ok(());
    }
    Err(io::Error::other(
        "릴리스 파일 무결성 검증 실패. 설치를 중단했어.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::Cell;

    #[test]
    fn selects_this_platform_and_rejects_bad_downloads() {
        let work = tempfile::tempdir().unwrap();
        let name = asset_name();
        let url = format!("https://github.com/{REPO}/releases/download/v0.22.1/{name}");
        let body = b"verified executable";
        let digest = format!("sha256:{:x}", Sha256::digest(body));
        let release = json!({
            "tag_name":"v0.22.1", "draft":false, "prerelease":false, "assets":[
                {"name":"unrelated-platform", "state":"uploaded"},
                {"name":name, "state":"uploaded", "browser_download_url":url,
                    "size":body.len(), "digest":digest}
            ]
        });
        let attempts = Cell::new(0);
        let fetch = |address: &str, file: &Path, limit, asset| {
            if asset {
                assert_eq!(address, url);
                assert_eq!(limit, body.len() as u64);
                attempts.set(attempts.get() + 1);
                let corrupt = b"corrupted download!";
                fs::write(file, if attempts.get() == 1 { body } else { corrupt })?;
            } else {
                fs::write(file, serde_json::to_vec(&release)?)?;
            }
            Ok(200)
        };
        assert!(matches!(
            check_with("0.22.1", work.path(), || true, fetch).unwrap(),
            Check::Current
        ));
        assert!(matches!(
            check_with("0.22.0", work.path(), || false, fetch).unwrap(),
            Check::Available(_)
        ));
        assert_eq!(attempts.get(), 0);
        let package = match check_with("0.22.0", work.path(), || true, fetch).unwrap() {
            Check::Downloaded(package) => package,
            _ => panic!("new release was not downloaded"),
        };
        assert_eq!(fs::read(package.binary()).unwrap(), body);
        assert!(matches!(
            check_with("0.22.0", work.path(), || true, fetch),
            Err(error) if error.to_string().contains("무결성")
        ));
    }
}

#[cfg(target_os = "linux")]
fn report(state: &str, number: &str, as_json: bool) {
    if as_json {
        println!("{}", json!({"state":state,"version":number}));
    } else {
        match state {
            "unpublished" => println!("공개된 안정 릴리스가 없어."),
            "available" => println!("v{number} 업데이트 가능"),
            "installed" => println!("v{number} 설치 완료 · {}", crate::install::apply_hint()),
            _ => println!("v{number} 최신 버전"),
        }
    }
}

#[cfg(target_os = "linux")]
pub fn run(action: &str, as_json: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dest = destination();
    let installed = installed_version(&dest)?;
    // Stage alongside the installation, including on systems that mount /tmp noexec.
    let package = match check(&installed, dest.parent().unwrap(), || {
        action != "check-update"
    })? {
        Check::Downloaded(package) => package,
        Check::Unpublished => {
            report("unpublished", &installed, as_json);
            return Ok(());
        }
        Check::Current => {
            report("current", &installed, as_json);
            return Ok(());
        }
        Check::Available(number) => {
            report("available", &number, as_json);
            return Ok(());
        }
    };
    let candidate = package.binary();
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))?;
    let applied = Command::new(candidate)
        .args(["apply-update", &package.number])
        .output()?;
    let result = std::str::from_utf8(&applied.stdout)
        .ok()
        .and_then(|s| s.trim().split_once(' '));
    match result {
        Some(("installed", n)) if applied.status.success() && n == package.number => {
            report("installed", n, as_json)
        }
        Some(("current", n)) if applied.status.success() && version(n).is_some() => {
            report("current", n, as_json)
        }
        _ => {
            return Err(io::Error::other(
                "새 버전을 적용할 수 없어. 설치 상태와 릴리스 버전을 확인해줘.",
            ));
        }
    }
    Ok(())
}
