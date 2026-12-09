use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, ptr::null_mut};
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
    Ok(entry_command(super::updates::launcher()?.as_os_str(), ""))
}

pub fn enabled() -> io::Result<bool> {
    Ok(entry(NAME)?.as_deref() == Some(command()?.as_slice()))
}

pub(crate) fn entry(name: *const u16) -> io::Result<Option<Vec<u16>>> {
    let mut actual = vec![0u16; 32_768];
    let mut bytes = size_of_val(actual.as_slice()) as u32;
    match unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            name,
            RRF_RT_REG_SZ,
            null_mut(),
            actual.as_mut_ptr().cast(),
            &mut bytes,
        )
    } {
        ERROR_FILE_NOT_FOUND => Ok(None),
        ERROR_SUCCESS => {
            actual.truncate(bytes as usize / 2);
            Ok(Some(actual))
        }
        err => Err(io::Error::from_raw_os_error(err as i32)),
    }
}

pub fn toggle() -> io::Result<()> {
    if enabled()? {
        set_entry(NAME, None)
    } else {
        set_entry(NAME, Some(&command()?))
    }
}

pub(crate) fn set_entry(name: *const u16, command: Option<&[u16]>) -> io::Result<()> {
    let status = if let Some(command) = command {
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                name,
                REG_SZ,
                command.as_ptr().cast(),
                size_of_val(command) as u32,
            )
        }
    } else {
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, name) }
    };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        err => Err(io::Error::from_raw_os_error(err as i32)),
    }
}

pub(crate) fn entry_command(executable: &OsStr, args: &str) -> Vec<u16> {
    [b'"' as u16]
        .into_iter()
        .chain(executable.encode_wide())
        .chain([b'"' as u16])
        .chain(args.encode_utf16())
        .chain([0])
        .collect()
}
