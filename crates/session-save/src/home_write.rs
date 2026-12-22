//! Writes into a home folder (R22f): a temporary file in the same folder,
//! then a rename over the target, so an external tool never sees a partial
//! file. The temporary name is unpredictable and created with create-new,
//! which refuses anything already at the path, a symlink included: in a
//! folder another account or process can write to, a predictable name could
//! be pre-created as a link, and the write would truncate what it points at.

use std::fs::OpenOptions;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::fsync::sync_dir;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn unpredictable() -> u64 {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    h.write_u32(std::process::id());
    if let Ok(t) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        h.write_u128(t.as_nanos());
    }
    h.finish()
}

/// A new, unpredictable name for the temporary file of a write that replaces
/// `name`: `.<name>.<16 hex digits>.tmp`.
pub fn temp_name(name: &str) -> String {
    format!(".{name}.{:016x}.tmp", unpredictable())
}

/// The name of the file that `file` replaces, when `file` is the temporary
/// file of a write in this module: `.<name>.<16 hex digits>.tmp`. A write
/// that stopped leaves one.
pub fn temp_target(file: &str) -> Option<&str> {
    let rest = file.strip_prefix('.')?.strip_suffix(".tmp")?;
    let (name, hex) = rest.rsplit_once('.')?;
    (!name.is_empty() && hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .then_some(name)
}

/// Replace `dir/name` with `contents` atomically.
pub fn write_atomic(dir: &Path, name: &str, contents: &[u8]) -> io::Result<()> {
    let temp = temp_name(name);
    write_atomic_via(dir, name, &temp, contents)
}

/// Place a copy of `source` at `dir/name` atomically, streaming it rather
/// than holding it in memory (R7): audio added to a folder by a resume (R6d).
pub fn copy_atomic(dir: &Path, name: &str, source: &Path) -> io::Result<()> {
    let temp = temp_name(name);
    let mut from = std::fs::File::open(source)?;
    fill_atomic(dir, name, &temp, |file| {
        io::copy(&mut from, file).map(|_| ())
    })
}

/// [`write_atomic`] through a given temporary name, for tests.
pub fn write_atomic_via(dir: &Path, name: &str, temp: &str, contents: &[u8]) -> io::Result<()> {
    fill_atomic(dir, name, temp, |file| file.write_all(contents))
}

/// Replace `dir/name` with what `fill` writes, through a new temporary file
/// in `dir` that is synced and renamed over the target. Returns after the
/// rename, without the folder sync: the rename is the commit, and the
/// caller decides what a folder sync error means.
pub fn replace_with(
    dir: &Path,
    name: &str,
    fill: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let temp = temp_name(name);
    replace_via(dir, name, &temp, fill, || Ok(()))
}

/// [`replace_with`], then the folder sync.
pub fn fill_atomic_with(
    dir: &Path,
    name: &str,
    fill: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    replace_with(dir, name, fill)?;
    sync_dir(dir)
}

fn fill_atomic(
    dir: &Path,
    name: &str,
    temp: &str,
    fill: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
) -> io::Result<()> {
    replace_via(dir, name, temp, fill, || Ok(()))?;
    sync_dir(dir)
}

/// Check the destination after the temporary file is complete, just before rename.
pub fn write_checked(
    dir: &Path,
    name: &str,
    contents: &[u8],
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    replace_via(
        dir,
        name,
        &temp_name(name),
        |file| file.write_all(contents),
        check,
    )?;
    sync_dir(dir)
}

fn replace_via(
    dir: &Path,
    name: &str,
    temp: &str,
    fill: impl FnOnce(&mut std::fs::File) -> io::Result<()>,
    check: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let temp_path = dir.join(temp);
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW).mode(0o644);
    }
    let mut file = options.open(&temp_path)?;
    let written = fill(&mut file).and_then(|()| file.sync_all());
    drop(file);
    if let Err(e) = written
        .and_then(|()| check())
        .and_then(|()| std::fs::rename(&temp_path, dir.join(name)))
    {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_temporary_name_gives_its_target_and_other_names_give_none() {
        let temp = temp_name("settings.json");
        assert_eq!(temp_target(&temp), Some("settings.json"));
        assert_eq!(
            temp_target(".1.0.10.tar.gz.0123456789abcdef.tmp"),
            Some("1.0.10.tar.gz")
        );
        for other in [
            "settings.json",
            ".settings.json.tmp",
            ".x.123.tmp",
            "a.0123456789abcdef.tmp",
        ] {
            assert_eq!(temp_target(other), None, "{other}");
        }
    }
}
