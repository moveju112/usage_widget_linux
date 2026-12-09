use super::{TITLE, wide};
use crate::{
    common::{atomic, home, now},
    schedule::{Provider, config_dir, read_optional},
};
use serde_json::{Value, json};
use std::{
    fs,
    hash::{BuildHasher, RandomState},
    io,
    path::PathBuf,
    ptr::null,
};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, RECT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    w,
};

const FIELD_ID: i32 = 100;
const WIDTH: i32 = 285;

enum Input {
    Text(String),
    Check(bool),
}

struct Form<'a> {
    fields: Vec<(&'a str, Input)>,
    save: &'a mut dyn FnMut(HWND, Vec<Input>) -> io::Result<bool>,
    error: Option<io::Error>,
}

fn control(
    window: HWND,
    class: *const u16,
    text: &str,
    style: u32,
    id: i32,
    bounds: [i32; 4],
) -> io::Result<HWND> {
    let [left, top, right, bottom] = bounds;
    let mut rect = RECT {
        left,
        top,
        right,
        bottom,
    };
    unsafe {
        MapDialogRect(window, &mut rect);
        let child = CreateWindowExW(
            0,
            class,
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            window,
            id as isize as _,
            GetModuleHandleW(null()),
            null(),
        );
        if child.is_null() {
            return Err(io::Error::last_os_error());
        }
        SendMessageW(
            child,
            WM_SETFONT,
            SendMessageW(window, WM_GETFONT, 0, 0) as usize,
            1,
        );
        Ok(child)
    }
}

fn populate(window: HWND, fields: &[(&str, Input)]) -> io::Result<()> {
    for (index, (label, field)) in fields.iter().enumerate() {
        let id = FIELD_ID + index as i32;
        let top = 10 + index as i32 * 23;
        match field {
            Input::Text(text) => {
                control(
                    window,
                    w!("STATIC"),
                    label,
                    0,
                    0,
                    [10, top + 3, 139, top + 22],
                )?;
                control(
                    window,
                    w!("EDIT"),
                    text,
                    WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
                    id,
                    [142, top, WIDTH - 10, top + 15],
                )?;
            }
            Input::Check(checked) => {
                control(
                    window,
                    w!("BUTTON"),
                    label,
                    WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                    id,
                    [10, top, WIDTH - 10, top + 17],
                )?;
                unsafe { SendDlgItemMessageW(window, id, BM_SETCHECK, usize::from(*checked), 0) };
            }
        }
    }
    let top = 10 + fields.len() as i32 * 23;
    control(
        window,
        w!("BUTTON"),
        "저장",
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        IDOK,
        [WIDTH - 110, top, WIDTH - 61, top + 15],
    )?;
    control(
        window,
        w!("BUTTON"),
        "취소",
        WS_TABSTOP,
        IDCANCEL,
        [WIDTH - 58, top, WIDTH - 10, top + 15],
    )?;
    unsafe { SendMessageW(window, DM_SETDEFID, IDOK as usize, 0) };
    Ok(())
}

