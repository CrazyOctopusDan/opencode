use super::{probe, process, service};

/// Migration only stops a verified local service. An unknown registration, a
/// failed graceful shutdown or a replacement service leaves the old profile active.
pub(crate) fn stop(state: &std::path::Path) -> std::io::Result<()> {
    for name in ["service.json", "service-local.json"] {
        let file = state.join(name);
        if !file.try_exists()? { continue; }
        opencode_storage::native::relocate::plain(&file)?;
        let failure = || std::io::Error::other("无法确认本地后台服务已安全停止，请先手动停止服务后重试。");
        let info = probe::read_info(&file).ok_or_else(failure)?;
        let origin = probe::normalize_origin(&info.url).ok_or_else(failure)?;
        let url = url::Url::parse(&origin).map_err(|_| failure())?;
        if !matches!(url.host_str(), Some("127.0.0.1" | "[::1]")) || info.password.as_deref().is_none_or(str::is_empty) {
            return Err(failure());
        }
        let found = service::discover(&file, None).ok_or_else(failure)?;
        if found.pid != info.pid || !probe::read_info(&file).is_some_and(|v| probe::same_registration(&v, &info))
            || !process::terminate_graceful(info.pid) {
            return Err(failure());
        }
        for _ in 0..300 {
            if !process::is_alive(info.pid) { break; }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if process::is_alive(info.pid) {
            return Err(failure());
        }
        // Windows can deliver CTRL_BREAK without the CLI's normal unregister callback.
        // Only retire the exact registration whose authenticated process we just stopped.
        if file.try_exists()? {
            if !probe::read_info(&file).is_some_and(|v| probe::same_registration(&v, &info)) {
                return Err(failure());
            }
            std::fs::remove_file(&file)?;
        }
    }
    Ok(())
}
