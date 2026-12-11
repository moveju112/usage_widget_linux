use crate::{
    claude, codex,
    common::*,
    hub,
    schedule::{self, Provider},
};
use serde_json::{Value, json};
use std::{
    io,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const TIMEOUT: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_secs(120);
pub enum Event {
    Refresh,
    Closed,
    Restart(Option<mpsc::Sender<()>>),
    Schedule(Provider, schedule::Update),
    Codex(Value, Option<String>),
    Hub(Option<Value>),
}

pub fn watch(
    paths: Arc<Paths>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    mut publish: impl FnMut(&Value) -> io::Result<()>,
) -> io::Result<()> {
    let mut client = hub::Client::load();
    let paired = client.is_some();
    let mut reader = claude::Reader::default();
    let mut state = json!({"version":env!("CARGO_PKG_VERSION"),"gracefulRestart":true,"claude":reader.read(&paths),"codex":empty("app-server","loading"),"notice":"","schedule":{"status":"off"},"claudeSchedule":{"status":"off"}});
    let mut codex_account = None;
    let mut samples = hub::Samples::new(&state, reader.hub_account(), None);
    let mut display = client
        .as_ref()
        .map_or_else(|| state.clone(), |hub| hub.present(&state, &samples));
    publish(&display)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(RwLock::new(()));
    let permits = Arc::new(RwLock::new([None, None]));
    let schedulers = std::array::from_fn::<_, 2, _>(|index| {
        let provider = Provider::ALL[index];
        let (input, updates) = mpsc::channel();
        let (paths, cancel, calls, output) =
            (paths.clone(), cancel.clone(), calls.clone(), tx.clone());
        let permit = if paired {
            schedule::Permit::Hub(permits.clone(), index)
        } else {
            schedule::Permit::Local
        };
        let worker = thread::spawn(move || {
            schedule::watch(provider, paths, cancel, calls, permit, updates, |update| {
                let _ = output.send(Event::Schedule(provider, update));
            })
        });
        (input, worker)
    });
    let [_, (codex_schedule, _)] = &schedulers;
    let mut job = None;
    let mut hub_job = None;
    let mut next_query = Instant::now();
    let mut next_hub = next_query;
    let mut next_local = next_query + Duration::from_secs(2);
    let mut restarting = None;
    let mut weekly = None;
    let result = loop {
        if restarting.is_some()
            && let Ok(_idle) = calls.try_write()
        {
            cancel.store(true, Ordering::Relaxed);
            break Ok(());
        }
        if job.is_none() && Instant::now() >= next_query {
            next_query = Instant::now() + INTERVAL;
            let (path, stop, output) = (paths.clone(), cancel.clone(), tx.clone());
            job = Some(thread::spawn(move || {
                let (usage, account) = if paired {
                    codex::read_for_hub(&path, &stop, TIMEOUT)
                } else {
                    (codex::read(&path, &stop, TIMEOUT), None)
                };
                let _ = output.send(Event::Codex(usage, account));
            }));
        }
        let endpoint = client.as_ref().and_then(|hub| hub.endpoint.as_ref());
        if hub_job.is_none()
            && Instant::now() >= next_hub
            && let Some(endpoint) = endpoint.cloned()
        {
            next_hub = Instant::now() + hub::INTERVAL;
            let (sample, stop, output) = (samples.clone(), cancel.clone(), tx.clone());
            hub_job = Some(thread::spawn(move || {
                let _ = output.send(Event::Hub(endpoint.exchange(&sample, &stop)));
            }));
        }
        let mut next = if job.is_some() {
            next_local
        } else {
            next_query.min(next_local)
        };
        if hub_job.is_none() && endpoint.is_some() {
            next = next.min(next_hub);
        }
        let next = if restarting.is_some() {
            next.min(Instant::now() + Duration::from_millis(100))
        } else {
            next
        };
        let event = rx.recv_timeout(next.saturating_duration_since(Instant::now()));
        let manual = matches!(event, Ok(Event::Refresh));
        let mut changed = false;
        match event {
            Ok(Event::Closed) | Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
            Ok(Event::Restart(ready)) => restarting = Some(ready),
            Ok(Event::Schedule(provider, schedule::Update::Schedule(value))) => {
                changed = state[provider.state_key()] != value;
                state[provider.state_key()] = value;
            }
            Ok(Event::Schedule(_, schedule::Update::WeeklyRunning)) => {
                state["codexWeeklyWakeRunning"] = true.into();
                changed = true;
            }
            Ok(Event::Schedule(_, schedule::Update::WeeklyFinished(success))) => {
                state["codexWeeklyWakeRunning"] = false.into();
                if success {
                    next_query = Instant::now();
                }
                changed = true;
            }
            Ok(Event::Codex(mut value, account)) => {
                if let Some(handle) = job.take() {
                    let _ = handle.join();
                }
                if paired {
                    if account != codex_account
                        || next_hub > Instant::now() + Duration::from_secs(5)
                    {
                        next_hub = Instant::now();
                    }
                    codex_account = account;
                } else if value["status"] == "ok" {
                    let _ = codex_schedule.send(value.clone());
                }
                if value["received"].is_null() {
                    value["received"] = state["codex"]["received"].clone();
                }
                state["codex"] = value;
                changed = true;
            }
            Ok(Event::Hub(reply)) => {
                if let Some(handle) = hub_job.take() {
                    let _ = handle.join();
                }
                if let Some(hub) = &mut client {
                    hub.update(reply);
                    changed = true;
                }
            }
            Ok(Event::Refresh) if job.is_none() => next_query = Instant::now(),
            _ => {}
        }
        if manual || Instant::now() >= next_local {
            let previous = reader.hub_account().map(str::to_owned);
            let value = reader.read(&paths);
            if value != state["claude"] || previous.as_deref() != reader.hub_account() {
                state["claude"] = value;
                state["notice"] = "".into();
                changed = true;
            } else if manual {
                state["notice"] = "다음 Claude Code 응답 대기".into();
            }
            next_local = Instant::now() + Duration::from_secs(2);
        }
        if manual {
            next_hub = Instant::now();
        }
        if let Some(hub) = &client {
            if changed || manual {
                samples = hub::Samples::new(&state, reader.hub_account(), codex_account.as_deref());
                display = hub.present(&state, &samples);
            }
            let active = std::array::from_fn(|index| hub.runner_account(&samples, index));
            let observe = active[1].is_some();
            *permits.write().unwrap() = active;
            if observe {
                if weekly.as_ref() != Some(&display["codex"]) {
                    let _ = codex_schedule.send(display["codex"].clone());
                    weekly = Some(display["codex"].clone());
                }
            } else {
                weekly = None;
            }
        }
        if (changed || manual)
            && let Err(err) = publish(if paired { &display } else { &state })
        {
            break Err(err);
        }
    };
    cancel.store(true, Ordering::Relaxed);
    for (stop, worker) in schedulers {
        drop(stop);
        let _ = worker.join();
    }
    if let Some(handle) = job {
        let _ = handle.join();
    }
    if let Some(handle) = hub_job {
        let _ = handle.join();
    }
    if let Some(Some(ready)) = restarting {
        let _ = ready.send(());
    }
    result
}
