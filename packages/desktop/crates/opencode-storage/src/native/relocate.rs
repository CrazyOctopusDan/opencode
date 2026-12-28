//! A stopped profile is copied to a new sibling of the destination. Nothing in the
//! source is opened for writing, even when SQLite needs to recover a WAL.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rune_sha::Sha256;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

mod publication;
mod references;
pub use publication::{PENDING, recover};
pub use references::history;

const MAIN: &str = "share/opencode/opencode.db";
const DESKTOP: &str = "desktop/data/rune-opencode/opencode.sqlite";
const REQUIRED: &str = ".opencode-db-required";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Location {
    pub version: u8,
    pub root: PathBuf,
    pub id: String,
}

impl Location {
    fn valid(&self) -> bool {
        self.version == 1 && self.root.is_absolute() && self.id.len() == 32
            && self.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    }
}

pub const FOLDERS: [&str; 6] = ["desktop", "state", "config", "share", "cache", "tmp"];

fn invalid(path: &Path, why: &str) -> io::Error {
    io::Error::other(format!("{} — {why}", path.display()))
}

/// Keep a short, path-free diagnostic ahead of the local error details. Support
/// and the Windows smoke test can identify the failing step without quoting paths.
pub fn stage_error(code: &'static str) -> impl Fn(io::Error) -> io::Error {
    move |error| io::Error::other(format!("[{code}] {error}"))
}

/// Refuse links, including Windows directory junctions, at every existing level.
pub fn plain(path: &Path) -> io::Result<()> {
    for part in path.ancestors() {
        check(part)?;
    }
    Ok(())
}

fn check(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(invalid(path, "reparse point"));
        }
    }
    if !meta.is_dir() && !meta.is_file() {
        return Err(invalid(path, "link or special file"));
    }
    Ok(meta)
}

pub fn location(home: &Path) -> io::Result<Option<Location>> {
    let file = home.join("location.json");
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if home.join("location.required").try_exists()? || home.join(".opencode-id").try_exists()? {
                return Err(invalid(&file, "missing storage pointer"));
            }
            return Ok(None);
        }
        other => { other?; }
    }
    plain(&file)?;
    let value: Location = serde_json::from_slice(&fs::read(&file)?)?;
    if !value.valid() {
        return Err(invalid(&file, "invalid storage pointer"));
    }
    Ok(Some(value))
}

pub fn verify_root(root: &Path, id: &str) -> io::Result<()> {
    let marker = root.join(".opencode-id");
    plain(&marker)?;
    if fs::read_to_string(&marker)?.trim() != id {
        return Err(invalid(root, "storage identity mismatch"));
    }
    for name in FOLDERS {
        let child = root.join(name);
        if !check(&child)?.is_dir() {
            return Err(invalid(&child, "expected directory"));
        }
    }
    verify_databases(root)
}

