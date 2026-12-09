mod startup;
mod view;

use crate::{
    common::{Paths, atomic, json_file, now},
    monitor::{self, Event},
    schedule::{config_dir, weekly},
};
use serde_json::Value;
use std::{
    cell::RefCell,
    fs, io,
    os::windows::io::{FromRawHandle, OwnedHandle},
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
        System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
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

struct App {
    input: mpsc::Sender<Event>,
    snapshots: mpsc::Receiver<Value>,
    state: Value,
    taskbar_created: u32,
    widget: bool,
    lines: [String; 2],
    tray_registered: bool,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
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

fn taskbar_slot() -> Option<(HWND, RECT)> {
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
    let width = scale(bar, 194);
    let height = scale(bar, 34);
    let bar_height = bounds.bottom - bounds.top;
    let left = notify.left - width - scale(bar, 8);
    let top = bounds.top + (bar_height - height) / 2;
    if left < bounds.left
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

fn position_widget(window: HWND, enabled: bool) {
    let Some((bar, slot)) = enabled.then(taskbar_slot).flatten() else {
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

fn paint(window: HWND, lines: &[String; 2]) {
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
        let row_height = area.bottom / 2;
        for (index, line) in lines.iter().enumerate() {
            let top = index as i32 * row_height;
            let mut row = RECT {
                left: scale(window, 6),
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

fn show_menu(window: HWND, state: &Value, widget: bool, point: POINT) -> u32 {
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return 0;
    }
    let append = |flags, id, text: &str| {
        let text = wide(&text.replace('&', "&&"));
        unsafe { AppendMenuW(menu, flags, id as usize, text.as_ptr()) };
    };
    let now = now();
    for (key, name) in [("claude", "Claude Code"), ("codex", "Codex")] {
        for line in view::details(name, &state[key], now) {
            append(MF_STRING | MF_DISABLED, 0, &line);
        }
    }
    let check = |status| MF_STRING | if status { MF_CHECKED } else { MF_UNCHECKED };
    append(MF_SEPARATOR, 0, "");
    append(MF_STRING, ACTION_REFRESH, "지금 새로고침");
    append(check(widget), ACTION_WIDGET, "작업표시줄에 사용량 표시");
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

fn handle_menu(window: HWND, app: &RefCell<App>, mut point: POINT) {
    if point.x == -1 && point.y == -1 {
        unsafe { GetCursorPos(&mut point) };
    }
    let (state, widget) = {
        let app = app.borrow();
        (app.state.clone(), app.widget)
    };
    let result = match show_menu(window, &state, widget, point) {
        ACTION_REFRESH => {
            let _ = app.borrow().input.send(Event::Refresh);
            Ok(())
        }
        ACTION_WIDGET => {
            let path = widget_setting();
            fs::create_dir_all(config_dir())
                .and_then(|()| atomic(&path, if widget { b"false" } else { b"true" }, 0o600))
                .map(|()| {
                    app.borrow_mut().widget = !widget;
                    position_widget(window, !widget);
                })
        }
        ACTION_STARTUP => startup::toggle(),
        ACTION_WEEKLY => weekly::enabled().and_then(|enabled| weekly::set_enabled(!enabled)),
        ACTION_QUIT => {
            unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            Ok(())
        }
        _ => Ok(()),
    };
    if let Err(err) = result {
        report(window, &format!("설정을 저장하지 못했어요.\n{err}"));
    }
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
            let (widget, changed, registered) = {
                let mut app = app.borrow_mut();
                if let Some(state) = app.snapshots.try_iter().last() {
                    app.state = state;
                }
                let now = now();
                let lines = [
                    format!("Claude  {}", view::amounts(&app.state["claude"], now)),
                    format!("Codex   {}", view::amounts(&app.state["codex"], now)),
                ];
                let changed = app.lines != lines;
                app.lines = lines;
                (app.widget, changed, app.tray_registered)
            };
            if !registered {
                let registered = register_tray(window);
                app.borrow_mut().tray_registered = registered;
            }
            position_widget(window, widget);
            if changed {
                unsafe { InvalidateRect(window, null(), 0) };
            }
        }
        WM_PAINT => paint(window, &app.borrow().lines),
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

fn show(paths: Paths) -> io::Result<()> {
    let mutex = unsafe { CreateMutexW(null(), 0, w!("Local\\AIUsageTray.Widget")) };
    if mutex.is_null() {
        return Err(io::Error::last_os_error());
    }
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let _mutex = unsafe { OwnedHandle::from_raw_handle(mutex) };
    if already_running {
        return Ok(());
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
    result
}

pub(super) fn run(paths: Paths) -> io::Result<()> {
    show(paths).inspect_err(|err| {
        report(
            null_mut(),
            &format!("트레이 앱을 시작하지 못했어요.\n{err}"),
        );
    })
}
