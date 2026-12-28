//! Only app-owned paths can be remapped. Preserve Git metadata verbatim and keep
//! previous absolute roots so a second move can still resolve older attachments.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::{Location, Manifest, invalid, plain, project_folder, stage_error, write_new};

#[derive(Deserialize, Serialize, PartialEq)]
struct Paths {
    data: PathBuf,
    state: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    tmp: Option<PathBuf>,
}

#[derive(Deserialize, Serialize)]
struct History {
    version: u8,
    id: String,
    roots: Vec<Paths>,
}

fn read(file: &Path, id: &str) -> io::Result<Vec<Paths>> {
    plain(file)?;
    let history: History = serde_json::from_slice(&fs::read(file)?)?;
    if history.version != 1
        || history.id != id
        || id.len() != 32
        || !id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid(file, "历史路径映射与原数据目录不匹配。"));
    }
    for root in &history.roots {
        for path in [&root.data, &root.state].into_iter().chain(root.tmp.iter()) {
            if !path.is_absolute()
                || path.file_name().is_none_or(|name| !name.eq_ignore_ascii_case("opencode"))
                || path.components().any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return Err(invalid(file, "历史路径映射包含无效路径。"));
            }
            #[cfg(windows)]
            if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
            {
                return Err(invalid(file, "历史路径映射包含非本地路径。"));
            }
        }
    }
    Ok(history.roots)
}

/// These are old prefixes for lexical comparison only. Do not open the old
/// volume, which may be absent, or treat history as a source of destinations.
pub fn history(root: &Path) -> io::Result<Vec<(PathBuf, Option<PathBuf>)>> {
    let file = root.join("state/opencode/relocations.json");
    if !file.try_exists()? {
        return Ok(Vec::new());
    }
    let marker = root.join(".opencode-id");
    plain(&marker)?;
    let id = fs::read_to_string(marker)?;
    Ok(read(&file, id.trim())?.into_iter().map(|old| (old.data, old.tmp)).collect())
}

pub(super) fn save(
    stage: &Path,
    sources: &[(PathBuf, PathBuf)],
    expected: Option<&Location>,
    next: &Location,
) -> io::Result<()> {
    let state = stage.join("state/opencode");
    fs::create_dir_all(&state)?;
    let file = state.join("relocations.json");
    let mut roots = if file.try_exists()? {
        let previous = expected.ok_or_else(|| invalid(&file, "原数据目录缺少身份标记。"))?;
        let old = read(&file, &previous.id)?;
        // This is a private, verified copy. Never edit the original mapping.
        fs::remove_file(&file)?;
        old
    } else {
        Vec::new()
    };
    let source = |name: &str| sources.iter().find(|(_, to)| to == Path::new(name)).map(|(from, _)| from.clone());
    let previous = Paths {
        data: source("share/opencode").ok_or_else(|| invalid(stage, "missing data source"))?,
        state: source("state/opencode").ok_or_else(|| invalid(stage, "missing state source"))?,
        tmp: source("tmp/opencode").filter(|_| stage.join("tmp/opencode").is_dir()),
    };
    if !roots.contains(&previous) {
        roots.push(previous);
    }
    let history = History { version: 1, id: next.id.clone(), roots };
    write_new(&file, &serde_json::to_vec(&history)?)
}

pub(super) fn verify(
    db: &Connection,
    file: &Path,
    entries: &Manifest,
    sources: &[(PathBuf, PathBuf)],
) -> io::Result<()> {
    let error = |e: rusqlite::Error| stage_error("M-REF")(invalid(file, &e.to_string()));
    let table = |name: &str| {
        db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)", [name], |r| {
            r.get::<_, bool>(0)
        })
        .map_err(error)
    };
    // Project.resolve also persists ordinary Locations (e.g. the service config
    // directory) in project.worktree. Only VCS projects denote checkouts. The
    // worktree registry is authoritative even when project.vcs is absent.
    for (name, query) in [
        ("worktree", "SELECT directory FROM worktree"),
        ("project", "SELECT worktree FROM project WHERE vcs IS NOT NULL"),
    ] {
        if !table(name)? {
            continue;
        }
        let mut statement = db.prepare(query).map_err(error)?;
        let directories = statement.query_map([], |row| row.get::<_, String>(0)).map_err(error)?;
        for row in directories {
            let dir = PathBuf::from(row.map_err(error)?.to_lowercase());
            for (source, to) in sources {
                let key = PathBuf::from(source.to_string_lossy().to_lowercase());
                if dir.starts_with(&key) && !project_folder(to).is_some_and(|name| dir.starts_with(key.join(name))) {
                    return Err(stage_error("M-TREE")(invalid(source, "数据目录内登记了自定义工作树，已停止迁移。")));
                }
            }
        }
    }
    if table("blob_v2")? {
        let mut statement = db.prepare("SELECT hash, bytes FROM blob_v2").map_err(error)?;
        let mut rows = statement.query([]).map_err(error)?;
        while let Some(row) = rows.next().map_err(error)? {
            let hash: String = row.get(0).map_err(error)?;
            let bytes = u64::try_from(row.get::<_, i64>(1).map_err(error)?)
                .map_err(|_| stage_error("M-BLOB")(invalid(file, "附件大小无效。")))?;
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(stage_error("M-BLOB")(invalid(file, "附件摘要无效。")));
            }
            let path = Path::new("share/opencode/blobs").join(&hash);
            let matches = entries
                .get(&path)
                .and_then(Option::as_ref)
                .is_some_and(|content| content.bytes == bytes && rune_sha::hex_lower(&content.digest) == hash);
            if !matches {
                return Err(stage_error("M-BLOB")(invalid(file, "附件缺失或内容与数据库记录不符。")));
            }
        }
    }
    Ok(())
}
