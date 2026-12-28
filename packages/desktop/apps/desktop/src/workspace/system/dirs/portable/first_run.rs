//! Runs before Rune caches any paths or stages the large sidecar. Existing profiles
//! are never redirected here. They can move only through the stopped migration helper.
use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use opencode_storage::native::relocate;
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows_sys::Win32::UI::Shell::{
    BIF_EDITBOX, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS, BROWSEINFOW, SHBrowseForFolderW, SHGetPathFromIDListEx,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDNO, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNOCANCEL, MessageBoxW,
};

use super::{check_saved, lock, migration};

fn empty(home: &Path) -> io::Result<bool> {
    // Unknown files may belong to a previous distribution. Never offer an empty
    // replacement profile until we know this is just the ZIP bootstrap.
    for entry in fs::read_dir(home)? {
        let file = entry?.file_name();
        let Some(name) = file.to_str() else { return Ok(false) };
        if !matches!(name, "README.txt" | "desktop.lock" | "use.lock") && !relocate::FOLDERS.contains(&name) {
            return Ok(false);
        }
    }
    for name in relocate::FOLDERS {
        let dir = home.join(name);
        if dir.try_exists()? {
            relocate::plain(&dir)?;
            if fs::read_dir(dir)?.next().is_some() {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

pub(super) fn prepare(home: &Path) -> io::Result<()> {
    let id = home.join("profile.id");
    if id.try_exists()? || matches!(env::args_os().nth(1).as_deref().and_then(|s| s.to_str()),
        Some("--version" | "--uninstall" | "--uninstall-cleanup" | "--apply-update" | "--warm-gpu")) {
        return Ok(());
    }
    let _desktop = lock(home, "desktop.lock", true)?;
    let users = lock(home, "use.lock", false)?;
    if id.try_exists()? { return Ok(()); }
    if home.join(relocate::PENDING).try_exists()? || home.join("desktop.json").try_exists()? {
        return Err(io::Error::other("引导目录尚未就绪。请恢复原始数据目录后重试。"));
    }
    let location = relocate::location(home)?;
    let portable = home.file_name().is_some_and(|n| n == "data");
    if portable && location.is_none() && empty(home)? {
        if moving() {
            return Err(io::Error::other("此目录尚无桌面数据，请直接启动程序选择新位置。"));
        }
        drop(users);
        let _exclusive = lock(home, "use.lock", true)?;
        if !empty(home)? || relocate::location(home)?.is_some() {
            return Err(io::Error::other("已有 CLI 写入数据，请重新启动 OpenCode。"));
        }
        check_saved(&home.join("share/opencode"), &home.join("config/opencode"), false, false)?;
        if let Some(parent) = choose(home)? {
            migration::initialize(home, &parent.join("OpenCodeData"))?;
        } else {
            migration::check_destination(home, 0)?;
        }
    } else if !portable || location.is_some() || home.join("desktop/data/rune-opencode/opencode.sqlite").try_exists()? {
        // Only an existing installation may read its pre-upgrade OS credential.
        let marker = home.join("credential.upgrade");
        if !marker.try_exists()? {
            let mut pending = File::create_new(marker)?;
            pending.write_all(location.as_ref().map_or("default", |loc| loc.id.as_str()).as_bytes())?;
            pending.sync_all()?;
        }
    }
    let token = migration::nonce()?;
    let temp = home.join(format!(".profile-{token}"));
    let mut file = File::create_new(&temp)?;
    file.write_all(token.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, id)
}

fn choose(home: &Path) -> io::Result<Option<PathBuf>> {
    let system = env::var_os("SystemDrive").is_some_and(|d| home.to_string_lossy().to_lowercase()
        .starts_with(&d.to_string_lossy().to_lowercase()));
    let message = format!(
        "首次使用 OpenCode，是否在程序旁保存对话、设置、附件和缓存？\n\n{}\n\n是：使用此目录。\n否：选择其他本地盘，将新建 OpenCodeData 文件夹。\n取消：退出。\n\n建议避开空间不足的系统盘。原项目文件不会移动。",
        home.display()
    );
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    let flags = MB_YESNOCANCEL | MB_ICONQUESTION | if system { MB_DEFBUTTON2 } else { 0 };
    // SAFETY: the NUL-terminated strings live until the synchronous dialog returns.
    #[allow(unsafe_code)]
    let answer = unsafe { MessageBoxW(null_mut(), text.as_ptr(), windows_sys::core::w!("OpenCode"), flags) };
    match answer {
        IDYES => Ok(None),
        IDNO => pick().map(Some),
        0 => Err(io::Error::last_os_error()),
        _ => std::process::exit(0),
    }
}

#[allow(unsafe_code)]
fn pick() -> io::Result<PathBuf> {
    // SAFETY: this startup thread has no GUI apartment yet. Every successful COM
    // initialization and every non-null shell allocation are released before returning.
    let result = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) };
    if result < 0 { return Err(io::Error::other("无法启动 Windows 文件夹选择器。")); }
    let info = BROWSEINFOW {
        lpszTitle: windows_sys::core::w!("请选择存放 OpenCodeData 的本地文件夹"),
        ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
        ..Default::default()
    };
    let mut path = vec![0_u16; 32768];
    // SAFETY: info and the output buffer remain live for both calls.
    let valid = unsafe {
        let item = SHBrowseForFolderW(&info);
        if item.is_null() {
            CoUninitialize();
            std::process::exit(0);
        }
        let ok = SHGetPathFromIDListEx(item, path.as_mut_ptr(), path.len() as u32, 0);
        CoTaskMemFree(item.cast());
        CoUninitialize();
        ok
    };
    if valid == 0 { return Err(io::Error::other("无法读取所选文件夹。")); }
    let len = path.iter().position(|c| *c == 0).unwrap_or(path.len());
    Ok(PathBuf::from(OsString::from_wide(&path[..len])))
}

// A full system drive may prevent staging the CLI, making the in-app setting unreachable.
fn moving() -> bool {
    env::args_os().nth(1).is_some_and(|arg| arg == "--move-data")
}

pub(super) fn move_before_launch() -> io::Result<()> {
    if !moving() { return Ok(()); }
    let target = pick()?.join("OpenCodeData");
    migration::validate_data_location(&target).map_err(io::Error::other)?;
    let message = format!(
        "确认将 OpenCode 数据复制到以下位置？\n{}\n\n请先退出其他窗口和 CLI。确认后将停止本地后台，校验通过后切换并重启。旧目录保留，Git 项目和工作树不移动。",
        target.display()
    );
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    use windows_sys::Win32::UI::WindowsAndMessaging::MB_YESNO;
    // SAFETY: both UTF-16 buffers are NUL-terminated and live for the entire call.
    #[allow(unsafe_code)]
    let answer = unsafe { MessageBoxW(null_mut(), text.as_ptr(), windows_sys::core::w!("OpenCode"),
        MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION) };
    if answer == IDYES {
        if !crate::servers::travelsky::prepare_credential_move() {
            super::notice("系统凭据库暂时不可用，已保留原凭据。迁移后可能需要重新登录。", false);
        }
        migration::start_data_migration(&target).map_err(io::Error::other)?;
    }
    std::process::exit(0)
}
