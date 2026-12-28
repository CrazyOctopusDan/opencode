//! The normal quit path flushes settings and drafts. The helper is a fresh
//! invocation of this same executable and never starts Rune or opens the live DB.
use std::env;
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use opencode_storage::native::relocate::{self, Location, stage_error};
use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

use super::{PROFILE, check_saved, control, local, lock, notice, overlap, writable};

mod volume;
pub(super) use volume::check_destination;

const REQUEST: &str = "OPENCODE_MOVE_REQUEST";

#[derive(Serialize, Deserialize)]
struct Request {
    pid: u32,
    #[serde(default)]
    had_service_db: bool,
    from: Option<Location>,
    next: Location,
}

pub(super) fn nonce() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let random = u128::from_le_bytes(bytes);
    Ok(format!("{random:032x}"))
}

fn sources(root: Option<&Path>) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut paths = Vec::new();
    let home = rune::dirs::home_from(|key| env::var_os(key));
    for (var, fallback, name) in [
        ("XDG_DATA_HOME", ".local/share", "share"), ("XDG_CONFIG_HOME", ".config", "config"),
        ("XDG_STATE_HOME", ".local/state", "state"), ("XDG_CACHE_HOME", ".cache", "cache"),
    ] {
        let base = root.map(|dir| dir.join(name))
            .or_else(|| env::var_os(var).filter(|s| !s.is_empty()).map(PathBuf::from))
            .or_else(|| home.as_ref().map(|dir| dir.join(fallback)))
            .ok_or_else(|| io::Error::other("找不到原始用户目录"))?;
        local(&base)?;
        paths.push((base.join("opencode"), Path::new(name).join("opencode")));
    }
    check_saved(&paths[0].0, &paths[1].0, root.is_none(), true)?;
    if let Some(dir) = root {
        paths.push((dir.join("desktop"), "desktop".into()));
        paths.push((dir.join("tmp/opencode"), "tmp/opencode".into()));
    } else {
        let app = crate::dirs::app().ok_or_else(|| io::Error::other("无法确定原桌面目录"))?;
        if app.is_rooted() {
            return Err(io::Error::other("请先退出自定义 RUNE_DIRS_ROOT 环境再迁移。"));
        }
        // Windows previously co-located settings and configuration in the roaming profile.
        for (path, to) in [
            (app.data(), "desktop/data/rune-opencode"), (app.cache(), "desktop/cache/rune-opencode"),
            (app.logs(), "desktop/logs/rune-opencode"), (app.state(), "desktop/state/rune-opencode"),
        ] {
            paths.push((path.to_owned(), to.into()));
        }
        paths.push((app.config().join("plugins-override"), "desktop/config/rune-opencode/plugins-override".into()));
    }
    Ok(paths)
}

// Acquire exclusive handles only when recovery is needed. Normal launches are shared.
pub(super) fn recover(home: &Path) -> io::Result<()> {
    if home.join(relocate::PENDING).try_exists()? {
        let _desktop = lock(home, "desktop.lock", true)?;
        let _users = lock(home, "use.lock", true)?;
        relocate::recover(home)?;
    }
    Ok(())
}

fn destination(home: &Path, target: &Path) -> io::Result<()> {
    local(target)?;
    let parent = target.parent().ok_or_else(|| io::Error::other("目标路径无效"))?;
    if overlap(home, target) || target.file_name().is_none_or(|name| name != "OpenCodeData") {
        return Err(io::Error::other("请选择独立的新数据目录。"));
    }
    check_destination(parent, 0)?;
    if target.try_exists()? {
        return Err(io::Error::other("目标目录已存在，请另选一个文件夹，旧目录不会被覆盖。"));
    }
    writable(parent)
}

/// First launch only. The bootstrap owns both exclusive locks and has already
/// established that there is no legacy profile to migrate.
pub(super) fn initialize(home: &Path, target: &Path) -> io::Result<()> {
    destination(home, target)?;
    let next = Location { version: 1, root: target.to_owned(), id: nonce()? };
    let result = relocate::migrate(home, None, relocate::Source::New, &next, volume::create_private, publish);
    if result.is_err() {
        relocate::recover(home)?;
    }
    result
}

fn validate(home: &Path, root: Option<&Path>, target: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    destination(home, target).map_err(stage_error("M-TARGET"))?;
    let paths = sources(root).map_err(stage_error("M-SOURCE"))?;
    if root.is_some_and(|r| overlap(r, target))
        || paths.iter().any(|(dir, _)| overlap(dir, target))
    {
        return Err(io::Error::other("新位置不能和现有数据或引导目录重叠。"));
    }
    Ok(paths)
}

pub(crate) fn validate_data_location(target: &Path) -> Result<(), String> {
    let profile = PROFILE.get().ok_or("数据路径尚未初始化")?;
    if let Some(key) = profile.pinned {
        return Err(format!("{key} 固定了原数据位置。请先备份数据、解除覆盖并重新启动。"));
    }
    let paths = validate(&profile.home, profile.root(), target).map_err(|e| e.to_string())?;
    preflight(target, &paths).map_err(|e| e.to_string())
}

fn preflight(target: &Path, paths: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    let parent = target.parent().ok_or_else(|| io::Error::other("目标路径无效"))?;
    check_destination(parent, relocate::required_bytes(paths)?)
}

