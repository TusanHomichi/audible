//! Writing a root pack: `mod.json`, the documents and the CHR sheets.
//!
//! Both entry points stage all files before publication. A new pack is
//! published by renaming its directory. An existing empty output keeps
//! its identity. Its manifest is installed last, with rollback on error.
//! Creating missing parent directories can leave empty parents on failure.

use audible_schema::chr::{self, BANK, ChrError};
use audible_schema::ext::{AudibleExt, CHR_BANKS, chr_sheet};
use audible_schema::{League, mount};
use kit_diag::SourceMap;
use kit_pack::loader::LoadOptions;
use kit_pack::{PackKind, PackManifest};
use serde_json::Value;
use std::fmt;
use std::io::{self, Write};
use std::path::Path;

/// Prefix of the staging directory beside or inside the target.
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
        let kind = match self.kind {
            "base" => PackKind::Base,
            "sandbox" => PackKind::Sandbox,
            "total_conversion" => PackKind::TotalConversion,
            "overlay" => PackKind::Overlay,
            other => panic!("unsupported pack kind `{other}`"),
        };
        let manifest =
            PackManifest::<AudibleExt>::try_new(&self.id, &self.name, &self.version, kind)
                .expect("manifest id and semver version are valid")
                .with_authors(self.authors.clone())
                .with_description(&self.description);
        manifest
            .to_value_compact_game()
            .expect("manifest serializes to JSON")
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

/// Why a pack could not be published.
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

/// Install a validated tree into an existing directory. Retain the
/// directory itself, including its owner, ACLs and mount point. Each file
/// is published without replacing anything. The manifest appears last.
fn install(out: &Path, staged: &Path, mut files: Vec<&str>) -> io::Result<()> {
    files.sort_by_key(|name| *name == "mod.json");
    let mut dirs = std::collections::BTreeSet::new();
    for &file in &files {
        dirs.extend(
            Path::new(file)
                .ancestors()
                .skip(1)
                .filter(|p| !p.as_os_str().is_empty()),
        );
    }

    let mut created_dirs = Vec::new();
    let mut installed = Vec::new();
    let publish = || -> io::Result<()> {
        for dir in dirs {
            let dest = out.join(dir);
            std::fs::create_dir(&dest)?;
            created_dirs.push(dest);
        }
        for name in files {
            let dest = out.join(name);
            tempfile::TempPath::try_from_path(staged.join(name))?.persist_noclobber(&dest)?;
            installed.push(dest);
        }
        Ok(())
    };
    if let Err(failure) = publish() {
        // Remove only entries made by this invocation. Never recursively
        // remove an output directory or anything a concurrent writer added.
        let mut cleanup = Ok(());
        for path in installed.into_iter().rev() {
            cleanup = cleanup.and(std::fs::remove_file(path));
        }
        for path in created_dirs.into_iter().rev() {
            cleanup = cleanup.and(std::fs::remove_dir(path));
        }
        if let Err(error) = cleanup {
            return Err(io::Error::other(format!(
                "{failure}, rollback also failed: {error}"
            )));
        }
        return Err(failure);
    }
    Ok(())
}

