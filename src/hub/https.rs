use super::*;
use axum::{
    Json, Router,
    extract::DefaultBodyLimit,
    http::{StatusCode, Uri},
    routing::post as route_post,
};

const INVITE_LIFETIME: f64 = 15.0 * 60.0;

pub(super) fn origin(address: &str) -> Option<String> {
    let uri: Uri = address.parse().ok()?;
    let authority = uri.authority()?;
    if uri.scheme_str() != Some("https")
        || uri.path_and_query()?.as_str() != "/"
        || address.contains('#')
        || authority.as_str().contains('@')
        || authority.host().is_empty()
    {
        return None;
    }
    Some(format!("https://{authority}"))
}

pub(super) fn post(url: &str, path: &str, data: Value, cancel: &AtomicBool) -> io::Result<Value> {
    let mut cmd = crate::update::curl_command()?;
    cmd.args([
        "-q",
        "--silent",
        "--fail",
        "--proto",
        "=https",
        "--connect-timeout",
        "5",
        "--max-time",
        "9",
        "--max-filesize",
        "32768",
        "--no-progress-meter",
        "--header",
        "Content-Type: application/json",
        "--data-binary",
        "@-",
        "--url",
    ])
    .arg(format!("{url}{path}"));
    let reply = request_json(cmd, data, cancel);
    if reply["version"] == 1 {
        Ok(reply)
    } else {
        Err(io::Error::other(
            "HTTPS 허브에 연결할 수 없어. 주소, 인증서, 초대 코드를 확인해.",
        ))
    }
}

fn random_secret() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("등록용 난수를 만들 수 없어."))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn configure(
    address: &str,
    code: &str,
    folder: &Path,
    cancel: &AtomicBool,
) -> io::Result<Value> {
    let url = origin(address)
        .ok_or_else(|| io::Error::other("https://로 시작하는 허브 주소를 입력해."))?;
    if !relay::valid_tag(code) {
        return Err(io::Error::other("허브에서 발급한 초대 코드를 입력해."));
    }
    let secret = local_key(folder)?;
    let credential = hash(&format!("ai-usage-tray/https/v1\n{secret}\n{url}\n{code}"));
    let device = hash(&credential);
    let reply = post(
        &url,
        "/v1/pair",
        json!({"code":code,"credential":credential}),
        cancel,
    )?;
    if reply["device"] != device {
        return Err(invalid());
    }
    Ok(json!({"version":1,"transport":"https","url":url,"device":device,"credential":credential}))
}

// Keep the same device secret if the server consumes the invite before its reply arrives.
fn local_key(folder: &Path) -> io::Result<String> {
    let key = folder.join("hub-https-key");
    match schedule::read_optional(&key)? {
        Value::Null => {
            let secret = random_secret()?;
            write(&key, &json!({"key":secret}))?;
            Ok(secret)
        }
        value => account(&value["key"])
            .map(str::to_owned)
            .ok_or_else(invalid),
    }
}

fn registry(dir: &Path) -> io::Result<Value> {
    match schedule::read_optional(&dir.join("https.json"))? {
        Value::Null => Ok(json!({"invites":{},"devices":{}})),
        value if value["invites"].is_object() && value["devices"].is_object() => Ok(value),
        _ => Err(invalid()),
    }
}

pub(super) fn runner(dir: &Path) -> io::Result<Option<String>> {
    Ok(account(&registry(dir)?["runner"]).map(str::to_owned))
}

pub(super) fn clear_runner(dir: &Path) -> io::Result<()> {
    let mut state = registry(dir)?;
    if state.as_object_mut().unwrap().remove("runner").is_some() {
        write(&dir.join("https.json"), &state)?;
    }
    Ok(())
}

fn hub_lock(dir: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(dir)?;
    relay::locked(&dir.join("lock"))
}

pub fn invite(runner: bool) -> io::Result<()> {
    let dir = state_folder();
    let _lock = hub_lock(&dir)?;
    let mut state = registry(&dir)?;
    let invites = state["invites"].as_object_mut().unwrap();
    invites.retain(|_, entry| {
        entry["expires"]
            .as_f64()
            .is_some_and(|expires| expires > now())
    });
    let code = random_secret()?;
    invites.insert(
        hash(&code),
        json!({"expires":now()+INVITE_LIFETIME,"runner":runner}),
    );
    write(&dir.join("https.json"), &state)?;
    println!("{code}");
    Ok(())
}

pub fn revoke(device: &str) -> io::Result<()> {
    if !relay::valid_tag(device) {
        return Err(invalid());
    }
    let dir = state_folder();
    let _lock = hub_lock(&dir)?;
    let path = dir.join("https.json");
    let mut state = registry(&dir)?;
    state["devices"].as_object_mut().unwrap().remove(device);
    if state["runner"] == device {
        state.as_object_mut().unwrap().remove("runner");
    }
    write(&path, &state)
}

