//! Minimal helpers for string values under `HKEY_CURRENT_USER`.

use anyhow::{Result, bail};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::HSTRING;

/// Sets `HKCU\<key>\<name>` to the string `value`, creating `key` if needed.
pub fn set_string(key: &str, name: &str, value: &str) -> Result<()> {
    let data: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let err = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    };
    if err != ERROR_SUCCESS {
        bail!(
            "writing HKCU\\{key}\\{name}: {}",
            windows::core::Error::from(err.to_hresult())
        );
    }
    Ok(())
}

/// Reads the string `HKCU\<key>\<name>`; `None` if it doesn't exist.
pub fn get_string(key: &str, name: &str) -> Option<String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut size = 0u32;
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
    };
    if err != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buf = vec![0u16; (size as usize).div_ceil(2)];
    let err = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if err != ERROR_SUCCESS {
        return None;
    }
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// Deletes `HKCU\<key>\<name>`; succeeds if it didn't exist.
pub fn delete_value(key: &str, name: &str) -> Result<()> {
    let err =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name)) };
    if err != ERROR_SUCCESS && err != ERROR_FILE_NOT_FOUND {
        bail!(
            "deleting HKCU\\{key}\\{name}: {}",
            windows::core::Error::from(err.to_hresult())
        );
    }
    Ok(())
}