/// Keep staging on the target filesystem, including for a mount point.
/// A missing directory can be published by one rename. For an existing
/// empty directory, publish only after validation and retain its identity.
fn stage(
    out: &Path,
    files: &[(String, Vec<u8>)],
    validate: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), WriteError> {
    let out = out.components().as_path();
    let existed = vacant(out)?;
    let parent = if existed { out } else { parent_of(out)? };
    std::fs::create_dir_all(parent)?;
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(parent)?;
    let mut names = Vec::with_capacity(files.len());
    for (path, bytes) in files {
        kit_pack::source::RelPath::parse(path)
            .map_err(|_| WriteError::Invalid("invalid pack path".into()))?;
        let target = staging.path().join(path);
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::File::create_new(target)?.write_all(bytes)?;
        names.push(path.as_str());
    }
    validate(staging.path()).map_err(WriteError::Invalid)?;
    if existed {
        // Check for new entries while the staged files were being verified.
        for item in std::fs::read_dir(out)? {
            if Some(item?.file_name().as_os_str()) != staging.path().file_name() {
                return Err(WriteError::Occupied);
            }
        }
        install(out, staging.path(), names)?;
        staging.close()?;
    } else {
        if vacant(out)? {
            return Err(WriteError::Occupied);
        }
        std::fs::rename(staging.path(), out)?;
        let _ = staging.keep();
    }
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
/// Audible's rules ([`mount::check_and_load`]) and both the league, the
/// decoded CHR banks, and any extra staged pack assets (such as local retail
/// `audio/soundtrack.nsf` or `retail/presentation.json`) agree byte-for-byte
/// with what was written.
///
/// # Errors
///
/// See [`WriteError`]; a pack that does not check is
/// [`WriteError::Invalid`].
pub fn write_verified(
    out: &Path,
    files: &[(String, Vec<u8>)],
    import: &crate::Import,
) -> Result<(), WriteError> {
    stage(out, files, |dir| {
        let mut sources = SourceMap::new();
        let pack = mount::open_dir(dir, &mut sources).map_err(|e| e.to_string())?;
        let read = mount::check_and_load(&[&pack], &LoadOptions::default(), &mut sources)
            .map_err(|e| e.render(&sources))?;
        if read.league != import.league {
            return Err("it reads back as a different league".into());
        }
        if read.chr != import.chr {
            return Err("the decoded CHR banks differ from the import".into());
        }
        // Verify every extra non-manifest, non-CHR pack asset (e.g., local retail
        // `audio/soundtrack.nsf` and `retail/presentation.json`) resolves through
        // `kit-pack` and reads back identically.
        for (path, expected_bytes) in files {
            if path == "mod.json" || path.starts_with("chr/") || !path.contains('/') {
                continue;
            }
            let rel = kit_pack::source::RelPath::parse(path)
                .map_err(|e| format!("{path}: invalid pack path: {e:?}"))?;
            let asset = read
                .content
                .asset(&rel)
                .ok_or_else(|| format!("{path}: missing from mounted pack content"))?;
            let actual = asset
                .read()
                .map_err(|e| format!("{path}: unreadable from mounted pack: {e}"))?;
            if actual != *expected_bytes {
                return Err(format!("{path}: mounted bytes differ from staged file"));
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn late_conflicts_preserve_other_entries_and_roll_back_installed_files() {
        let root = tempfile::tempdir().unwrap();
        let out = root.path();
        let staged = tempfile::tempdir_in(out).unwrap();
        std::fs::create_dir_all(staged.path().join("a/b")).unwrap();
        std::fs::write(staged.path().join("a/b/data"), b"new").unwrap();
        std::fs::write(staged.path().join("mod.json"), b"new").unwrap();
        std::fs::write(out.join("mod.json"), b"mine").unwrap();
        install(out, staged.path(), vec!["mod.json", "a/b/data"]).expect_err("no overwrite");
        assert!(
            !staged.path().join("a/b/data").exists(),
            "published data before the manifest"
        );
        assert_eq!(std::fs::read(out.join("mod.json")).unwrap(), b"mine");
        assert!(!out.join("a").exists());
    }

    #[test]
    fn entries_added_while_checking_are_left_alone() {
        let root = tempfile::tempdir().unwrap();
        let out = root.path();
        let result = stage(out, &[("data".into(), vec![1])], |_| {
            std::fs::write(out.join("notes"), b"mine").unwrap();
            Ok(())
        });
        assert!(matches!(result, Err(WriteError::Occupied)));
        assert_eq!(std::fs::read(out.join("notes")).unwrap(), b"mine");
        assert_eq!(std::fs::read_dir(out).unwrap().count(), 1);
    }

    #[test]
    fn an_invalid_pack_path_never_writes_outside_staging() {
        let root = tempfile::tempdir().unwrap();
        let out = root.path().join("base");
        std::fs::write(root.path().join("notes"), b"mine").unwrap();
        write(&out, &[("../notes".into(), vec![7])]).expect_err("no traversal");
        assert_eq!(std::fs::read(root.path().join("notes")).unwrap(), b"mine");
        assert!(!out.exists());
    }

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
