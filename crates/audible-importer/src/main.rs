//! `audible-import <rom-path> <out-dir>`: verifies the user's cartridge
//! and reports counts only after staging the pack, mounting it through
//! the kit and comparing its league and CHR banks with the import.

use audible_importer::cartridge::RETAIL_US;
use audible_importer::pack::{self, Manifest};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

fn run(rom: PathBuf, out: PathBuf) -> Result<(), String> {
    let started = Instant::now();
    let bytes = std::fs::read(&rom).map_err(|e| format!("{}: {e}", rom.display()))?;
    let import = audible_importer::import(&bytes, &RETAIL_US).map_err(|e| e.to_string())?;
    let cart = audible_importer::cartridge::Cartridge::parse(&bytes).map_err(|e| e.to_string())?;
    let decoded = started.elapsed();
    let mut files =
        pack::files(&Manifest::base(), &import.league, &import.chr).map_err(|e| e.to_string())?;
    files.extend(audible_importer::retail_assets::extract_pack_files(
        &cart.prg,
    )?);
    pack::write_verified(&out, &files, &import).map_err(|e| format!("{}: {e}", out.display()))?;
    let written = started.elapsed();
    let league = &import.league;
    let players: usize = league.rosters.iter().map(|r| r.0.len()).sum();
    let menu: usize = league.plays.menu.iter().map(Vec::len).sum();
    let games: usize = league.schedule.iter().map(Vec::len).sum();
    let all_stars: usize = league.all_stars.iter().map(Vec::len).sum();
    let heap: usize = league
        .rosters
        .iter()
        .flat_map(|r| &r.0)
        .map(|p| 1 + p.profile.first_name.len() + p.profile.last_name.len())
        .sum();
    println!("verified: headerless SHA-1 matches the supported cartridge");
    println!(
        "teams {}, players {players}, menu plays {menu}, offensive scripts {}, defensive scripts {}",
        league.teams.len(),
        league.plays.offense_scripts.len(),
        league.plays.defense_scripts.len(),
    );
    println!(
        "weeks {}, games {games}, all-star entries {all_stars}, CHR sheets {}, name heap {heap} bytes",
        league.schedule.len(),
        import.chr.len() / audible_schema::chr::BANK,
    );
    println!(
        "decoded {:?}, written, checked through the kit and rules, and moved into place {:?}",
        decoded,
        written - decoded,
    );
    println!(
        "wrote {} (never share it: it is derived from your cartridge)",
        out.display()
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let (Some(rom), Some(out), None) = (args.next(), args.next(), args.next()) else {
        eprintln!("usage: audible-import <rom-path> <out-dir>");
        return ExitCode::from(2);
    };
    match run(rom.into(), out.into()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("audible-import: {e}");
            ExitCode::FAILURE
        }
    }
}
