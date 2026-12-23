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
    let written = schemas::schema_set().write(dir)?;
    Ok(written.len())
}