pub fn verify_databases(root: &Path) -> io::Result<()> {
    for (flag, database) in [(REQUIRED, MAIN), (".opencode-desktop-required", DESKTOP)] {
        if root.join(flag).try_exists()? {
            let file = root.join(database);
            plain(&file)?;
            if !file.is_file() || file.metadata()?.len() < 100 {
                return Err(invalid(&file, "原有数据库不完整，已停止启动。"));
            }
        }
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn reader(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ denies writers and delete/rename, even for legacy versions
        // which didn't participate in the fixed profile lock.
        options.share_mode(1).custom_flags(0x0020_0000);
    }
    options.open(path).map_err(|e| invalid(path, &e.to_string()))
}

fn hash(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = reader(path)?;
    let mut sha = Sha256::new();
    let mut buf = [0; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(sha.finalize()),
            Ok(n) => sha.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[derive(Eq, PartialEq)]
struct Content {
    digest: [u8; 32],
    bytes: u64,
}

type Manifest = BTreeMap<PathBuf, Option<Content>>;

// User projects retain their absolute paths and directory-based IDs. This includes
// Rune's onboarding project, where the user may have added files or initialized Git.
fn project_folder(root: &Path) -> Option<&'static str> {
    if root == Path::new("share/opencode") {
        return Some("worktree");
    }
    (root == Path::new("desktop")).then_some("documents")
}

fn inventory(
    source: &Path,
    relative: &Path,
    visit: &mut dyn FnMut(&Path, &Path, &fs::Metadata) -> io::Result<()>,
    roots: &[(PathBuf, PathBuf)],
) -> io::Result<()> {
    let meta = check(source)?;
    if source.file_name().is_some_and(|name| name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".hg")) {
        return Err(invalid(source, "数据目录内有版本库或工作树，已保留原址并停止迁移。"));
    }
    if meta.is_dir() {
        visit(source, relative, &meta)?;
        for child in fs::read_dir(source)? {
            let child = child?;
            // Windows nests Cache and Logs under state. Each explicitly mapped
            // subtree belongs only at its new location, never in both places.
            let path = child.path();
            if roots.iter().any(|(dir, _)| dir == &path) { continue; }
            if project_folder(relative).is_some_and(|name| child.file_name().eq_ignore_ascii_case(name)) {
                continue;
            }
            inventory(&path, &relative.join(child.file_name()), visit, roots)?;
        }
        return Ok(());
    }
    visit(source, relative, &meta)
}

fn record(source: &Path, relative: &Path, meta: &fs::Metadata, entries: &mut Manifest, guards: &mut Vec<File>) -> io::Result<()> {
    if meta.is_dir() {
        entries.insert(relative.to_owned(), None);
        return Ok(());
    }
    let name = source.file_name().unwrap_or_default().to_string_lossy();
    let base = ["-wal", "-shm", "-journal", "-boot"].iter()
        .find_map(|suffix| name.strip_suffix(suffix)).unwrap_or(&name);
    if database(base) {
        guards.push(reader(source)?);
        if name.ends_with("-wal") && meta.len() != 0 && !source.with_file_name(base).is_file() {
            return Err(invalid(source, "WAL without database"));
        }
        // SQLite reconstructs this process-local shared index from the verified WAL.
        if name.ends_with("-shm") {
            return Ok(());
        }
    }
    if entries.insert(relative.to_owned(), Some(Content { digest: hash(source)?, bytes: meta.len() })).is_some() {
        return Err(invalid(source, "duplicate destination"));
    }
    Ok(())
}

fn database(name: &str) -> bool {
    name.starts_with("opencode") && (name.ends_with(".sqlite") || name.ends_with(".db"))
}

fn verify_sqlite(file: &Path, entries: &Manifest, sources: &[(PathBuf, PathBuf)]) -> io::Result<()> {
    let code = if file.ends_with(DESKTOP) { "M-RUNESQL" } else if file.ends_with(MAIN) { "M-MAINSQL" } else { "M-SQL" };
    let error = |e: rusqlite::Error| stage_error(code)(invalid(file, &e.to_string()));
    let mut wal = file.as_os_str().to_owned();
    wal.push("-wal");
    let size = match fs::metadata(wal) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    if file.metadata()?.len() < 100 {
        return Err(stage_error("M-SIZE")(invalid(file, "incomplete database")));
    }
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(error)?;
    db.execute_batch("PRAGMA temp_store=MEMORY; PRAGMA trusted_schema=OFF").map_err(error)?;
    let page: u32 = db.query_row("PRAGMA page_size", [], |r| r.get(0)).map_err(error)?;
    // SQLite can discard a damaged tail and still report integrity_check = ok.
    // Require a complete checkpoint of every frame in our private copy. Reject
    // ambiguous reused WAL tails rather than silently moving an older snapshot.
    let (busy, pages, copied): (i64, i64, i64) = db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    }).map_err(error)?;
    if busy != 0 || pages != copied || (size > 0 && (pages < 0 || size != 32 + pages as u64 * (u64::from(page) + 24))) {
        let code = if file.ends_with(DESKTOP) { "M-RUNEWAL" } else if file.ends_with(MAIN) { "M-MAINWAL" } else { "M-WAL" };
        return Err(stage_error(code)(invalid(file, "incomplete WAL checkpoint")));
    }
    let result: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0)).map_err(error)?;
    if result != "ok" {
        return Err(stage_error("M-CHECK")(invalid(file, &result)));
    }
    if db.prepare("PRAGMA foreign_key_check").map_err(error)?.exists([]).map_err(error)? {
        return Err(stage_error("M-FK")(invalid(file, "数据库外键校验失败。")));
    }
    if file.ends_with(MAIN) {
        references::verify(&db, file, entries, sources)?;
    }
    db.close().map_err(|(_, e)| error(e))
}

fn walk(sources: &[(PathBuf, PathBuf)], mut visit: impl FnMut(&Path, &Path, &fs::Metadata) -> io::Result<()>) -> io::Result<()> {
    for (source, relative) in sources {
        if relative.components().any(|c| !matches!(c, std::path::Component::Normal(_))) || relative.as_os_str().is_empty() {
            return Err(invalid(relative, "invalid profile folder"));
        }
        match fs::symlink_metadata(source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => { result?; }
        }
        plain(source)?;
        inventory(source, relative, &mut visit, sources)?;
    }
    Ok(())
}

pub fn required_bytes(sources: &[(PathBuf, PathBuf)]) -> io::Result<u64> {
    let mut bytes = 0u64;
    walk(sources, |_, path, meta| {
        // Allow a full additional WAL worth of growth during checkpoint.
        let size = meta.len().max(1).div_ceil(4096).saturating_mul(4096);
        bytes = bytes.saturating_add(size);
        if path.as_os_str().to_string_lossy().ends_with("-wal") {
            bytes = bytes.saturating_add(size);
        }
        Ok(())
    })?;
    Ok(bytes)
}

fn scan(sources: &[(PathBuf, PathBuf)], guards: &mut Vec<File>) -> io::Result<Manifest> {
    let mut entries = Manifest::new();
    walk(sources, |source, relative, meta| record(source, relative, meta, &mut entries, guards))?;
    Ok(entries)
}

