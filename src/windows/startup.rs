use std::{env, io, os::windows::ffi::OsStrExt, ptr::null_mut};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    w,
};

const KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const NAME: *const u16 = w!("AI Usage Tray");

fn command() -> io::Result<Vec<u16>> {
    Ok([b'"' as u16]
        .into_iter()
        .chain(env::current_exe()?.as_os_str().encode_wide())
        .chain([b'"' as u16, 0])
        .collect())
}

pub fn enabled() -> io::Result<bool> {
    let command = command()?;
    let mut actual = vec![0u16; 32_768];
    let mut bytes = size_of_val(actual.as_slice()) as u32;
    match unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            RRF_RT_REG_SZ,
            null_mut(),
            actual.as_mut_ptr().cast(),
            &mut bytes,
        )
    } {
        ERROR_FILE_NOT_FOUND => Ok(false),
        ERROR_SUCCESS => Ok(actual.get(..bytes as usize / 2) == Some(command.as_slice())),
        err => Err(io::Error::from_raw_os_error(err as i32)),
    }
}

pub fn toggle() -> io::Result<()> {
    let status = if enabled()? {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME) }
    } else {
        let command = command()?;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command.as_slice()) as u32,
            )
        }
    };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        err => Err(io::Error::from_raw_os_error(err as i32)),
    }
}
