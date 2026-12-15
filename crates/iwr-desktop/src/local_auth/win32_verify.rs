use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{SEC_E_OK, SEC_I_CONTINUE_NEEDED};
use windows_sys::Win32::Security::Authentication::Identity::{
    AcceptSecurityContext, AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer,
    FreeCredentialsHandle, InitializeSecurityContextW, SecBuffer, SecBufferDesc,
    ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_CONNECTION, ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_CONNECTION,
    SECBUFFER_TOKEN, SECBUFFER_VERSION, SECPKG_CRED_INBOUND, SECPKG_CRED_OUTBOUND,
    SECURITY_NATIVE_DREP,
};
use windows_sys::Win32::Security::Credentials::SecHandle;

struct CredGuard(SecHandle, bool);
impl Drop for CredGuard {
    fn drop(&mut self) {
        if self.1 {
            unsafe {
                let _ = FreeCredentialsHandle(&self.0);
            }
        }
    }
}

struct CtxGuard(SecHandle, bool);
impl Drop for CtxGuard {
    fn drop(&mut self) {
        if self.1 {
            unsafe {
                let _ = DeleteSecurityContext(&self.0);
            }
        }
    }
}

pub(super) fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(super) fn zero_wide_slice(buf: &mut [u16]) {
    for slot in buf {
        unsafe {
            std::ptr::write_volatile(slot, 0);
        }
    }
}

fn token_desc(buf: &mut SecBuffer) -> SecBufferDesc {
    SecBufferDesc {
        ulVersion: SECBUFFER_VERSION,
        cBuffers: 1,
        pBuffers: buf,
    }
}

unsafe fn copy_and_free_sec_buf(sec_buf: &mut SecBuffer) -> Vec<u8> {
    let mut out = Vec::new();
    if sec_buf.cbBuffer > 0 && !sec_buf.pvBuffer.is_null() {
        let slice =
            std::slice::from_raw_parts(sec_buf.pvBuffer as *const u8, sec_buf.cbBuffer as usize);
        out.extend_from_slice(slice);
    }
    if !sec_buf.pvBuffer.is_null() {
        let _ = FreeContextBuffer(sec_buf.pvBuffer);
        sec_buf.pvBuffer = null_mut();
    }
    out
}

pub(super) fn verify_sspi_loopback(auth_buf: *const c_void) -> bool {
    let pkg_name = to_wide_null("Negotiate");
    let empty_handle = SecHandle {
        dwLower: 0,
        dwUpper: 0,
    };
    let mut client_cred = CredGuard(empty_handle, false);
    let mut server_cred = CredGuard(empty_handle, false);
    let mut expiry: i64 = 0;

    let st = unsafe {
        AcquireCredentialsHandleW(
            null(),
            pkg_name.as_ptr(),
            SECPKG_CRED_OUTBOUND,
            null(),
            auth_buf,
            None,
            null(),
            &mut client_cred.0,
            &mut expiry,
        )
    };
    if st < 0 {
        return false;
    }
    client_cred.1 = true;

    let st = unsafe {
        AcquireCredentialsHandleW(
            null(),
            pkg_name.as_ptr(),
            SECPKG_CRED_INBOUND,
            null(),
            null(),
            None,
            null(),
            &mut server_cred.0,
            &mut expiry,
        )
    };
    if st < 0 {
        return false;
    }
    server_cred.1 = true;

    let mut client_ctx = CtxGuard(empty_handle, false);
    let mut server_ctx = CtxGuard(empty_handle, false);
    let mut server_reply: Vec<u8> = Vec::new();

    for _ in 0..4 {
        let mut in_sec_c = SecBuffer {
            cbBuffer: server_reply.len() as u32,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: server_reply.as_mut_ptr().cast(),
        };
        let in_desc_c = token_desc(&mut in_sec_c);
        let mut out_sec_c = SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        };
        let mut out_desc_c = token_desc(&mut out_sec_c);
        let mut client_attr: u32 = 0;
        let prev_c = client_ctx.0;
        let client_st = unsafe {
            InitializeSecurityContextW(
                &client_cred.0,
                if client_ctx.1 { &prev_c } else { null() },
                null(),
                ISC_REQ_CONNECTION | ISC_REQ_ALLOCATE_MEMORY,
                0,
                SECURITY_NATIVE_DREP,
                if client_ctx.1 && !server_reply.is_empty() {
                    &in_desc_c
                } else {
                    null()
                },
                0,
                &mut client_ctx.0,
                &mut out_desc_c,
                &mut client_attr,
                &mut expiry,
            )
        };
        let mut client_tok = unsafe { copy_and_free_sec_buf(&mut out_sec_c) };
        if client_st < 0 {
            return false;
        }
        client_ctx.1 = true;

        if client_st == SEC_E_OK && client_tok.is_empty() {
            return server_ctx.1;
        }

        let mut in_sec_s = SecBuffer {
            cbBuffer: client_tok.len() as u32,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: client_tok.as_mut_ptr().cast(),
        };
        let in_desc_s = token_desc(&mut in_sec_s);
        let mut out_sec_s = SecBuffer {
            cbBuffer: 0,
            BufferType: SECBUFFER_TOKEN,
            pvBuffer: null_mut(),
        };
        let mut out_desc_s = token_desc(&mut out_sec_s);
        let mut server_attr: u32 = 0;
        let prev_s = server_ctx.0;
        let server_st = unsafe {
            AcceptSecurityContext(
                &server_cred.0,
                if server_ctx.1 { &prev_s } else { null() },
                &in_desc_s,
                ASC_REQ_CONNECTION | ASC_REQ_ALLOCATE_MEMORY,
                SECURITY_NATIVE_DREP,
                &mut server_ctx.0,
                &mut out_desc_s,
                &mut server_attr,
                &mut expiry,
            )
        };
        server_reply = unsafe { copy_and_free_sec_buf(&mut out_sec_s) };
        if server_st < 0 {
            return false;
        }
        server_ctx.1 = true;

        if server_st == SEC_E_OK && client_st == SEC_E_OK {
            return true;
        }
        if client_st != SEC_I_CONTINUE_NEEDED
            && server_st != SEC_I_CONTINUE_NEEDED
            && server_reply.is_empty()
        {
            return server_st == SEC_E_OK;
        }
    }
    false
}
