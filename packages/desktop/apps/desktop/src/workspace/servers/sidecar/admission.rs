//! Credential checks run off the UI thread. Keep a fixed diagnostic code only,
//! never a path, command line, child stderr or service registration contents.
use std::sync::Mutex;

use opencode_kit::client::Server;

use super::version_notice::{RestartError, classify_restart_error};
use super::{current, probe, registration_file_cached};

static FAILURE: Mutex<Option<&'static str>> = Mutex::new(None);

pub(super) fn failed(error: &str) {
    let code = match classify_restart_error(error) {
        RestartError::CliNotFound | RestartError::NoBundled => "LOCAL-CLI-MISSING",
        RestartError::TimedOut => "LOCAL-START-TIMEOUT",
        RestartError::StartFailed => "LOCAL-START-FAILED",
        RestartError::StopFailed => "LOCAL-STOP-FAILED",
        RestartError::IncompatibleProtocol => "LOCAL-VERSION-MISMATCH",
        RestartError::Detail(text) if text.contains("Cannot initialize OpenCode storage")
            || text.contains("Cannot lock storage") => "LOCAL-STORAGE",
        RestartError::Detail(text) if text.contains("Managed service port") => "LOCAL-PORT",
        RestartError::Detail(text) if text.contains("CLI stage") || text.contains("CLI to stage")
            || text.contains("Cannot stage") => "LOCAL-CLI-STAGING",
        RestartError::Detail(_) => "LOCAL-START-FAILED",
    };
    *FAILURE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(code);
    eprintln!("opencode-rune: {code}");
}

pub(super) fn connected() {
    *FAILURE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

pub(crate) fn failure() -> Option<&'static str> {
    *FAILURE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Called off the UI thread. A loopback URL alone is not authority to receive a company password.
pub(crate) fn registered_local(server: &Server) -> bool {
    let Some(info) = registration_file_cached().and_then(|file| probe::read_info(&file)) else { return false };
    server.is_local() && server.auth_header().is_some()
        && probe::normalize_origin(&info.url).as_deref() == Some(server.base.as_str())
        && probe::auth_header(info.password.as_deref()).as_deref() == server.auth_header()
        && current().is_none_or(|cur| cur.base == server.base && cur.auth_header() == server.auth_header())
}
