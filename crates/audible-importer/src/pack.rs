//! Writing a root pack: `mod.json`, the documents and the CHR sheets.
//!
//! A pack is written whole or not at all: [`write`] and [`write_verified`]
//! put every file in a temporary sibling of the target directory and rename
//! it into place only once it is complete (and, for [`write_verified`],
//! read back through the kit). A failed import leaves nothing to clean up
//! before a retry.

use audible_schema::chr::{self, BANK, ChrError};
use audible_schema::ext::{CHR_BANKS, chr_sheet};
use audible_schema::{League, mount};
use kit_diag::SourceMap;
use kit_pack::loader::LoadOptions;
use serde_json::{Value, json};
use std::fmt;
use std::io;
use std::path::Path;

/// Prefix of the staging directory beside the target.
pub const STAGING_PREFIX: &str = ".audible-import-";

/// The manifest of a root pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// Pack id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `base` (imported from a cartridge, never shared) or `sandbox`.
    pub kind: &'static str,
    /// Version.
    pub version: String,
    /// Author credits.
    pub authors: Vec<String>,
    /// One-line description.
    pub description: String,
}

impl Manifest {
    /// The manifest of a base pack imported from the user's cartridge.
    #[must_use]
    pub fn base() -> Self {
        Self {
            id: "base".into(),
            name: "Base".into(),
            kind: "base",
            version: "1.0.0".into(),
            authors: Vec::new(),
            description: "Imported locally from the user's own cartridge; never shared.".into(),
        }
    }

    /// `mod.json`.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let mut m = json!({
            "schema_version": 1,
            "id": self.id,
            "name": self.name,
            "version": self.version,
            "kind": self.kind,
            "description": self.description,
        });
        if !self.authors.is_empty() {
            m["authors"] = json!(self.authors);
        }
        m
    }
}

fn text(value: &Value) -> Vec<u8> {
    let mut out = serde_json::to_string_pretty(value).expect("values serialize");
    out.push('\n');
    out.into_bytes()
}

/// Every file of a root pack, by pack path.
///
/// # Errors
///
/// `chr` is not 16 banks of 8 KiB.
pub fn files(
    manifest: &Manifest,
    league: &League,
    chr: &[u8],
) -> Result<Vec<(String, Vec<u8>)>, ChrError> {
    if chr.len() != CHR_BANKS * BANK {
        return Err(ChrError::BankSize { found: chr.len() });
    }
    let mut out = vec![("mod.json".to_owned(), text(&manifest.to_value()))];
    out.extend(
        league
            .to_docs()
            .iter()
            .map(|(file, v)| ((*file).to_owned(), text(v))),
    );
    for (b, bank) in chr.as_chunks::<BANK>().0.iter().enumerate() {
        out.push((chr_sheet(b), chr::encode_sheet(bank)?));
    }
    Ok(out)
}

/// Why a pack was not written. Whatever the cause, the target directory
/// is absent or empty, never partial, and no staging directory remains.
#[derive(Debug)]
#[non_exhaustive]
pub enum WriteError {
    /// The target is a file, a symbolic link, or a directory holding
    /// entries: an existing pack is never overwritten.
    Occupied,
    /// Creating, writing or renaming failed.
    Io(io::Error),
    /// The staged pack does not read back as written.
    Invalid(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Occupied => {
                f.write_str("exists and is not an empty directory; refusing to overwrite a pack")
            }
            Self::Io(e) => e.fmt(f),
            Self::Invalid(why) => write!(f, "the written pack does not check: {why}"),
        }
    }
}

impl std::error::Error for WriteError {}

impl From<io::Error> for WriteError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Whether `out` exists: an empty directory does; anything else in the way
/// (a file, a symbolic link even to an empty directory, a directory with
/// entries) refuses the write.
fn vacant(out: &Path) -> Result<bool, WriteError> {
    match std::fs::symlink_metadata(out) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(meta) if meta.is_dir() => match std::fs::read_dir(out)?.next() {
            None => Ok(true),
            Some(_) => Err(WriteError::Occupied),
        },
        Ok(_) => Err(WriteError::Occupied),
    }
}

/// The directory `out` is created in: a bare name's parent is the current
/// directory.
fn parent_of(out: &Path) -> io::Result<&Path> {
    match out.parent() {
        Some(p) if p.as_os_str().is_empty() => Ok(Path::new(".")),
        Some(p) => Ok(p),
        None => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a pack directory needs a parent directory",
        )),
    }
}

/// Writes `files` into a staging directory beside `out`, runs `validate` on
/// it, and renames it to `out`. The staging directory is removed on every
/// failure (it is a [`tempfile::TempDir`] until the rename).
fn stage(
    out: &Path,
    files: &[(String, Vec<u8>)],
    validate: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), WriteError> {
    let existed = vacant(out)?;
    let parent = parent_of(out)?;
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)?;
    for (path, bytes) in files {
        let target = staging.path().join(path);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(target, bytes)?;
    }
    validate(staging.path()).map_err(WriteError::Invalid)?;
    if existed {
        // Refuses a directory that gained entries since `vacant` looked.
        std::fs::remove_dir(out)?;
    }
    std::fs::rename(staging.path(), out)?;
    // The staging directory is `out` now: nothing left to remove.
    let _ = staging.keep();
    Ok(())
}

/// Writes `files` as the pack directory `out`, which must not exist yet or
/// be an empty directory.
///
/// # Errors
///
/// See [`WriteError`].
pub fn write(out: &Path, files: &[(String, Vec<u8>)]) -> Result<(), WriteError> {
    stage(out, files, |_| Ok(()))
}

/// [`write`], once the staged root pack mounts through the kit and
/// Audible's rules ([`mount::check`]) and reads back as `league`.
///
/// # Errors
///
/// See [`WriteError`]; a pack that does not check is
/// [`WriteError::Invalid`].
pub fn write_verified(
    out: &Path,
    files: &[(String, Vec<u8>)],
    league: &League,
) -> Result<(), WriteError> {
    stage(out, files, |dir| {
        let mut sources = SourceMap::new();
        let pack = mount::open_dir(dir, &mut sources).map_err(|e| e.to_string())?;
        let read = mount::check(&[&pack], &LoadOptions::default(), &mut sources)
            .map_err(|e| e.render(&sources))?;
        if read == *league {
            Ok(())
        } else {
            Err("it reads back as a different league".into())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_name_is_staged_in_the_current_directory() {
        assert_eq!(
            parent_of(Path::new("base")).expect("a parent"),
            Path::new(".")
        );
        assert_eq!(
            parent_of(Path::new("packs/base")).expect("a parent"),
            Path::new("packs")
        );
        assert_eq!(
            parent_of(Path::new("/")).map_err(|e| e.kind()),
            Err(io::ErrorKind::InvalidInput)
        );
    }
}
