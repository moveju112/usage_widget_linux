mod panel;
mod preferences;
pub(crate) mod startup;
pub(crate) mod updates;
mod view;

use crate::{
    common::{Paths, atomic, json_file, now},
    monitor::{self, Event},
    schedule::{Provider, config_dir, weekly},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    ffi::OsString,
    fs, io,
    os::windows::{
        ffi::OsStringExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{null, null_mut},
    sync::{Arc, mpsc},
    thread,
};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::Gdi::*,
        System::{
            LibraryLoader::GetModuleHandleW, SystemInformation::GetSystemDirectoryW,
            Threading::CreateMutexW,
        },
        UI::{HiDpi::*, Shell::*, WindowsAndMessaging::*},
    },
    w,
};

const TITLE: *const u16 = w!("AI Usage Tray");
const CLASS: *const u16 = w!("AIUsageTrayWidget");
const TRAY_MESSAGE: u32 = WM_APP + 1;
const POPUP_SETTINGS: u32 = WM_APP + 3;
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const ACTION_WIDGET: u32 = 2;
const ACTION_STARTUP: u32 = 3;
const ACTION_WEEKLY: u32 = 4;
const ACTION_QUIT: u32 = 5;
const ACTION_AUTO_UPDATE: u32 = 6;
const ACTION_UPDATE: u32 = 7;
const ACTION_RESTART: u32 = 8;
const ACTION_CLAUDE_SCHEDULE: u32 = 9;
const ACTION_CODEX_SCHEDULE: u32 = 10;
const ACTION_EVENT_PATH: u32 = 11;
const ACTION_POSITION: u32 = 12;
const ACTION_PANEL: u32 = 14;
const ACTION_LAYOUT: u32 = 17;
const LAST_DISPLAY_ACTION: u32 = ACTION_LAYOUT + 4;
const ACTION_HUB_SSH: u32 = 22;
const ACTION_HUB_HTTPS: u32 = 23;
const ACTION_HUB_RUNNER: u32 = 24;
const ACTION_HUB_DISCONNECT: u32 = 25;

struct App {
    input: mpsc::Sender<Event>,
    snapshots: mpsc::Receiver<Value>,
    state: Value,
    taskbar_created: u32,
    widget: bool,
    popup: Option<panel::popup::Popup>,
    panel: Option<panel::Panel>,
    tray_registered: bool,
    updates: updates::Updates,
    restart: bool,
    restart_ready: Option<mpsc::Receiver<()>>,
    editing: bool,
    display: view::Display,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub(crate) fn system_directory() -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(OsString::from_wide(&buffer[..len]).into())
}

fn widget_setting() -> std::path::PathBuf {
    config_dir().join("taskbar-widget.json")
}

fn report(window: HWND, text: &str) {
    unsafe { MessageBoxW(window, wide(text).as_ptr(), TITLE, MB_OK | MB_ICONERROR) };
}

fn tray_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    };
    let tip = wide("AI Usage Tray");
    data.szTip[..tip.len()].copy_from_slice(&tip);
    data
}

fn register_tray(window: HWND) -> bool {
    let mut data = tray_data(window);
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
    data.uCallbackMessage = TRAY_MESSAGE;
    data.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        return false;
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) };
    true
}

fn rect(window: HWND) -> Option<RECT> {
    let mut rect = RECT::default();
    (!window.is_null() && unsafe { GetWindowRect(window, &mut rect) } != 0).then_some(rect)
}

fn scale(window: HWND, value: i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(window) };
    value * if dpi == 0 { 96 } else { dpi as i32 } / 96
}

