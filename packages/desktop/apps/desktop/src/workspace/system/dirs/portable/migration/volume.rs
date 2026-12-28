//! Only newly created target folders receive an ACL. Never change permissions on a
//! user-selected parent or on a previous data directory.
use std::fs;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows_sys::Win32::Storage::FileSystem::{CreateDirectoryW, GetDiskFreeSpaceExW, GetVolumeInformationW};
use windows_sys::Win32::System::SystemServices::FILE_PERSISTENT_ACLS;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::wide;

#[allow(unsafe_code)]
pub(in super::super) fn check_destination(parent: &Path, bytes: u64) -> io::Result<()> {
    if !browser_policy::is_local_fixed_drive(&parent.to_string_lossy()) {
        return Err(io::Error::other("请选择支持文件权限的本地固定磁盘。"));
    }
    opencode_storage::native::relocate::plain(parent)?;
    let drive = parent.ancestors().last().ok_or_else(|| io::Error::other("磁盘路径无效"))?;
    let mut flags = 0;
    // SAFETY: drive is a local drive root with trailing slash. Only flags is requested.
    if unsafe {
        GetVolumeInformationW(wide(drive).as_ptr(), null_mut(), 0, null_mut(), null_mut(), &mut flags, null_mut(), 0)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if flags & FILE_PERSISTENT_ACLS == 0 {
        return Err(io::Error::other("目标磁盘不支持用户权限保护，请选择 NTFS 等本地磁盘。"));
    }
    let mut available = 0;
    // SAFETY: request the caller's quota, not the free bytes across all users.
    if unsafe { GetDiskFreeSpaceExW(wide(parent).as_ptr(), &mut available, null_mut(), null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    const MIB: u64 = 1024 * 1024;
    // Leave room for the next sidecar image as well as filesystem and SQLite overhead.
    let cli = std::env::current_exe()?.with_file_name("opencode-cli.exe");
    let sidecar = match fs::metadata(cli) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    let required = bytes.saturating_add(sidecar).saturating_add(64 * MIB);
    if available < required {
        return Err(io::Error::other(format!(
            "目标盘可用空间不足，预计需要至少 {} MiB（含运行预留），当前用户可用 {} MiB。",
            required.div_ceil(MIB),
            available / MIB
        )));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn user_sid() -> io::Result<String> {
    let mut handle = null_mut();
    // SAFETY: the current process pseudo-handle is valid and handle receives an owned token.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful OpenProcessToken transfers ownership.
    let token = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut len = 0;
    // SAFETY: null buffer with length zero queries the required buffer size.
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut len) };
    if (len as usize) < size_of::<TOKEN_USER>() {
        return Err(io::Error::last_os_error());
    }
    let mut data = vec![0usize; (len as usize).div_ceil(size_of::<usize>())];
    let user = data.as_mut_ptr().cast::<TOKEN_USER>();
    // SAFETY: data is word aligned and has at least len bytes, holding the SID too.
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, user.cast(), len, &mut len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut sid = null_mut();
    // SAFETY: the token information buffer lives until the SID conversion finishes.
    if unsafe { ConvertSidToStringSidW((*user).User.Sid, &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Windows returns a NUL-terminated string owned by LocalFree.
    let text = unsafe {
        let mut n = 0;
        while *sid.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(sid, n));
        LocalFree(sid.cast());
        text
    };
    Ok(text)
}

#[allow(unsafe_code)]
pub(super) fn create_private(path: &Path) -> io::Result<()> {
    let sid = user_sid()?;
    let acl = format!("O:{sid}D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)");
    let sddl: Vec<u16> = acl.encode_utf16().chain([0]).collect();
    let mut descriptor = null_mut();
    // SAFETY: sddl is terminated, and descriptor is released after creating the directory.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: the descriptor and NUL-terminated path both outlive this synchronous call.
    let created = unsafe { CreateDirectoryW(wide(path).as_ptr(), &security) };
    let result = if created == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    // SAFETY: the conversion API returned this buffer from LocalAlloc.
    unsafe { LocalFree(descriptor) };
    result
}