pub(crate) fn start_data_migration(target: &Path) -> Result<(), String> {
    let profile = PROFILE.get().ok_or("数据路径尚未初始化")?;
    let spawn = || -> io::Result<()> {
        let id = nonce()?;
        let file = profile.home.join(format!(".move-{id}.json"));
        let request = Request {
            pid: std::process::id(),
            had_service_db: sources(profile.root())?[0].0.join("opencode.db").try_exists()?,
            from: profile.location.clone(),
            next: Location { version: 1, root: target.to_owned(), id: id.clone() },
        };
        let mut handle = File::create_new(&file)?;
        handle.write_all(&serde_json::to_vec(&request)?)?;
        handle.sync_all()?;
        drop(handle);
        Command::new(env::current_exe()?).env(REQUEST, id).spawn()?;
        Ok(())
    };
    spawn().map_err(|e| format!("无法启动迁移助手。{e}"))
}

fn wait_for_exit(pid: u32) -> io::Result<()> {
    // SAFETY: the handle is only used for waiting, and closed once, including on timeout.
    #[allow(unsafe_code)]
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) { return Ok(()); }
            return Err(e);
        }
        let result = WaitForSingleObject(handle, 120_000);
        CloseHandle(handle);
        if result != WAIT_OBJECT_0 {
            return Err(io::Error::other("原窗口尚未完全退出，已取消迁移。"));
        }
    }
    Ok(())
}

fn wide(path: &Path) -> Vec<u16> {
    let path = path.as_os_str().encode_wide().map(|c| if c == 47 { 92 } else { c });
    r"\\?\".encode_utf16().chain(path).chain([0]).collect()
}

// Use same-volume, write-through moves only. Never replace an existing destination tree.
fn publish(from: &Path, to: &Path, replace: bool) -> io::Result<()> {
    let flags = MOVEFILE_WRITE_THROUGH | if replace { MOVEFILE_REPLACE_EXISTING } else { 0 };
    // SAFETY: local() restricted both paths to absolute drive paths; buffers outlive this call.
    #[allow(unsafe_code)]
    if unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn perform(id: &str) -> io::Result<PathBuf> {
    if id.len() != 32 || !id.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(io::Error::other("无效的迁移请求。"));
    }
    let home = control()?;
    let path = home.join(format!(".move-{id}.json"));
    relocate::plain(&path)?;
    let request: Request = serde_json::from_slice(&fs::read(&path)?)?;
    if request.next.id != id || request.next.version != 1 || request.pid == 0 {
        return Err(io::Error::other("迁移请求不匹配。"));
    }
    fs::remove_file(path)?;
    wait_for_exit(request.pid).map_err(stage_error("M-EXIT"))?;
    let _desktop = lock(&home, "desktop.lock", true).map_err(stage_error("M-WINDOW"))?;
    if home.join(relocate::PENDING).try_exists()? || relocate::location(&home)? != request.from {
        return Err(io::Error::other("数据路径已变更，请重新选择。"));
    }
    let mut selected = (home.file_name().is_some_and(|n| n == "data")).then_some(home.as_path());
    if let Some(active) = &request.from {
        local(&active.root)?;
        relocate::verify_root(&active.root, &active.id)?;
        selected = Some(&active.root);
    }
    let paths = validate(&home, selected, &request.next.root)?;
    let state = &paths[2].0;
    if state.try_exists()? {
        relocate::plain(state)?;
        crate::servers::sidecar::migration::stop(state).map_err(stage_error("M-STOP"))?;
    }
    // Any new CLI between stopping the service and taking this lock aborts the move.
    // These handles outlive BOTH renames, including the final location.json replacement.
    let _users = lock(&home, "use.lock", true).map_err(stage_error("M-USERS"))?;
    let _root = request.from.as_ref().map(|loc| lock(&loc.root, "use.lock", true))
        .transpose().map_err(stage_error("M-LOCK"))?;
    for name in ["service.json", "service-local.json"] {
        if state.join(name).try_exists()? {
            return Err(io::Error::other("本地服务尚未完全停止，迁移已取消。"));
        }
    }
    preflight(&request.next.root, &paths).map_err(stage_error("M-PREFLIGHT"))?;
    let source = relocate::Source::Existing { paths: &paths, had_service_db: request.had_service_db };
    if let Err(error) = relocate::migrate(
        &home, request.from.as_ref(), source, &request.next, volume::create_private, publish,
    ) {
        relocate::recover(&home)?;
        return Err(io::Error::other(format!(
            "{error}\n中断的副本可能仍在目标盘（.opencode-{}.partial 或 OpenCodeData），请保留并另选空目录重试。", request.next.id
        )));
    }
    Ok(request.next.root)
}

pub(super) fn run_if_requested() {
    let Some(id) = env::var_os(REQUEST) else { return };
    let path = match perform(&id.to_string_lossy()) {
        Ok(path) => path,
        Err(error) => {
            notice(&format!("迁移未完成，未切换数据位置。旧数据已保留。 {error}"), true);
            std::process::exit(1);
        }
    };
    notice(&format!("数据已迁移至 {}。旧数据已保留，Git 工作树仍在原址，请勿删除原目录。确定后重新启动。", path.display()), false);
    let restart = env::current_exe().and_then(|exe| Command::new(exe).env_remove(REQUEST).spawn());
    if let Err(e) = restart {
        notice(&format!("数据位置已切换，请手动重新打开 OpenCode。\n{e}"), true);
    }
    std::process::exit(0);
}
