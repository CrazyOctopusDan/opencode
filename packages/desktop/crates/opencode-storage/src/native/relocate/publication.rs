//! The prepared pointer is consumed by the final same-volume rename. While it
//! still exists unchanged the new root never became authoritative. Never point
//! back to the old root after that rename, including after a failed first boot.
use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Location, invalid, location, plain, verify_root, write_new};

#[derive(Deserialize, Serialize)]
struct Journal {
    from: Option<Location>,
    next: Location,
}

pub const PENDING: &str = "migration.pending";

pub(super) type Publish = fn(&Path, &Path, bool) -> io::Result<()>;

pub(super) fn begin(home: &Path, from: Option<&Location>, next: &Location, publish: Publish) -> io::Result<()> {
    let prepared = home.join(format!(".location-{}.tmp", next.id));
    write_new(&prepared, &serde_json::to_vec(next)?)?;
    let tmp = home.join(format!(".migration-{}.tmp", next.id));
    let journal = Journal { from: from.cloned(), next: next.clone() };
    write_new(&tmp, &serde_json::to_vec(&journal)?)?;
    publish(&tmp, &home.join(PENDING), false)
}

pub(super) fn commit(
    home: &Path,
    from: Option<&Location>,
    next: &Location,
    stage: &Path,
    publish: Publish,
) -> io::Result<()> {
    write_new(&stage.join(".opencode-id"), next.id.as_bytes())?;
    verify_root(stage, &next.id)?;
    if next.root.try_exists()? || location(home)?.as_ref() != from {
        return Err(invalid(home, "storage changed during migration"));
    }
    let prepared = home.join(format!(".location-{}.tmp", next.id));
    plain(&prepared)?;
    if fs::read(&prepared)? != serde_json::to_vec(next)? {
        return Err(invalid(home, "prepared pointer changed"));
    }
    publish(stage, &next.root, false)?;
    verify_root(&next.root, &next.id)?;
    let required = home.join("location.required");
    if !required.try_exists()? {
        let tmp = home.join(format!(".required-{}.tmp", next.id));
        write_new(&tmp, next.id.as_bytes())?;
        publish(&tmp, &required, false)?;
    }
    publish(&prepared, &home.join("location.json"), from.is_some())?;
    // The pointer is committed. A blocked unlink must never be reported as a rollback.
    // Startup will recheck and retire the journal under the same exclusive locks.
    let _ = fs::remove_file(home.join(PENDING));
    Ok(())
}

enum Recovery {
    Committed,
    Unpublished,
    UndoFirstMarker,
}

fn interrupted(home: &Path, journal: &Journal) -> io::Result<Recovery> {
    let required = home.join("location.required");
    let missing = !home.join("location.json").try_exists()?;
    if !missing {
        let active = location(home)?;
        if active.as_ref() == Some(&journal.next) {
            return Ok(Recovery::Committed);
        }
        if active != journal.from {
            return Err(invalid(home, "unexpected pointer during migration recovery"));
        }
    } else if journal.from.is_some() || home.join(".opencode-id").try_exists()? {
        return Err(invalid(home, "original pointer missing during migration recovery"));
    }
    let candidate = home.join(format!(".location-{}.tmp", journal.next.id));
    plain(&candidate)?;
    if fs::read(&candidate)? != serde_json::to_vec(&journal.next)? {
        return Err(invalid(home, "cannot prove the new pointer is unpublished"));
    }
    if missing && required.try_exists()? {
        plain(&required)?;
        if fs::read(&required)? != journal.next.id.as_bytes() {
            return Err(invalid(home, "unrelated required marker during migration recovery"));
        }
        return Ok(Recovery::UndoFirstMarker);
    }
    Ok(Recovery::Unpublished)
}

/// Called only with the control directory locked exclusively. The journal never
/// authorizes opening, deleting or publishing any path from its contents.
pub fn recover(home: &Path) -> io::Result<()> {
    let file = home.join(PENDING);
    if !file.try_exists()? {
        return Ok(());
    }
    plain(&file)?;
    let journal: Journal = serde_json::from_slice(&fs::read(&file)?)?;
    if !journal.next.valid() {
        return Err(invalid(home, "invalid migration journal"));
    }
    match interrupted(home, &journal)? {
        Recovery::Committed => return fs::remove_file(file),
        Recovery::UndoFirstMarker => fs::remove_file(home.join("location.required"))?,
        Recovery::Unpublished => {}
    }
    fs::remove_file(file)?;
    // A crash here leaves only a tiny ignored candidate. No data tree is removed.
    let _ = fs::remove_file(home.join(format!(".location-{}.tmp", journal.next.id)));
    Ok(())
}