fn taskbar_slot(window: HWND, app: &App) -> Option<(HWND, RECT)> {
    let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), null()) };
    let bounds = rect(bar)?;
    let notify = rect(unsafe { FindWindowExW(bar, null_mut(), w!("TrayNotifyWnd"), null()) })?;
    let monitor = unsafe { MonitorFromWindow(bar, MONITOR_DEFAULTTONULL) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let mut status = 0;
    if unsafe { SHQueryUserNotificationState(&mut status) } >= 0
        && matches!(
            status,
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE
        )
    {
        return None;
    }
    let bar_height = bounds.bottom - bounds.top;
    if bar_height < scale(bar, 22)
        || bounds.top < info.rcMonitor.top
        || bounds.bottom > info.rcMonitor.bottom
        || bounds.right - bounds.left < bar_height
    {
        return None;
    }
    let height = bar_height.min(scale(bar, 44));
    let dpi = unsafe { GetDpiForWindow(bar) };
    let now = now();
    let services = ["claude", "codex"].map(|key| view::PanelService::new(&app.state[key], now));
    let width = app.panel.as_ref()?.update(
        window,
        services,
        app.display.panel,
        if dpi == 0 { 96 } else { dpi },
        height,
    )?;
    let right = notify.left - scale(bar, 8);
    let left = if app.display.left {
        bounds.left + scale(bar, 54)
    } else {
        right - width
    };
    let top = bounds.top + (bar_height - height) / 2;
    if left < bounds.left || left + width > right {
        return None;
    }
    Some((
        bar,
        RECT {
            left,
            top,
            right: left + width,
            bottom: top + height,
        },
    ))
}

