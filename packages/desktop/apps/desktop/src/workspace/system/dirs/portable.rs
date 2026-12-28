//! The bootstrap directory never moves. Desktop and every CLI process keep its
//! use.lock open before reading location.json, including during a service restart.
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::OnceLock;

use opencode_storage::native::relocate::{self, Location};
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_ICONINFORMATION, MessageBoxW};

mod first_run;
mod migration;
pub(crate) use migration::{start_data_migration, validate_data_location};

struct Profile {
    home: PathBuf,
    id: Option<String>,
    location: Option<Location>,
    pinned: Option<&'static str>,
    // Live from before path resolution until process exit, even during a slow final DB flush.
    _handles: Vec<File>,
}

static PROFILE: OnceLock<Profile> = OnceLock::new();

pub(crate) fn credential_profile() -> Option<(String, PathBuf, &'static str)> {
    let profile = PROFILE.get()?;
    let generation = profile.location.as_ref().map_or("default", |loc| loc.id.as_str());
    Some((format!("sidecar:{}:{:?}", profile.id.as_ref()?, profile.home), profile.home.join("credential.upgrade"), generation))
}

pub(crate) fn legacy_storage() -> bool {
    PROFILE.get().is_none_or(|p| p.root().is_none())
}

pub(crate) fn data_location() -> PathBuf {
    PROFILE.get().and_then(Profile::root).map(Path::to_owned).or_else(super::data).unwrap_or_default()
}

fn local(path: &Path) -> io::Result<()> {
    if !path.is_absolute() || !matches!(path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || path.components().any(|p| matches!(p, Component::ParentDir)) {
        return Err(io::Error::other(format!("请选择本地盘的绝对路径。{}", path.display())));
    }
    Ok(())
}

fn overlap(a: &Path, b: &Path) -> bool {
    let left = PathBuf::from(a.to_string_lossy().to_lowercase());
    let right = PathBuf::from(b.to_string_lossy().to_lowercase());
    left.starts_with(&right) || right.starts_with(&left)
}

fn installed_home() -> io::Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).ok_or_else(|| io::Error::other("无法确定本地应用目录"))?;
    Ok(PathBuf::from(local).join("OpenCode-Sapphire"))
}

fn control() -> io::Result<PathBuf> {
    let exe = env::current_exe()?;
    let data = exe.with_file_name("data");
    let home = if data.try_exists()? || exe.with_file_name("opencode-portable").try_exists()? {
        data
    } else {
        let path = installed_home()?;
        local(&path)?;
        if !path.try_exists()? {
            fs::create_dir(&path)?;
        }
        path
    };
    local(&home)?;
    relocate::plain(&home)?;
    Ok(home)
}

fn lock(folder: &Path, name: &str, exclusive: bool) -> io::Result<File> {
    let path = folder.join(name);
    if path.try_exists()? {
        relocate::plain(&path)?;
    }
    let mut open = OpenOptions::new();
    open.read(true).write(true).create(true).truncate(false).custom_flags(0x0020_0000);
    open.share_mode(if exclusive { 0 } else { 3 });
    open.open(&path).map_err(|e| io::Error::other(format!(
        "数据正在使用或无法锁定，请退出其他 OpenCode 实例、CLI 并检查目录权限。{} ({e})", folder.display()
    )))
}

fn writable(path: &Path) -> io::Result<()> {
    relocate::plain(path)?;
    let probe = path.join(format!(".write-{}", migration::nonce()?));
    let mut file = File::create_new(&probe)?;
    file.write_all(b"1")?;
    file.sync_all()?;
    drop(file);
    fs::remove_file(probe)
}

const OVERRIDES: [&str; 4] = ["OPENCODE_DB", "OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG", "OPENCODE_TEST_HOME"];

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().replace('/', "\\").to_lowercase() == b.to_string_lossy().replace('/', "\\").to_lowercase()
}

fn check_overrides(data: &Path, config: &Path, value: impl Fn(&str) -> Option<PathBuf>) -> io::Result<()> {
    for key in &OVERRIDES[..3] {
        let Some(path) = value(key).filter(|p| !p.as_os_str().is_empty()) else { continue };
        let conflict = match *key {
            "OPENCODE_DB" => {
                let file = data.join(&path);
                path != Path::new(":memory:") && !same_path(&file, &data.join("opencode.db"))
                    && file.try_exists()? && file.metadata()?.len() > 0
            }
            "OPENCODE_CONFIG_DIR" => !same_path(&path, config) && path.try_exists()? && fs::read_dir(path)?.next().is_some(),
            _ => path.try_exists()?,
        };
        if conflict {
            return Err(io::Error::other(format!("{key} 指向已有数据库或配置。请先备份并确认原数据，再解除覆盖。")));
        }
    }
    Ok(())
}

