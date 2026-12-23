//! Writes `schemas/*.schema.json` from the type model.
//!
//! `cargo run -p audible-schema --bin gen-schemas [DIR]` (default: the
//! repository's `schemas/`). Stale schema files in the directory are removed.

use audible_schema::schemas;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let dir = std::env::args_os().nth(1).map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(schemas::DIR)
        },
        PathBuf::from,
    );
    match write(&dir) {
        Ok(n) => {
            println!("wrote {n} schemas to {}", dir.display());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("gen-schemas: {}: {e}", dir.display());
            ExitCode::FAILURE
        }
    }
}

fn write(dir: &std::path::Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(dir)?;
    let rendered = schemas::schema_set().render();
    for (name, content) in &rendered {
        std::fs::write(dir.join(name), content)?;
    }
    // Prune only immediate stale `*.schema.json` children of `dir`; never walk
    // into caller subdirectories.
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name.ends_with(".schema.json") && !rendered.contains_key(name) {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(rendered.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_prunes_stale_immediate_schemas_without_touching_subdirectories() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("unrelated");
        std::fs::create_dir_all(&nested).unwrap();
        let nested_schema = nested.join("keep.schema.json");
        std::fs::write(&nested_schema, b"{}\n").unwrap();
        let stale_immediate = root.path().join("obsolete.schema.json");
        std::fs::write(&stale_immediate, b"{}\n").unwrap();

        let count = write(root.path()).expect("write schemas");
        assert!(count > 0);
        assert!(!stale_immediate.exists(), "stale immediate schema pruned");
        assert!(
            nested_schema.exists(),
            "subdirectory schema must not be touched"
        );
    }
}
