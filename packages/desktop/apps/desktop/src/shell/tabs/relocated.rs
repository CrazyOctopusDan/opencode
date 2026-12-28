//! Local draft paths saved before a stopped Windows data move. The server restores
//! sessions separately. Drafts have no server-side record to refresh their location.
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use opencode_kit::servers::ServerKey;

struct Source {
    old: PathBuf,
    new: PathBuf,
    scratch: bool,
}

// The bootstrap locks this profile until exit. Changing it requires a restart.
static SOURCES: OnceLock<Vec<Source>> = OnceLock::new();

pub(crate) fn initialize(root: &Path) -> std::io::Result<()> {
    let mut sources = Vec::new();
    for (data, tmp) in opencode_storage::native::relocate::history(root)? {
        sources.push(Source { old: data.join("scratch"), new: root.join("share").join("opencode").join("scratch"), scratch: true });
        if let Some(tmp) = tmp {
            for name in ["uploads", "images", "videos"] {
                sources.push(Source { old: tmp.join(name), new: root.join("tmp").join("opencode").join(name), scratch: false });
            }
        }
    }
    SOURCES.set(sources).map_err(|_| std::io::Error::other("数据目录重复初始化"))
}

pub(crate) fn path(server: &ServerKey, input: &str) -> Option<String> {
    let sources = SOURCES.get()?;
    if sources.is_empty() || !crate::servers::runtime::is_local_sidecar(server) {
        return None;
    }
    let file = Path::new(input);
    if !file.is_absolute() || file.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    sources.iter().find_map(|source| {
        // Compare Windows components rather than string prefixes, preserving the original filename.
        let mut rest = file.components();
        for part in source.old.components() {
            if !part.as_os_str().eq_ignore_ascii_case(rest.next()?.as_os_str()) {
                return None;
            }
        }
        let tail = rest.as_path();
        if tail.components().any(|c| !matches!(c, Component::Normal(_))) || tail.to_str()?.contains(':') {
            return None;
        }
        let first = tail.components().next()?.as_os_str();
        if source.scratch && !opencode_kit::path::is_scratch(source.old.join(first).to_str()?) {
            return None;
        }
        source.new.join(tail).to_str().map(|s| s.replace('/', "\\"))
    })
}
