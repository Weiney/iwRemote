#[cfg(windows)]
use std::io;
#[cfg(windows)]
use std::ptr::{null, null_mut};

#[cfg(windows)]
use iwr_protocol::{decode_base64, encode_base64};
#[cfg(windows)]
use windows_sys::Win32::Foundation::{LocalFree, HLOCAL};
#[cfg(windows)]
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

#[cfg(windows)]
struct LocalMemGuard {
    ptr: *mut u8,
    len: usize,
    zero_on_drop: bool,
}

#[cfg(windows)]
impl Drop for LocalMemGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe {
                if self.zero_on_drop {
                    for i in 0..self.len {
                        std::ptr::write_volatile(self.ptr.add(i), 0);
                    }
                }
                let _ = LocalFree(self.ptr as HLOCAL);
            }
            self.ptr = null_mut();
            self.len = 0;
        }
    }
}

#[cfg(windows)]
pub fn protect_unlock_key(raw_key: &[u8; 32]) -> io::Result<String> {
    let mut input = *raw_key;
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: input.len() as u32,
        pbData: input.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };

    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    for slot in &mut input {
        unsafe {
            std::ptr::write_volatile(slot, 0);
        }
    }
    if ok == 0 || out_blob.pbData.is_null() || out_blob.cbData == 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = LocalMemGuard {
        ptr: out_blob.pbData,
        len: out_blob.cbData as usize,
        zero_on_drop: false,
    };
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) };
    Ok(encode_base64(slice))
}

#[cfg(windows)]
pub fn unprotect_unlock_key(dpapi_b64: &str) -> Option<[u8; 32]> {
    let mut encrypted = decode_base64(dpapi_b64.trim()).ok()?;
    if encrypted.is_empty() {
        return None;
    }
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: encrypted.len() as u32,
        pbData: encrypted.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };

    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let _guard = LocalMemGuard {
        ptr: out_blob.pbData,
        len: out_blob.cbData as usize,
        zero_on_drop: true,
    };
    if out_blob.cbData != 32 {
        return None;
    }
    let slice = unsafe { std::slice::from_raw_parts(out_blob.pbData, 32) };
    let mut key = [0u8; 32];
    key.copy_from_slice(slice);
    Some(key)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_wraps_and_unwraps_32_byte_key() {
        let key = [0x42u8; 32];
        let wrapped = protect_unlock_key(&key).expect("CryptProtectData should succeed");
        assert!(!wrapped.is_empty());
        let unwrapped = unprotect_unlock_key(&wrapped).expect("CryptUnprotectData should succeed");
        assert_eq!(unwrapped, key);
    }
}
