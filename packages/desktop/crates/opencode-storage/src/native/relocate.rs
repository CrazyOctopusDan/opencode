//! A stopped profile is copied to a new sibling of the destination. Nothing in the
//! source is opened for writing, even when SQLite needs to recover a WAL.
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use rune_sha::Sha256;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Location {
    pub version: u8,
    pub root: PathBuf,
    pub id: String,
}

pub const FOLDERS: [&str; 6] = ["desktop", "state", "config", "share", "cache", "tmp"];

fn invalid(path: &Path, why: &str) -> io::Error {
    io::Error::other(format!("{} — {why}", path.display()))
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
    if value.version != 1 || !value.root.is_absolute() || value.id.len() != 32
        || !value.id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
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

type Manifest = BTreeMap<PathBuf, Option<[u8; 32]>>;

fn inventory(
    source: &Path,
    relative: &Path,
    entries: &mut Manifest,
    guards: &mut Vec<File>,
    roots: &[(PathBuf, PathBuf)],
) -> io::Result<()> {
    let meta = check(source)?;
    if meta.is_dir() {
        entries.insert(relative.to_owned(), None);
        for child in fs::read_dir(source)? {
            let child = child?;
            // Windows nests Cache and Logs under state. Each explicitly mapped
            // subtree belongs only at its new location, never in both places.
            let path = child.path();
            if roots.iter().any(|(dir, _)| dir == &path) { continue; }
            inventory(&path, &relative.join(child.file_name()), entries, guards, roots)?;
        }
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
    if entries.insert(relative.to_owned(), Some(hash(source)?)).is_some() {
        return Err(invalid(source, "duplicate destination"));
    }
    Ok(())
}

fn database(name: &str) -> bool {
    name.starts_with("opencode") && (name.ends_with(".sqlite") || name.ends_with(".db"))
}

fn verify_sqlite(file: &Path) -> io::Result<()> {
    let error = |e: rusqlite::Error| invalid(file, &e.to_string());
    let mut wal = file.as_os_str().to_owned();
    wal.push("-wal");
    let size = match fs::metadata(wal) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
        Err(e) => return Err(e),
    };
    if file.metadata()?.len() < 100 {
        return Err(invalid(file, "incomplete database"));
    }
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(error)?;
    let page: u32 = db.query_row("PRAGMA page_size", [], |r| r.get(0)).map_err(error)?;
    // SQLite can discard a damaged tail and still report integrity_check = ok.
    // Require a complete checkpoint of every frame in our private copy. Reject
    // ambiguous reused WAL tails rather than silently moving an older snapshot.
    let (busy, pages, copied): (i64, i64, i64) = db.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    }).map_err(error)?;
    if busy != 0 || pages != copied || (size > 0 && (pages < 0 || size != 32 + pages as u64 * (u64::from(page) + 24))) {
        return Err(invalid(file, "incomplete WAL checkpoint"));
    }
    let result: String = db.query_row("PRAGMA integrity_check(1)", [], |r| r.get(0)).map_err(error)?;
    if result != "ok" {
        return Err(invalid(file, &result));
    }
    db.close().map_err(|(_, e)| error(e))
}

fn scan(sources: &[(PathBuf, PathBuf)], guards: &mut Vec<File>) -> io::Result<Manifest> {
    let mut entries = Manifest::new();
    for (source, relative) in sources {
        if relative.components().any(|c| !matches!(c, std::path::Component::Normal(_))) || relative.as_os_str().is_empty() {
            return Err(invalid(relative, "invalid profile folder"));
        }
        match fs::symlink_metadata(source) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            result => { result?; }
        }
        plain(source)?;
        inventory(source, relative, &mut entries, guards, sources)?;
    }
    Ok(entries)
}

/// The caller holds the control and current root locks for this entire transaction.
/// Only the final same-volume pointer replacement commits the new location.
pub fn migrate(
    home: &Path,
    expected: Option<&Location>,
    sources: &[(PathBuf, PathBuf)],
    next: &Location,
    publish: fn(&Path, &Path, bool) -> io::Result<()>,
) -> io::Result<()> {
    let parent = next.root.parent().ok_or_else(|| invalid(&next.root, "missing parent"))?;
    plain(parent)?;
    if next.root.try_exists()? || location(home)?.as_ref() != expected {
        return Err(invalid(&next.root, "destination exists or storage location changed"));
    }
    let stage = parent.join(format!(".opencode-{}.partial", next.id));
    let mut guards = Vec::new();
    let entries = scan(sources, &mut guards)?;
    if !entries.iter().any(|(p, hash)| hash.is_some() && p.ends_with("desktop/data/rune-opencode/opencode.sqlite")) {
        return Err(invalid(home, "desktop settings database missing"));
    }
    fs::create_dir(&stage)?;
    for name in FOLDERS {
        fs::create_dir(stage.join(name))?;
    }
    for (relative, digest) in &entries {
        let path = stage.join(relative);
        let Some(digest) = digest else {
            fs::create_dir_all(&path)?;
            continue;
        };
        let (source, prefix) = sources.iter().find(|(_, prefix)| relative.starts_with(prefix))
            .ok_or_else(|| invalid(relative, "unknown profile folder"))?;
        let original = source.join(relative.strip_prefix(prefix).map_err(io::Error::other)?);
        let mut output = File::create_new(&path)?;
        io::copy(&mut reader(&original)?, &mut output)?;
        output.sync_all()?;
        drop(output);
        if hash(&path)? != *digest {
            return Err(invalid(&path, "copy verification failed"));
        }
    }
    for (relative, digest) in &entries {
        if digest.is_some() && relative.file_name().and_then(|s| s.to_str()).is_some_and(database) {
            verify_sqlite(&stage.join(relative))?;
        }
    }
    if scan(sources, &mut Vec::new())? != entries {
        return Err(invalid(home, "source changed during migration"));
    }
    write_new(&stage.join(".opencode-id"), next.id.as_bytes())?;
    verify_root(&stage, &next.id)?;
    let pending = home.join(format!(".location-{}.tmp", next.id));
    write_new(&pending, &serde_json::to_vec(next)?)?;
    if next.root.try_exists()? || location(home)?.as_ref() != expected {
        return Err(invalid(home, "storage changed during migration"));
    }
    publish(&stage, &next.root, false)?;
    verify_root(&next.root, &next.id)?;
    let marker = home.join("location.required");
    let first = !marker.try_exists()?;
    if first {
        let staged_marker = home.join(format!(".required-{}.tmp", next.id));
        write_new(&staged_marker, b"1")?;
        publish(&staged_marker, &marker, false)?;
    }
    let result = publish(&pending, &home.join("location.json"), expected.is_some());
    if first && result.is_err() {
        fs::remove_file(marker)?;
    }
    result
}
