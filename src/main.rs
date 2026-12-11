#![cfg_attr(windows, windows_subsystem = "windows")]

mod claude;
mod cli;
mod codex;
mod common;
mod hub;
#[cfg(target_os = "linux")]
mod install;
mod monitor;
mod relay;
mod schedule;
mod update;
#[cfg(windows)]
mod windows;

use common::*;
use monitor::{Event, TIMEOUT};
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, Read, Write},
    path::Path,
    sync::{Arc, atomic::AtomicBool, mpsc},
    thread,
};

fn publish(state: &Value) -> io::Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, state)?;
    out.write_all(b"\n")?;
    out.flush()
}
fn serve(paths: Paths) -> io::Result<()> {
    let (tx, rx) = mpsc::channel();
    let input = tx.clone();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            match line.trim() {
                "refresh" if input.send(Event::Refresh).is_err() => return,
                "restart" => {
                    let _ = input.send(Event::Restart(None));
                    return;
                }
                _ => (),
            }
        }
        let _ = input.send(Event::Closed);
    });
    monitor::watch(Arc::new(paths), tx, rx, publish)
}

fn run() -> io::Result<()> {
    let action = env::args().nth(1).unwrap_or_default();
    let paths = Paths::load();
    match action.as_str() {
        #[cfg(windows)]
        "" | "start" => windows::run(paths),
        "sender-install" => relay::install(&paths, &env::args_os().skip(2).collect::<Vec<_>>()),
        "sender-uninstall" => relay::uninstall(),
        "sender-flush" => relay::flush(),
        #[cfg(windows)]
        "sender-worker" => relay::worker(),
        "receiver-key" => relay::receiver_key(),
        "hub-connect" => hub::connect(&env::args_os().skip(2).collect::<Vec<_>>()),
        "hub-disconnect" => hub::disconnect(),
        "hub-key" => match env::args().skip(2).collect::<Vec<_>>().as_slice() {
            [] => hub::key(false),
            [option] if option == "--runner" => hub::key(true),
            _ => Err(io::Error::other(
                "사용법: hub-key [--runner] < pairing.json",
            )),
        },
        "hub-exchange" => {
            let mut args = env::args();
            let device = args.nth(2).unwrap_or_default();
            let dir = args.next().unwrap_or_default();
            publish(&hub::receive(&device, Path::new(&dir))?)
        }
        "hub-watch" => {
            if hub::Client::load().and_then(|hub| hub.endpoint).is_none() {
                return Err(io::Error::other("hub-connect로 허브를 먼저 설정해줘."));
            }
            let (tx, rx) = mpsc::channel();
            monitor::watch(Arc::new(paths), tx, rx, |_| Ok(()))
        }
        "hub-sync" => {
            let mut hub = hub::Client::load()
                .ok_or_else(|| io::Error::other("hub-connect로 허브를 먼저 설정해줘."))?;
            let stop = AtomicBool::new(false);
            let mut claude = claude::Reader::default();
            let (codex, codex_account) = codex::read_for_hub(&paths, &stop, TIMEOUT);
            let state = json!({"claude":claude.read(&paths),"codex":codex});
            let samples = hub::Samples::new(&state, claude.hub_account(), codex_account.as_deref());
            let reply = hub
                .endpoint
                .as_ref()
                .and_then(|endpoint| endpoint.exchange(&samples, &stop));
            hub.update(reply);
            publish(&hub.present(&state, &samples))
        }
        "receive" => relay::receive(&paths, &env::args().nth(2).unwrap_or_default()),
        "sender" => capture(&env::args().nth(2).unwrap_or_default(), |raw, at| {
            relay::enqueue(&paths, raw, at)
        }),
        "capture" | "forward" => capture(&action, |raw, at| claude::capture(&paths, raw, at)),
        "once" => publish(
            &json!({"claude":claude::Reader::default().read(&paths),"codex":codex::read(&paths,&AtomicBool::new(false),TIMEOUT)}),
        ),
        "serve" => serve(paths),
        "--version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        #[cfg(target_os = "linux")]
        "check-update" | "update" => {
            update::run(&action, env::args().nth(2).as_deref() == Some("--json"))
        }
        #[cfg(windows)]
        "check-update" | "update" => {
            windows::updates::command(&action, env::args().nth(2).as_deref() == Some("--json"))
        }
        #[cfg(target_os = "linux")]
        "apply-update" => install::apply_update(&env::args().nth(2).unwrap_or_default()),
        #[cfg(target_os = "linux")]
        "install" | "start" | "uninstall" => install::run(&action),
        #[cfg(target_os = "linux")]
        _ => Err(io::Error::other(
            "사용법: ai-usage-tray install | start | uninstall | check-update | update | once | serve | capture | forward | sender-install SSH_HOST KEY | sender-uninstall | receiver-key | hub-connect SSH_HOST KEY | hub-key [--runner] | hub-sync | hub-watch | hub-disconnect",
        )),
        #[cfg(windows)]
        _ => Err(io::Error::other(
            "사용법: ai-usage-tray-windows.exe [start | check-update | update | once | serve | capture | forward | sender-install SSH_HOST KEY | sender-uninstall | receiver-key | hub-connect SSH_HOST KEY | hub-key [--runner] | hub-sync | hub-watch | hub-disconnect | --version]",
        )),
    }
}

fn capture(mode: &str, write: impl FnOnce(&[u8], f64) -> io::Result<()>) -> io::Result<()> {
    if !matches!(mode, "capture" | "forward") {
        return Err(io::Error::other(
            "sender capture 또는 sender forward가 필요해.",
        ));
    }
    let at = now();
    let mut raw = Vec::new();
    io::stdin().read_to_end(&mut raw)?;
    let _ = write(&raw, at);
    if mode == "forward" {
        io::stdout().write_all(&raw)?;
    }
    Ok(())
}

fn main() {
    #[cfg(target_os = "linux")]
    unsafe {
        libc::umask(0o077);
    }
    if let Err(err) = run() {
        eprintln!("{err}");
        std::process::exit(1)
    }
}