pub enum Source<'a> {
    New,
    Existing { paths: &'a [(PathBuf, PathBuf)], had_service_db: bool },
}

/// The caller holds the control and current root locks for this entire transaction.
/// Only the final same-volume pointer replacement commits the new location.
pub fn migrate(
    home: &Path,
    expected: Option<&Location>,
    source: Source<'_>,
    next: &Location,
    create_private: fn(&Path) -> io::Result<()>,
    publish: fn(&Path, &Path, bool) -> io::Result<()>,
) -> io::Result<()> {
    if !next.valid() || expected.is_some_and(|old| old.id == next.id) {
        return Err(invalid(home, "invalid destination identity"));
    }
    let (sources, had_service_db) = match source {
        Source::New if expected.is_none() => (&[][..], false),
        Source::New => return Err(invalid(home, "existing profile")),
        Source::Existing { paths, had_service_db } if !paths.is_empty() => (paths, had_service_db),
        Source::Existing { .. } => return Err(invalid(home, "missing storage source")),
    };
    if let Some(old) = expected {
        verify_root(&old.root, &old.id)?;
    }
    let parent = next.root.parent().ok_or_else(|| invalid(&next.root, "missing parent"))?;
    plain(parent)?;
    if next.root.try_exists()? || location(home)?.as_ref() != expected {
        return Err(invalid(&next.root, "destination exists or storage location changed"));
    }
    let stage = parent.join(format!(".opencode-{}.partial", next.id));
    let mut guards = Vec::new();
    let entries = scan(sources, &mut guards).map_err(stage_error("M-SCAN"))?;
    if !sources.is_empty() && !entries.get(Path::new(DESKTOP)).is_some_and(Option::is_some) {
        return Err(stage_error("M-DESKTOP")(invalid(home, "desktop settings database missing")));
    }
    let main = entries.get(Path::new(MAIN)).is_some_and(Option::is_some);
    if !main && (had_service_db || expected.map_or(home, |old| &old.root).join(REQUIRED).try_exists()?) {
        return Err(stage_error("M-DB")(invalid(home, "原服务数据库缺失，未迁移。")));
    }
    publication::begin(home, expected, next, publish).map_err(stage_error("M-JOURNAL"))?;
    create_private(&stage).map_err(stage_error("M-ACL"))?;
    for name in FOLDERS {
        fs::create_dir(stage.join(name))?;
    }
    // Check registered worktrees against the recovered main DB before copying
    // any application subtrees. A nonstandard checkout under them blocks the move.
    let main_file = |path: &Path| path == Path::new(MAIN) || path == Path::new("share/opencode/opencode.db-wal")
        || path == Path::new("share/opencode/opencode.db-journal");
    if main {
        fs::create_dir_all(stage.join("share/opencode"))?;
        for (relative, content) in &entries {
            if main_file(relative) {
                copy(&stage, sources, relative, content.as_ref()).map_err(stage_error("M-MAIN"))?;
            }
        }
        verify_sqlite(&stage.join(MAIN), &entries, sources)?;
    }
    for (relative, content) in &entries {
        if !main || !main_file(relative) {
            copy(&stage, sources, relative, content.as_ref()).map_err(stage_error("M-COPY"))?;
        }
    }
    for (relative, content) in &entries {
        if relative != Path::new(MAIN) && content.is_some() && relative.file_name().and_then(|s| s.to_str()).is_some_and(database) {
            verify_sqlite(&stage.join(relative), &entries, sources)?;
        }
    }
    if scan(sources, &mut Vec::new()).map_err(stage_error("M-RESCAN"))? != entries {
        return Err(stage_error("M-CHANGED")(invalid(home, "source changed during migration")));
    }
    if !sources.is_empty() {
        references::save(&stage, sources, expected, next).map_err(stage_error("M-HISTORY"))?;
        write_new(&stage.join(".opencode-desktop-required"), &[])?;
    }
    if main {
        write_new(&stage.join(REQUIRED), &[])?;
    }
    publication::commit(home, expected, next, &stage, publish).map_err(stage_error("M-PUBLISH"))
}

fn copy(stage: &Path, sources: &[(PathBuf, PathBuf)], relative: &Path, content: Option<&Content>) -> io::Result<()> {
    let path = stage.join(relative);
    let Some(content) = content else {
        return fs::create_dir_all(&path);
    };
    let (source, prefix) = sources.iter().find(|(_, prefix)| relative.starts_with(prefix))
        .ok_or_else(|| invalid(relative, "unknown profile folder"))?;
    let original = source.join(relative.strip_prefix(prefix).map_err(io::Error::other)?);
    let mut output = File::create_new(&path)?;
    io::copy(&mut reader(&original)?, &mut output)?;
    output.sync_all()?;
    drop(output);
    // Blob-store files are deliberately read-only. Only carry this flag over,
    // never the old volume's ACL or owner.
    if relative.starts_with("share/opencode/blobs") {
        let mut permissions = path.metadata()?.permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions)?;
    }
    if hash(&path)? != content.digest {
        return Err(invalid(&path, "copy verification failed"));
    }
    Ok(())
}
