use crate::{
    claude, codex,
    common::*,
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
    Codex(Value),
}

pub fn watch(
    paths: Arc<Paths>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    mut publish: impl FnMut(&Value) -> io::Result<()>,
) -> io::Result<()> {
    let mut reader = claude::Reader::default();
    let mut state = json!({"version":env!("CARGO_PKG_VERSION"),"gracefulRestart":true,"claude":reader.read(&paths),"codex":empty("app-server","loading"),"notice":"","schedule":{"status":"off"},"claudeSchedule":{"status":"off"}});
    publish(&state)?;
    let cancel = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(RwLock::new(()));
    let schedulers = Provider::ALL.map(|provider| {
        let (input, updates) = mpsc::channel();
        let (paths, cancel, calls, output) =
            (paths.clone(), cancel.clone(), calls.clone(), tx.clone());
        let worker = thread::spawn(move || {
            schedule::watch(provider, paths, cancel, calls, updates, |update| {
                let _ = output.send(Event::Schedule(provider, update));
            })
        });
        (input, worker)
    });
    let [_, (codex_schedule, _)] = &schedulers;
    let mut job = None;
    let mut next_query = Instant::now();
    let mut next_local = next_query + Duration::from_secs(2);
    let mut restarting = None;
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
                let _ = output.send(Event::Codex(codex::read(&path, &stop, TIMEOUT)));
            }));
        }
        let next = if job.is_some() {
            next_local
        } else {
            next_query.min(next_local)
        };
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
            Ok(Event::Codex(mut value)) => {
                if let Some(handle) = job.take() {
                    let _ = handle.join();
                }
                if value["status"] == "ok" {
                    let _ = codex_schedule.send(value.clone());
                }
                if value["received"].is_null() {
                    value["received"] = state["codex"]["received"].clone();
                }
                state["codex"] = value;
                changed = true;
            }
            Ok(Event::Refresh) if job.is_none() => next_query = Instant::now(),
            _ => {}
        }
        if manual || Instant::now() >= next_local {
            let value = reader.read(&paths);
            if value != state["claude"] {
                state["claude"] = value;
                state["notice"] = "".into();
                changed = true;
            } else if manual {
                state["notice"] = "다음 Claude Code 응답 대기".into();
            }
            next_local = Instant::now() + Duration::from_secs(2);
        }
        if (changed || manual)
            && let Err(err) = publish(&state)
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
    if let Some(Some(ready)) = restarting {
        let _ = ready.send(());
    }
    result
}