fn check_saved(data: &Path, config: &Path, legacy: bool, migrating: bool) -> io::Result<()> {
    check_overrides(data, config, |key| env::var_os(key).map(PathBuf::from))?;
    for name in ["service.json", "service-local.json"] {
        let file = config.join(name);
        if !file.try_exists()? { continue; }
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(file)?)?;
        if let Some(vars) = saved.get("env").and_then(serde_json::Value::as_object) {
            let saved_path = |key: &str| vars.iter().find(|(k, _)| k.eq_ignore_ascii_case(key))
                .and_then(|(_, v)| v.as_str()).filter(|s| !s.is_empty()).map(PathBuf::from);
            check_overrides(data, config, saved_path)?;
            if migrating {
                for key in ["OPENCODE_DB", "OPENCODE_CONFIG_DIR"] {
                    if let Some(path) = saved_path(key)
                        && path.is_absolute() && (same_path(&path, config) || same_path(&path, &data.join("opencode.db"))) {
                        return Err(io::Error::other(format!("服务配置中的 {key} 固定了旧位置。请解除覆盖后再迁移。")));
                    }
                }
            }
            if legacy {
                // Installed builds could override the server independently of the desktop.
                for (key, original) in [("XDG_DATA_HOME", data), ("XDG_CONFIG_HOME", config)] {
                    let Some(folder) = saved_path(key).map(|base| base.join("opencode")) else { continue };
                    if !same_path(&folder, original) && folder.try_exists()? && fs::read_dir(folder)?.next().is_some() {
                        return Err(io::Error::other(format!("服务的 {key} 指向另一份数据，请备份并整合后再迁移。")));
                    }
                }
            }
        }
    }
    Ok(())
}

impl Profile {
    fn root(&self) -> Option<&Path> {
        if let Some(location) = &self.location {
            return Some(&location.root);
        }
        (self.home.file_name()? == "data").then_some(&self.home)
    }

    fn open() -> io::Result<Self> {
        let home = control()?;
        migration::recover(&home)?;
        first_run::prepare(&home)?;
        let mut handles = vec![lock(&home, "desktop.lock", false)?, lock(&home, "use.lock", false)?];
        if home.join(relocate::PENDING).try_exists()? || home.join("desktop.json").try_exists()? {
            return Err(io::Error::other("请恢复原始桌面引导目录后重新启动。"));
        }
        let file = home.join("profile.id");
        let id = if file.try_exists()? {
            relocate::plain(&file)?;
            let id = fs::read_to_string(file)?;
            if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                return Err(io::Error::other("桌面配置标识无效，请恢复原始引导目录。"));
            }
            Some(id)
        } else { None };
        let location = relocate::location(&home)?;
        if let Some(target) = &location {
            local(&target.root)?;
            if overlap(&home, &target.root) {
                return Err(io::Error::other("数据位置与引导目录重叠"));
            }
            relocate::plain(&target.root)?;
            handles.push(lock(&target.root, "use.lock", false)?);
            relocate::verify_root(&target.root, &target.id)?;
        }
        let pinned = ["OPENCODE_DB", "OPENCODE_CONFIG_DIR"].into_iter()
            .find(|key| env::var_os(key).is_some_and(|path| Path::new(&path).is_absolute() && Path::new(&path).exists()));
        Ok(Self { home, id, location, pinned, _handles: handles })
    }

    fn prepare(&self) -> io::Result<()> {
        let Some(root) = self.root() else {
            // An installed copy keeps its previous profile until the user migrates it.
            #[allow(unsafe_code)]
            unsafe {
                env::remove_var("OPENCODE_PORTABLE_HOME");
                env::remove_var("OPENCODE_PORTABLE_ROOT");
            }
            return Ok(());
        };
        check_saved(&root.join("share/opencode"), &root.join("config/opencode"), false, false)?;
        if self.location.is_none() {
            relocate::verify_databases(root)?;
        }
        crate::tabs::relocated::initialize(root)?;
        for folder in relocate::FOLDERS {
            let dir = root.join(folder);
            if self.location.is_none() && !dir.try_exists()? {
                fs::create_dir(&dir)?;
            }
            writable(&dir)?;
        }
        // SAFETY: called during Windows bootstrap before Rune or the sidecar starts.
        #[allow(unsafe_code)]
        unsafe {
            for key in OVERRIDES {
                env::remove_var(key);
            }
            env::set_var("OPENCODE_PORTABLE_HOME", &self.home);
            env::set_var("OPENCODE_PORTABLE_ROOT", root);
            for (key, folder) in [
                ("RUNE_DIRS_ROOT", "desktop"), ("XDG_STATE_HOME", "state"),
                ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "share"),
                ("XDG_CACHE_HOME", "cache"), ("TEMP", "tmp"), ("TMP", "tmp"), ("TMPDIR", "tmp"),
                ("BUN_TMPDIR", "tmp"), ("BUN_INSTALL_CACHE_DIR", "cache/opencode/bun"),
                ("NPM_CONFIG_CACHE", "cache/opencode/npm-cache"),
            ] {
                env::set_var(key, root.join(folder));
            }
        }
        Ok(())
    }
}

fn notice(message: &str, failure: bool) {
    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    let icon = if failure { MB_ICONERROR } else { MB_ICONINFORMATION };
    // SAFETY: both buffers remain NUL-terminated and live for this synchronous dialog.
    #[allow(unsafe_code)]
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), windows_sys::core::w!("OpenCode"), icon) };
}

pub(crate) fn prepare_portable() {
    migration::run_if_requested();
    match Profile::open().and_then(|profile| profile.prepare().map(|()| profile)) {
        Ok(profile) => {
            PROFILE.set(profile).ok();
            if let Err(error) = first_run::move_before_launch() {
                notice(&format!("迁移未启动，原数据位置未变。\n{error}"), true);
                std::process::exit(1);
            }
        }
        Err(error) => {
            notice(&format!("数据目录不可用，已停止启动。请检查原磁盘、存放位置和写入权限。\n{error}"), true);
            std::process::exit(1);
        }
    }
}