fn handle(dir: &Path, request: &Value, pair: bool) -> Result<Value, StatusCode> {
    let credential = account(&request["credential"]).ok_or(StatusCode::UNAUTHORIZED)?;
    let device = hash(credential);
    let internal = |_| StatusCode::INTERNAL_SERVER_ERROR;
    let _lock = hub_lock(dir).map_err(internal)?;
    let mut state = registry(dir).map_err(internal)?;
    let registered = state["devices"][&device] == true;
    if !pair {
        if !registered {
            return Err(StatusCode::UNAUTHORIZED);
        }
        return exchange_locked(&device, dir, &request["usage"])
            .map_err(|_| StatusCode::BAD_REQUEST);
    }
    let code = account(&request["code"]).ok_or(StatusCode::UNAUTHORIZED)?;
    let digest = hash(code);
    let invite = &state["invites"][&digest];
    match invite["device"].as_str() {
        Some(claimed) if claimed == device && registered => {
            return Ok(json!({"version":1,"device":device}));
        }
        None if invite["expires"]
            .as_f64()
            .is_some_and(|expires| expires > now()) => {}
        _ => return Err(StatusCode::UNAUTHORIZED),
    }
    if invite["runner"] == true {
        if designated_runner(dir)
            .map_err(internal)?
            .is_some_and(|runner| runner != device)
        {
            return Err(StatusCode::CONFLICT);
        }
        state["runner"] = device.clone().into();
    } else if designated_runner(dir).map_err(internal)?.is_none() {
        // The first device keeps scheduled calls running until the user moves the role.
        state["runner"] = device.clone().into();
    }
    state["devices"][&device] = true.into();
    state["invites"][&digest]["device"] = device.clone().into();
    write(&dir.join("https.json"), &state).map_err(internal)?;
    Ok(json!({"version":1,"device":device}))
}

pub fn listen(port: u16) -> io::Result<()> {
    let dir = state_folder();
    let pair_dir = dir.clone();
    let app = Router::new()
        .route(
            "/v1/pair",
            route_post(move |Json(request): Json<Value>| async move {
                handle(&pair_dir, &request, true).map(Json)
            }),
        )
        .route(
            "/v1/exchange",
            route_post(move |Json(request): Json<Value>| async move {
                handle(&dir, &request, false).map(Json)
            }),
        )
        .layer(DefaultBodyLimit::max(MAX_PACKET as usize));
    tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()?
        .block_on(async {
            let listener =
                tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).await?;
            axum::serve(listener, app).await
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_https_origins() {
        assert_eq!(
            origin("https://hub.example.com"),
            Some("https://hub.example.com".into())
        );
        assert_eq!(
            origin("https://hub.example.com:8443/"),
            Some("https://hub.example.com:8443".into())
        );
        for invalid in [
            "http://hub.example.com",
            "https://user@hub.example.com",
            "https://hub.example.com/other",
            "https://hub.example.com/?q=1",
            "https://hub.example.com/#fragment",
        ] {
            assert!(origin(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn retry_loads_the_same_device_key() {
        let storage = tempfile::tempdir().unwrap();
        assert!(local_key(storage.path()).unwrap() == local_key(storage.path()).unwrap());
    }

    #[test]
    fn invite_can_be_retried_only_by_the_registered_device_and_shares_the_ssh_state() {
        let storage = tempfile::tempdir().unwrap();
        let dir = storage.path();
        let code = random_secret().unwrap();
        let credential = random_secret().unwrap();
        let device = hash(&credential);
        let digest = hash(&code);
        let expired = random_secret().unwrap();
        let expired_digest = hash(&expired);
        write(
            &dir.join("https.json"),
            &json!({"invites": {
            digest: {"expires":now()+60.0,"runner":true},
            expired_digest: {"expires":now()-60.0},
        }, "devices":{}}),
        )
        .unwrap();
        let upload = json!({"credential":credential,"usage":{"version":1,"providers":{}}});
        assert_eq!(handle(dir, &upload, false), Err(StatusCode::UNAUTHORIZED));
        assert_eq!(
            handle(dir, &json!({"code":expired,"credential":credential}), true),
            Err(StatusCode::UNAUTHORIZED)
        );
        let join = json!({"code":code,"credential":credential});
        assert!(handle(dir, &join, true).is_ok());
        assert!(handle(dir, &join, true).is_ok());
        assert_eq!(
            handle(
                dir,
                &json!({"code":code,"credential":random_secret().unwrap()}),
                true
            ),
            Err(StatusCode::UNAUTHORIZED)
        );
        let reply = handle(dir, &upload, false).unwrap();
        assert_eq!(reply["runner"], true);
        let ssh_device = hash("ssh fixture device");
        assert!(claim_runner(dir, &ssh_device).is_err());
        let sample = json!({"version":1,"providers":{"claude":{"account":hash("fixture account"),"usage":{
            "received":now(),"windows":[{"minutes":300,"percent":21}]
        }}}});
        exchange_locked(&ssh_device, dir, &sample).unwrap();
        assert_eq!(
            handle(dir, &upload, false).unwrap()["providers"]["claude"]["usage"]["windows"][0]["percent"],
            21
        );
        let saved = fs::read_to_string(dir.join("https.json")).unwrap();
        assert!(!saved.contains(&credential) && !saved.contains(&code));
        assert_eq!(designated_runner(dir).unwrap(), Some(device));
    }
}
