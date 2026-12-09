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
const NIN_KEYSELECT: u32 = NIN_SELECT | NINF_KEY;
const ACTION_REFRESH: u32 = 1;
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
const LAST_DISPLAY_ACTION: u32 = ACTION_LAYOUT + 3;

struct App {
    input: mpsc::Sender<Event>,
    snapshots: mpsc::Receiver<Value>,
    state: Value,
    taskbar_created: u32,
    widget: bool,
    lines: [String; 2],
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

fn taskbar_slot(display: &view::Display) -> Option<(HWND, RECT)> {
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
    let width = scale(bar, if display.panel == 0 { 292 } else { 194 });
    let height = scale(bar, 34);
    let bar_height = bounds.bottom - bounds.top;
    let right = notify.left - scale(bar, 8);
    let left = if display.left {
        bounds.left + scale(bar, 54)
    } else {
        right - width
    };
    let top = bounds.top + (bar_height - height) / 2;
    if left < bounds.left
        || left + width > right
        || bar_height < height
        || bounds.top < info.rcMonitor.top
        || bounds.bottom > info.rcMonitor.bottom
        || bounds.right - bounds.left < bar_height
    {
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

fn position_widget(window: HWND, enabled: bool, display: &view::Display) {
    let Some((bar, slot)) = enabled.then(|| taskbar_slot(display)).flatten() else {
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

fn paint(window: HWND, app: &App) {
    let mut ps = PAINTSTRUCT::default();
    let dc = unsafe { BeginPaint(window, &mut ps) };
    let mut area = RECT::default();
    unsafe {
        GetClientRect(window, &mut area);
        FillRect(dc, &area, GetSysColorBrush(COLOR_BTNFACE));
        SetTextColor(dc, GetSysColor(COLOR_BTNTEXT));
        SetBkMode(dc, TRANSPARENT as i32);
        let font = CreateFontW(
            -scale(window, 12),
            0,
            0,
            0,
            FW_NORMAL as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            0,
            0,
            w!("Segoe UI"),
        );
        let previous = if font.is_null() {
            null_mut()
        } else {
            SelectObject(dc, font)
        };
        let single = app.display.panel == 0;
        let row_height = if single { area.bottom } else { area.bottom / 2 };
        let inline = app.lines.join("   ");
        let lines: &[String] = if single {
            std::slice::from_ref(&inline)
        } else {
            &app.lines
        };
        for (index, line) in lines.iter().enumerate() {
            let top = index as i32 * row_height;
            let ring = app.display.panel == 2;
            if ring {
                let key = if index == 0 { "claude" } else { "codex" };
                rings(
                    dc,
                    window,
                    top + row_height / 2,
                    view::percentages(&app.state[key], now()),
                );
            }
            let mut row = RECT {
                left: scale(window, if ring { 26 } else { 6 }),
                right: area.right - scale(window, 6),
                top,
                bottom: top + row_height,
            };
            DrawTextW(
                dc,
                wide(line).as_ptr(),
                -1,
                &mut row,
                DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        }
        if !font.is_null() {
            SelectObject(dc, previous);
            DeleteObject(font);
        }
        EndPaint(window, &ps);
    }
}

fn rings(dc: HDC, window: HWND, center_y: i32, percentages: [Option<f64>; 2]) {
    let center_x = scale(window, 13);
    unsafe {
        let brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        for (radius, percent) in [7, 4].into_iter().zip(percentages) {
            let radius = scale(window, radius);
            let left = center_x - radius;
            let top = center_y - radius;
            let right = center_x + radius + 1;
            let bottom = center_y + radius + 1;
            let base = CreatePen(
                if percent.is_some() { PS_SOLID } else { PS_DOT },
                1,
                GetSysColor(COLOR_GRAYTEXT),
            );
            if base.is_null() {
                continue;
            }
            let previous = SelectObject(dc, base);
            Ellipse(dc, left, top, right, bottom);
            let stroke = CreatePen(PS_SOLID, 1, GetSysColor(COLOR_BTNTEXT));
            if let Some(percent) = percent.filter(|percent| *percent > 0.0 && !stroke.is_null()) {
                SelectObject(dc, stroke);
                if percent >= 100.0 {
                    Ellipse(dc, left, top, right, bottom);
                } else {
                    let angle = std::f64::consts::TAU * percent / 100.0;
                    Arc(
                        dc,
                        left,
                        top,
                        right,
                        bottom,
                        center_x + (angle.sin() * f64::from(radius)).round() as i32,
                        center_y - (angle.cos() * f64::from(radius)).round() as i32,
                        center_x,
                        top,
                    );
                }
            }
            SelectObject(dc, previous);
            DeleteObject(base);
            if !stroke.is_null() {
                DeleteObject(stroke);
            }
        }
        SelectObject(dc, brush);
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
    let append = |flags, id, text: &str| {
        let text = wide(&text.replace('&', "&&"));
        unsafe { AppendMenuW(menu, flags, id as usize, text.as_ptr()) };
    };
    let now = now();
    let layout = match (info.display.layout, info.display.panel) {
        (0, 2) => 2,
        (0, _) => 1,
        (layout, _) => layout,
    };
    if layout == 3 {
        append(MF_STRING | MF_DISABLED, 0, "Claude Code\tCodex");
        append(
            MF_STRING | MF_DISABLED,
            0,
            &format!(
                "{}\t{}",
                view::amounts(&info.state["claude"], now),
                view::amounts(&info.state["codex"], now)
            ),
        );
    }
    for (key, name) in [("claude", "Claude Code"), ("codex", "Codex")] {
        let details = view::details(name, &info.state[key], now);
        if layout == 3 {
            submenu(
                menu,
                name,
                details
                    .iter()
                    .map(|text| (MF_STRING | MF_DISABLED, 0, text.as_str())),
            );
        } else {
            for (index, line) in details.iter().enumerate() {
                append(
                    MF_STRING | MF_DISABLED,
                    0,
                    if index == 0 && layout == 2 {
                        name
                    } else {
                        line
                    },
                );
                if index == 0 && layout == 2 {
                    for meter in view::meters(&info.state[key], now) {
                        append(MF_STRING | MF_DISABLED, 0, &meter);
                    }
                }
            }
        }
    }
    if let Some(notice) = info.state["notice"]
        .as_str()
        .filter(|notice| !notice.is_empty())
    {
        append(MF_STRING | MF_DISABLED, 0, notice);
    }
    let check = |status| MF_STRING | if status { MF_CHECKED } else { MF_UNCHECKED };
    append(MF_SEPARATOR, 0, "");
    append(MF_STRING, ACTION_REFRESH, "지금 새로고침");
    append(MF_STRING, ACTION_EVENT_PATH, "Claude 사용량 파일 또는 폴더");
    for (provider, action) in [
        (Provider::Claude, ACTION_CLAUDE_SCHEDULE),
        (Provider::Codex, ACTION_CODEX_SCHEDULE),
    ] {
        append(MF_STRING, action, &format!("{} 예약 설정", provider.name()));
        for line in view::schedule(&info.state[provider.state_key()], provider.name()) {
            append(MF_STRING | MF_DISABLED, 0, &line);
        }
    }
    append(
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
                "서비스별 게이지",
                "나란히 비교",
            ][..],
        ),
    ] {
        submenu(
            menu,
            title,
            choices
                .iter()
                .enumerate()
                .map(|(index, text)| (check(index == selected), base + index as u32, *text)),
        );
    }
    append(
        check(startup::enabled().unwrap_or(false)),
        ACTION_STARTUP,
        "로그인할 때 실행",
    );
    append(
        check(weekly::enabled().unwrap_or(false)),
        ACTION_WEEKLY,
        "Codex 주간 초기화 시 자동 깨우기",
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

fn submenu<'a>(menu: HMENU, title: &str, rows: impl IntoIterator<Item = (u32, u32, &'a str)>) {
    unsafe {
        let child = CreatePopupMenu();
        if child.is_null() {
            return;
        }
        for (flags, id, text) in rows {
            let text = wide(&text.replace('&', "&&"));
            AppendMenuW(child, flags, id as usize, text.as_ptr());
        }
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
        ACTION_REFRESH => {
            let _ = app.borrow().input.send(Event::Refresh);
            Ok(())
        }
        ACTION_WIDGET => {
            let widget = info.widget;
            let path = widget_setting();
            fs::create_dir_all(config_dir())
                .and_then(|()| atomic(&path, if widget { b"false" } else { b"true" }, 0o600))
                .map(|()| {
                    app.borrow_mut().widget = !widget;
                    position_widget(window, !widget, &info.display);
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
                position_widget(window, info.widget, &display);
                unsafe { InvalidateRect(window, null(), 0) };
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
            let (widget, display, changed, registered, restart) = {
                let mut app = app.borrow_mut();
                if let Some(state) = app.snapshots.try_iter().last() {
                    app.state = state;
                }
                let now = now();
                let lines = [("claude", "Claude"), ("codex", "Codex")].map(|(key, name)| {
                    let data = &app.state[key];
                    let amounts = if app.display.panel == 2 {
                        view::summary(data, now)
                    } else {
                        view::amounts(data, now)
                    };
                    let models = view::model_flags(data, now);
                    if models.is_empty() {
                        format!("{name}  {amounts}")
                    } else {
                        format!("{name}  {amounts}  {models}")
                    }
                });
                let changed = app.lines != lines;
                app.lines = lines;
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
                (
                    app.widget,
                    app.display,
                    changed,
                    app.tray_registered,
                    restart,
                )
            };
            if restart {
                unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
                return 0;
            }
            if !registered {
                let registered = register_tray(window);
                app.borrow_mut().tray_registered = registered;
            }
            position_widget(window, widget, &display);
            if changed {
                unsafe { InvalidateRect(window, null(), 0) };
            }
        }
        WM_PAINT => paint(window, &app.borrow()),
        TRAY_MESSAGE => match (lparam as u32) & 0xffff {
            NIN_SELECT | NIN_KEYSELECT | WM_CONTEXTMENU => handle_menu(window, app, point(wparam)),
            WM_LBUTTONUP | WM_RBUTTONUP if (lparam as u32) >> 16 == 0 => {
                handle_menu(window, app, point(usize::MAX));
            }
            _ => {}
        },
        WM_LBUTTONUP | WM_RBUTTONUP => {
            let mut point = POINT::default();
            if unsafe { GetCursorPos(&mut point) } != 0 {
                handle_menu(window, app, point);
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
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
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
    let app = RefCell::new(App {
        input: input.clone(),
        snapshots,
        state: Value::Null,
        taskbar_created,
        widget: json_file(&widget_setting())
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        lines: Default::default(),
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
            _ => unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            },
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