fn position_widget(window: HWND, app: &App) {
    let Some((bar, slot)) = app.widget.then(|| taskbar_slot(window, app)).flatten() else {
        if unsafe { IsWindowVisible(window) } != 0 {
            unsafe { ShowWindow(window, SW_HIDE) };
        }
        return;
    };
    let in_place = rect(window).is_some_and(|r| {
        (r.left, r.top, r.right, r.bottom) == (slot.left, slot.top, slot.right, slot.bottom)
    });
    if in_place && unsafe { IsWindowVisible(window) } != 0 {
        let mut above = unsafe { GetWindow(bar, GW_HWNDPREV) };
        while !above.is_null() {
            if above == window {
                return;
            }
            above = unsafe { GetWindow(above, GW_HWNDPREV) };
        }
    }
    unsafe {
        SetWindowPos(
            window,
            HWND_TOPMOST,
            slot.left,
            slot.top,
            slot.right - slot.left,
            slot.bottom - slot.top,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

struct Menu {
    state: Value,
    widget: bool,
    can_restart: bool,
    update_busy: bool,
    auto_update: bool,
    update_label: String,
    display: view::Display,
}

fn runner_text(scheduling: &str) -> &'static str {
    match scheduling {
        "runner" => "이 기기가 예약 호출과 주간 자동 깨우기를 맡고 있어.",
        "standby" => "다른 기기가 예약을 맡고 있어. 켜면 이 기기로 옮겨.",
        "offline" => "허브 연결 안 됨 · 다시 연결될 때까지 예약 호출을 쉬어.",
        "claiming" => "이 기기로 옮기는 중 · 허브와 다음 동기화 때 적용돼.",
        "releasing" => "예약 실행을 넘기는 중 · 허브와 다음 동기화 때 적용돼.",
        _ => "허브에 연결하지 않아 이 기기에서 예약을 실행해.",
    }
}

fn calling(state: &Value) -> bool {
    state["schedule"]["status"] == "running"
        || state["claudeSchedule"]["status"] == "running"
        || state["codexWeeklyWakeRunning"] == true
}

fn show_menu(window: HWND, info: &Menu, point: POINT) -> u32 {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return 0;
    }
    let append = |flags, id, text: &str| add(menu, flags, id, text);
    let check = |status| MF_STRING | if status { MF_CHECKED } else { MF_UNCHECKED };
    let look = unsafe { CreatePopupMenu() };
    if !look.is_null() {
        add(
            look,
            check(info.widget),
            ACTION_WIDGET,
            "작업표시줄에 사용량 표시",
        );
        for (title, base, selected, choices) in [
            (
                "작업표시줄 위치",
                ACTION_POSITION,
                usize::from(!info.display.left),
                &["왼쪽", "오른쪽"][..],
            ),
            (
                "표시 방식",
                ACTION_PANEL,
                info.display.panel,
                &["한 줄형", "두 줄형", "이중 링형"][..],
            ),
            (
                "상세 메뉴 모양",
                ACTION_LAYOUT,
                info.display.layout,
                &[
                    "패널 방식에 맞춤",
                    "목록형",
                    "1안 · 서비스별 게이지",
                    "나란히 비교",
                    "3안 · 이중 링 카드",
                ][..],
            ),
        ] {
            submenu(
                look,
                title,
                choices
                    .iter()
                    .enumerate()
                    .map(|(index, text)| (check(index == selected), base + index as u32, *text)),
            );
        }
        attach(menu, look, "모양");
    }
    let hub = &info.state["hub"];
    let scheduling = hub["scheduling"].as_str().unwrap_or("local");
    let plan = unsafe { CreatePopupMenu() };
    if !plan.is_null() {
        // Only the device that runs schedules may change them, so the others show them as unavailable.
        let schedules = if matches!(scheduling, "local" | "runner") {
            MF_STRING
        } else {
            MF_STRING | MF_GRAYED
        };
        add(
            plan,
            check(scheduling == "local" || hub["designated"] == true)
                | if scheduling == "local" { MF_GRAYED } else { 0 },
            ACTION_HUB_RUNNER,
            "이 기기에서 예약 실행",
        );
        add(plan, MF_STRING | MF_DISABLED, 0, runner_text(scheduling));
        add(plan, MF_SEPARATOR, 0, "");
        for (provider, action) in [
            (Provider::Claude, ACTION_CLAUDE_SCHEDULE),
            (Provider::Codex, ACTION_CODEX_SCHEDULE),
        ] {
            add(
                plan,
                schedules,
                action,
                &format!("{} 예약 설정", provider.name()),
            );
            for line in view::schedule(&info.state[provider.state_key()], provider.name()) {
                add(plan, MF_STRING | MF_DISABLED, 0, &line);
            }
        }
        add(plan, MF_SEPARATOR, 0, "");
        add(
            plan,
            check(weekly::enabled().unwrap_or(false)) | (schedules & MF_GRAYED),
            ACTION_WEEKLY,
            "Codex 주간 초기화 시 자동 깨우기",
        );
        attach(menu, plan, "예약");
    }
    if hub["transport"] == "local" {
        // The hub host shares its own usage and has no connection to remove.
        submenu(
            menu,
            "허브 연결",
            [(MF_STRING | MF_DISABLED, 0, "이 기기가 허브")],
        );
    } else if let Some(transport) = hub["transport"].as_str() {
        let status = format!(
            "{} 연결됨 · {}{}",
            if transport == "https" { "HTTPS" } else { "SSH" },
            hub["address"].as_str().unwrap_or_default(),
            if hub["online"] == true {
                ""
            } else {
                " · 연결 안 됨"
            }
        );
        submenu(
            menu,
            "허브 연결",
            [
                (MF_STRING | MF_DISABLED, 0, status.as_str()),
                (MF_STRING, ACTION_HUB_DISCONNECT, "연결 해제"),
            ],
        );
    } else {
        submenu(
            menu,
            "허브 연결",
            [
                (MF_STRING, ACTION_HUB_SSH, "SSH"),
                (MF_STRING, ACTION_HUB_HTTPS, "HTTPS"),
            ],
        );
    }
    append(MF_STRING, ACTION_EVENT_PATH, "Claude 사용량 파일 또는 폴더");
    append(
        check(startup::enabled().unwrap_or(false)),
        ACTION_STARTUP,
        "로그인할 때 실행",
    );
    append(MF_SEPARATOR, 0, "");
    append(check(info.auto_update), ACTION_AUTO_UPDATE, "자동 업데이트");
    let available = |ready| MF_STRING | if ready { MF_ENABLED } else { MF_GRAYED };
    append(
        available(!info.update_busy),
        ACTION_UPDATE,
        "프로그램 업데이트",
    );
    append(MF_STRING | MF_DISABLED, 0, &info.update_label);
    append(
        available(info.can_restart),
        ACTION_RESTART,
        "트레이 다시 시작",
    );
    append(MF_SEPARATOR, 0, "");
    append(MF_STRING, ACTION_QUIT, "종료");
    unsafe {
        SetForegroundWindow(window);
        let selected = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            point.x,
            point.y,
            0,
            window,
            null(),
        );
        DestroyMenu(menu);
        PostMessageW(window, WM_NULL, 0, 0);
        Shell_NotifyIconW(NIM_SETFOCUS, &tray_data(window));
        selected as u32
    }
}