unsafe extern "system" fn dialog(window: HWND, msg: u32, param: WPARAM, context: LPARAM) -> isize {
    const DATA: i32 = (size_of::<isize>() * 2) as i32; // DWLP_USER
    if msg == WM_INITDIALOG {
        let form = unsafe { &mut *(context as *mut Form<'_>) };
        unsafe { SetWindowLongPtrW(window, DATA, context) };
        if let Err(error) = populate(window, &form.fields) {
            form.error = Some(error);
            unsafe { EndDialog(window, 0) };
        }
        return 1;
    }
    if msg != WM_COMMAND || param >> 16 != 0 {
        return 0;
    }
    if param as i32 == IDCANCEL {
        unsafe { EndDialog(window, 0) };
        return 1;
    }
    if param as i32 != IDOK {
        return 0;
    }
    let form = unsafe { GetWindowLongPtrW(window, DATA) as *mut Form<'_> };
    let Some(form) = (unsafe { form.as_mut() }) else {
        return 0;
    };
    let values = form
        .fields
        .iter()
        .enumerate()
        .map(|(index, (_, field))| {
            let id = FIELD_ID + index as i32;
            match field {
                Input::Check(_) => {
                    Input::Check(unsafe { SendDlgItemMessageW(window, id, BM_GETCHECK, 0, 0) } == 1)
                }
                Input::Text(_) => {
                    let child = unsafe { GetDlgItem(window, id) };
                    let len = unsafe { GetWindowTextLengthW(child) } as usize;
                    let mut value = vec![0; len + 1];
                    let size = unsafe {
                        GetDlgItemTextW(window, id, value.as_mut_ptr(), value.len() as i32)
                    } as usize;
                    Input::Text(String::from_utf16_lossy(&value[..size]).trim().into())
                }
            }
        })
        .collect();
    match (form.save)(window, values) {
        Ok(true) => unsafe { EndDialog(window, 1) },
        Ok(false) => 0,
        Err(error) => {
            super::report(window, &error.to_string());
            0
        }
    };
    1
}

fn show(owner: HWND, title: &str, mut form: Form<'_>) -> io::Result<()> {
    let style = WS_POPUP
        | WS_CAPTION
        | WS_SYSMENU
        | DS_CENTER as u32
        | DS_MODALFRAME as u32
        | DS_SETFONT as u32;
    // Standard dialog with font, no resource menu and controls created in WM_INITDIALOG.
    let mut template = vec![
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        0,
        0,
        0,
        WIDTH as u16,
        34 + 23 * form.fields.len() as u16,
        0,
        0,
    ];
    template.extend(wide(title));
    template.push(9);
    template.extend(wide("Segoe UI"));
    if template.len() % 2 != 0 {
        template.push(0);
    }
    let aligned: Vec<_> = template
        .chunks_exact(2)
        .map(|word| u32::from(word[0]) | (u32::from(word[1]) << 16))
        .collect();
    let result = unsafe {
        DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            aligned.as_ptr().cast(),
            owner,
            Some(dialog),
            (&raw mut form) as isize,
        )
    };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    form.error.map_or(Ok(()), Err)
}

pub(super) fn events(owner: HWND) -> io::Result<()> {
    let path = config_dir().join("claude-events-path");
    let current = match fs::read_to_string(&path) {
        Ok(value) => value,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    show(
        owner,
        "Claude 사용량 파일 또는 폴더",
        Form {
            fields: vec![("파일 또는 폴더 경로", Input::Text(current.trim().into()))],
            error: None,
            save: &mut |_window, values| {
                let [Input::Text(text)] = values.as_slice() else {
                    return Ok(false);
                };
                let resolved = match text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
                    Some(relative) => home().join(relative),
                    None => PathBuf::from(text),
                };
                if !text.is_empty() && !resolved.is_absolute() {
                    return Err(io::Error::other(
                        "절대 경로를 입력해. 비워 두면 감지가 꺼져.",
                    ));
                }
                fs::create_dir_all(config_dir())?;
                atomic(&path, resolved.to_string_lossy().as_bytes(), 0o600)?;
                Ok(true)
            },
        },
    )
}

fn unique() -> String {
    format!("{:016x}", RandomState::new().hash_one(now().to_bits()))
}

pub(super) fn schedule(owner: HWND, provider: Provider) -> io::Result<()> {
    let current = read_optional(&config_dir().join(provider.config_file()))?;
    let claude = matches!(provider, Provider::Claude);
    let consented = current["termsConsentVersion"] == 1 && current["enabled"] == true;
    let text =
        |key: &str, default: &str| Input::Text(current[key].as_str().unwrap_or(default).into());
    let number =
        |key: &str, default: u64| Input::Text(current[key].as_u64().unwrap_or(default).to_string());
    let title = format!("{} 예약", provider.name());
    show(
        owner,
        &title,
        Form {
            fields: vec![
                (
                    "매일 예약 호출",
                    Input::Check(current["enabled"] == true && (!claude || consented)),
                ),
                ("모델 ID (빈칸은 자동)", text("model", "")),
                ("첫 호출 시작 (HH:MM)", text("start", "07:30")),
                ("첫 호출 종료 (HH:MM)", text("end", "07:45")),
                (
                    "예약당 호출 횟수",
                    number("repeatCount", if current.is_null() { 3 } else { 1 }),
                ),
                (
                    "5시간 뒤 호출 시간 범위 (분)",
                    number("followUpMinutes", 15),
                ),
            ],
            error: None,
            save: &mut |window, values| {
                let [
                    Input::Check(enabled),
                    Input::Text(model),
                    Input::Text(start),
                    Input::Text(end),
                    Input::Text(count),
                    Input::Text(minutes),
                ] = values.as_slice()
                else {
                    return Ok(false);
                };
                let parse = |value: &str| {
                    value
                        .parse::<u32>()
                        .map_err(|_| io::Error::other("호출 횟수와 시간 범위를 숫자로 입력해."))
                };
                let seed = current["seed"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(unique);
                let mut next = json!({"enabled": enabled, "model": model, "start": start, "end": end,
                "seed":seed, "repeatCount":parse(count)?, "followUpMinutes":parse(minutes)?, "revision":unique()});
                if claude && *enabled && !consented {
                    let answer = unsafe {
                        MessageBoxW(
                            window,
                            w!(
                                "자동으로 Claude를 호출하면 계정에 적용되는 Anthropic 이용약관에 위배될 수 있어. 이 가능성을 이해하고 예약 호출을 켤까?\n\nhttps://code.claude.com/docs/en/legal-and-compliance"
                            ),
                            TITLE,
                            MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
                        )
                    };
                    if answer != IDYES {
                        return Ok(false);
                    }
                }
                if claude && *enabled {
                    next["termsConsentVersion"] = Value::from(1);
                }
                provider.save_config(&current, &next)?;
                Ok(true)
            },
        },
    )
}
