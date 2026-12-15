use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, HANDLE};
use windows_sys::Win32::Security::Credentials::{
    CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUI_INFOW,
    CREDUIWIN_ENUMERATE_CURRENT_USER,
};
use windows_sys::Win32::Security::{
    LogonUserW, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;

use super::win32_verify::{to_wide_null, verify_sspi_loopback, zero_wide_slice};
use super::LocalAuthResponse;

struct CoTaskAuthBuf {
    ptr: *mut c_void,
    len: usize,
}

impl Drop for CoTaskAuthBuf {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                let bytes = self.ptr as *mut u8;
                for i in 0..self.len {
                    std::ptr::write_volatile(bytes.add(i), 0);
                }
                CoTaskMemFree(self.ptr.cast_const());
            }
            self.ptr = null_mut();
            self.len = 0;
        }
    }
}

fn verify_logon_user_fallback(auth_buf: *const c_void, auth_size: u32) -> bool {
    let mut user_len: u32 = 0;
    let mut domain_len: u32 = 0;
    let mut pass_len: u32 = 0;
    unsafe {
        let _ = CredUnPackAuthenticationBufferW(
            0,
            auth_buf,
            auth_size,
            null_mut(),
            &mut user_len,
            null_mut(),
            &mut domain_len,
            null_mut(),
            &mut pass_len,
        );
    }
    if user_len == 0 || pass_len == 0 {
        return false;
    }

    let mut user = vec![0u16; user_len as usize];
    let mut domain = vec![0u16; domain_len.max(1) as usize];
    let mut pass = vec![0u16; pass_len as usize];
    let unpacked = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            auth_buf,
            auth_size,
            user.as_mut_ptr(),
            &mut user_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            pass.as_mut_ptr(),
            &mut pass_len,
        )
    };
    let ok = if unpacked != 0 {
        let mut token: HANDLE = null_mut();
        let domain_ptr = if domain.first() == Some(&0) {
            null()
        } else {
            domain.as_ptr()
        };
        let res = unsafe {
            LogonUserW(
                user.as_ptr(),
                domain_ptr,
                pass.as_ptr(),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            )
        };
        if !token.is_null() {
            unsafe {
                let _ = CloseHandle(token);
            }
        }
        res != 0
    } else {
        false
    };
    zero_wide_slice(&mut user);
    zero_wide_slice(&mut domain);
    zero_wide_slice(&mut pass);
    ok
}

pub fn authenticate(reason: &str) -> LocalAuthResponse {
    let caption_w = to_wide_null("iwRemote 安全验证");
    let msg_text = if reason.trim().is_empty() {
        "请验证您的身份以继续"
    } else {
        reason.trim()
    };
    let message_w = to_wide_null(msg_text);

    let ui_info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: null_mut(),
        pszMessageText: message_w.as_ptr(),
        pszCaptionText: caption_w.as_ptr(),
        hbmBanner: null_mut(),
    };

    let mut auth_package: u32 = 0;
    let mut out_buf: *mut c_void = null_mut();
    let mut out_size: u32 = 0;
    let mut save: i32 = 0;

    let status = unsafe {
        CredUIPromptForWindowsCredentialsW(
            &ui_info,
            0,
            &mut auth_package,
            null(),
            0,
            &mut out_buf,
            &mut out_size,
            &mut save,
            CREDUIWIN_ENUMERATE_CURRENT_USER,
        )
    };
    let _buf_guard = CoTaskAuthBuf {
        ptr: out_buf,
        len: out_size as usize,
    };

    if status == ERROR_CANCELLED {
        return LocalAuthResponse::err("canceled", None);
    }
    if status != 0 {
        return LocalAuthResponse::err(
            "failed",
            Some(format!("CredUIPromptForWindowsCredentialsW failed ({status})")),
        );
    }
    if out_buf.is_null() || out_size == 0 {
        return LocalAuthResponse::err("failed", Some("empty credential buffer".to_string()));
    }

    if verify_sspi_loopback(out_buf) || verify_logon_user_fallback(out_buf, out_size) {
        LocalAuthResponse::ok()
    } else {
        LocalAuthResponse::err(
            "failed",
            Some("Windows identity verification failed".to_string()),
        )
    }
}