fn add(menu: HMENU, flags: u32, id: u32, text: &str) {
    let text = wide(&text.replace('&', "&&"));
    unsafe { AppendMenuW(menu, flags, id as usize, text.as_ptr()) };
}

fn attach(menu: HMENU, child: HMENU, title: &str) {
    unsafe {
        if AppendMenuW(
            menu,
            MF_POPUP | MF_STRING,
            child as usize,
            wide(title).as_ptr(),
        ) == 0
        {
            DestroyMenu(child);
        }
    }
}

fn submenu<'a>(menu: HMENU, title: &str, rows: impl IntoIterator<Item = (u32, u32, &'a str)>) {
    let child = unsafe { CreatePopupMenu() };
    if child.is_null() {
        return;
    }
    for (flags, id, text) in rows {
        add(child, flags, id, text);
    }
    attach(menu, child, title);
}

fn handle_menu(window: HWND, app: &RefCell<App>, mut point: POINT) {
    if point.x == -1 && point.y == -1 {
        unsafe { GetCursorPos(&mut point) };
    }
    let info = {
        let mut app = app.borrow_mut();
        if app.editing || app.restart_ready.is_some() {
            return;
        }
        app.editing = true;
        Menu {
            state: app.state.clone(),
            widget: app.widget,
            can_restart: !calling(&app.state) && !app.updates.busy(),
            update_busy: app.updates.busy(),
            auto_update: app.updates.automatic,
            update_label: app.updates.label.clone(),
            display: app.display,
        }
    };
    let action = show_menu(window, &info, point);
    let result = match action {
        ACTION_WIDGET => {
            let widget = info.widget;
            let path = widget_setting();
            fs::create_dir_all(config_dir())
                .and_then(|()| atomic(&path, if widget { b"false" } else { b"true" }, 0o600))
                .map(|()| {
                    app.borrow_mut().widget = !widget;
                    position_widget(window, &app.borrow());
                })
        }
        ACTION_STARTUP => startup::toggle(),
        ACTION_WEEKLY => weekly::enabled().and_then(|enabled| weekly::set_enabled(!enabled)),
        ACTION_AUTO_UPDATE => app.borrow_mut().updates.toggle(),
        ACTION_UPDATE => {
            app.borrow_mut().updates.start(true);
            Ok(())
        }
        ACTION_RESTART => {
            app.borrow_mut().restart = true;
            Ok(())
        }
        ACTION_EVENT_PATH | ACTION_CLAUDE_SCHEDULE | ACTION_CODEX_SCHEDULE => match action {
            ACTION_EVENT_PATH => preferences::events(window),
            ACTION_CLAUDE_SCHEDULE => preferences::schedule(window, Provider::Claude),
            _ => preferences::schedule(window, Provider::Codex),
        },
        ACTION_HUB_RUNNER => crate::hub::request_runner(info.state["hub"]["designated"] != true)
            .map(|()| app.borrow_mut().restart = true),
        ACTION_HUB_DISCONNECT => crate::hub::disconnect().map(|()| app.borrow_mut().restart = true),
        ACTION_HUB_SSH | ACTION_HUB_HTTPS => preferences::hub(window, action == ACTION_HUB_HTTPS)
            .map(|connected| {
                if connected {
                    app.borrow_mut().restart = true;
                }
            }),
        ACTION_POSITION..=LAST_DISPLAY_ACTION => {
            let mut display = info.display;
            if action < ACTION_PANEL {
                display.left = action == ACTION_POSITION;
            } else if action < ACTION_LAYOUT {
                display.panel = (action - ACTION_PANEL) as usize;
            } else {
                display.layout = (action - ACTION_LAYOUT) as usize;
            }
            display.save().map(|()| {
                app.borrow_mut().display = display;
                position_widget(window, &app.borrow());
            })
        }
        ACTION_QUIT => {
            app.borrow_mut().restart = false;
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(err) = result {
        report(window, &format!("설정을 저장하지 못했어요.\n{err}"));
    }
    app.borrow_mut().editing = false;
}

fn point(bits: usize) -> POINT {
    POINT {
        x: bits as i16 as i32,
        y: (bits >> 16) as i16 as i32,
    }
}

fn open_details(window: HWND, app: &RefCell<App>, cursor: POINT, tray: bool, keyboard: bool) {
    let opened = {
        let app = app.borrow();
        if app.editing || app.restart_ready.is_some() {
            return;
        }
        let anchor = if tray {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: window,
                uID: 1,
                ..Default::default()
            };
            let mut anchor = RECT::default();
            (unsafe { Shell_NotifyIconGetRect(&id, &mut anchor) } == 0
                && anchor.right > anchor.left
                && anchor.bottom > anchor.top)
                .then_some(anchor)
        } else {
            rect(window)
        };
        let anchor = anchor.unwrap_or(RECT {
            left: cursor.x,
            right: cursor.x,
            top: cursor.y,
            bottom: cursor.y,
        });
        app.popup
            .as_ref()
            .is_some_and(|popup| popup.toggle(anchor, &app.state, app.display, keyboard))
    };
    if !opened {
        handle_menu(window, app, cursor);
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<App>;
    let Some(app) = (unsafe { app.as_ref() }) else {
        return unsafe { DefWindowProcW(window, message, wparam, lparam) };
    };
    if message == app.borrow().taskbar_created {
        let registered = register_tray(window);
        app.borrow_mut().tray_registered = registered;
        return 0;
    }
    match message {
        WM_TIMER => {
            let (registered, restart) = {
                let mut app = app.borrow_mut();
                if let Some(state) = app.snapshots.try_iter().last() {
                    app.state = state;
                }
                app.restart |= app.updates.poll();
                if app.restart
                    && app.restart_ready.is_none()
                    && !app.editing
                    && !calling(&app.state)
                    && !app.updates.busy()
                {
                    let (ready, receiver) = mpsc::channel();
                    let _ = app.input.send(Event::Restart(Some(ready)));
                    app.restart_ready = Some(receiver);
                }
                let restart = app.restart_ready.as_ref().is_some_and(|ready| {
                    !matches!(ready.try_recv(), Err(mpsc::TryRecvError::Empty))
                });
                (app.tray_registered, restart)
            };
            if restart {
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
                return 0;
            }
            if !registered {
                let registered = register_tray(window);
                app.borrow_mut().tray_registered = registered;
            }
            let app = app.borrow();
            position_widget(window, &app);
            if let Some(popup) = &app.popup {
                popup.sync(&app.state, app.display);
            }
        }
        POPUP_SETTINGS => handle_menu(window, app, point(wparam)),
        TRAY_MESSAGE => match (lparam as u32) & 0xffff {
            NIN_SELECT | NIN_KEYSELECT => open_details(
                window,
                app,
                point(wparam),
                true,
                lparam as u16 == NIN_KEYSELECT as u16,
            ),
            WM_CONTEXTMENU => {
                if let Some(popup) = &app.borrow().popup {
                    popup.hide();
                }
                handle_menu(window, app, point(wparam));
            }
            WM_LBUTTONUP | WM_RBUTTONUP if (lparam as u32) >> 16 == 0 => {
                let mut cursor = POINT::default();
                unsafe { GetCursorPos(&mut cursor) };
                if lparam as u32 == WM_LBUTTONUP {
                    open_details(window, app, cursor, true, false);
                } else {
                    if let Some(popup) = &app.borrow().popup {
                        popup.hide();
                    }
                    handle_menu(window, app, cursor);
                }
            }
            _ => {}
        },
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let mut cursor = POINT::default();
            if unsafe { GetCursorPos(&mut cursor) } != 0 {
                if message == WM_LBUTTONUP {
                    open_details(window, app, cursor, false, false);
                } else {
                    if let Some(popup) = &app.borrow().popup {
                        popup.hide();
                    }
                    handle_menu(window, app, cursor);
                }
            }
        }
        WM_DESTROY => unsafe {
            KillTimer(window, 1);
            Shell_NotifyIconW(NIM_DELETE, &tray_data(window));
            PostQuitMessage(0);
        },
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    0
}

fn show(paths: Paths) -> io::Result<bool> {
    let mutex = unsafe { CreateMutexW(null(), 0, w!("Local\\AIUsageTray.Widget")) };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    if already_running {
        return Ok(false);
    }
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let module = unsafe { GetModuleHandleW(null()) };
    let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: module,
        lpszClassName: CLASS,
        hCursor: unsafe { LoadCursorW(null_mut(), IDC_ARROW) },
        ..Default::default()
    };
    if taskbar_created == 0 || unsafe { RegisterClassW(&class) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let window = unsafe {
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            CLASS,
            TITLE,
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            null(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    let (input, events) = mpsc::channel();
    let (send, snapshots) = mpsc::channel();
    let panel = panel::Panel::new();
    let popup = panel
        .as_ref()
        .and_then(|_| panel::popup::Popup::new(window));
    let app = RefCell::new(App {
        input: input.clone(),
        snapshots,
        state: Value::Null,
        taskbar_created,
        widget: json_file(&widget_setting())
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        popup,
        panel,
        tray_registered: register_tray(window),
        updates: updates::Updates::new(),
        restart: false,
        restart_ready: None,
        editing: false,
        display: view::Display::load(
            &json_file(&config_dir().join("display.json")).unwrap_or_default(),
        ),
    });
    unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, (&raw const app) as isize) };
    if unsafe { SetTimer(window, 1, 500, None) } == 0 {
        let err = io::Error::last_os_error();
        unsafe { DestroyWindow(window) };
        return Err(err);
    }
    let worker_input = input.clone();
    let worker = thread::spawn(move || {
        monitor::watch(Arc::new(paths), worker_input, events, |state| {
            send.send(state.clone()).map_err(io::Error::other)
        })
    });
    let mut message = MSG::default();
    let result = loop {
        match unsafe { GetMessageW(&mut message, null_mut(), 0, 0) } {
            0 => break Ok(()),
            -1 => break Err(io::Error::last_os_error()),
            _ => {
                if !app
                    .borrow()
                    .popup
                    .as_ref()
                    .is_some_and(|popup| popup.key(&message))
                {
                    unsafe {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }
    };
    unsafe {
        if IsWindow(window) != 0 {
            DestroyWindow(window);
        }
    }
    let _ = input.send(Event::Closed);
    let _ = worker.join();
    result.map(|()| app.into_inner().restart)
}

pub(super) fn run(paths: Paths) -> io::Result<()> {
    if updates::start_selected()? {
        return Ok(());
    }
    let restart = show(paths).inspect_err(|err| {
        report(
            null_mut(),
            &format!("트레이 앱을 시작하지 못했어요.\n{err}"),
        );
    })?;
    if restart {
        updates::restart()?;
    }
    Ok(())
}
