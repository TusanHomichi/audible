//! The base offensive formation, read from code.
//!
//! The cartridge has no formation table: a chain of team-id compares picks
//! each team's set. The chain is `LDY #n; LDA zp` (the team id), then
//! groups of `CMP #team; BEQ done` separated by `DEY`, then `done: STY zp`.
//! A team matched in group `g` leaves `Y = n - g`; any other team falls
//! through every `DEY` and leaves `Y = 0`. `Y` is the formation's code
//! index ([`BaseFormation::from_index`]). The decoder accepts only that
//! shape and fails closed on anything else (a patched or relocated site).

use crate::error::{LayoutError, Problem, Reader, Writer};
use crate::layout::{FORMATION_CODE, FORMATION_RESULT_ZP, FORMATION_TEAM_ZP, op};
use audible_schema::model::BaseFormation;
use audible_schema::rules::TEAM_COUNT;

const SHAPE: &str = "a LDY/LDA/CMP-BEQ/DEY/STY team compare chain";
/// Longest chain read: every team compared once, plus the scaffolding.
const MAX_CHAIN: usize = 4 + TEAM_COUNT * 4 + 2 * 3 + 2;

/// The formation of every team.
pub(crate) fn decode(prg: &[u8]) -> Result<Vec<BaseFormation>, LayoutError> {
    let r = Reader::new(prg, "base formation code");
    let fail = |at| r.fail(at, Problem::Code { expected: SHAPE });
    // A chain may end before `MAX_CHAIN` bytes; an image too short to hold
    // the site at all is refused by `bytes`, not underflowed.
    let available = prg.len().saturating_sub(FORMATION_CODE);
    let code = r.bytes(FORMATION_CODE, MAX_CHAIN.min(available))?;
    let at = |i: usize| FORMATION_CODE + i;
    if code.len() < 6 || code[0] != op::LDY_IMM || code[2..4] != [op::LDA_ZP, FORMATION_TEAM_ZP] {
        return Err(fail(at(0)));
    }
    let start = code[1];
    let mut y = start;
    let mut i = 4;
    let mut matched: Vec<(u8, u8, usize)> = Vec::new();
    loop {
        match code.get(i) {
            Some(&op::CMP_IMM) => {
                let (team, beq, rel) = match code.get(i + 1..i + 4) {
                    Some(&[team, beq, rel]) => (team, beq, rel),
                    _ => return Err(fail(at(i))),
                };
                if beq != op::BEQ || usize::from(team) >= TEAM_COUNT {
                    return Err(fail(at(i)));
                }
                if matched.iter().any(|(t, ..)| *t == team) {
                    return Err(fail(at(i + 1)));
                }
                matched.push((team, y, i + 4 + usize::from(rel)));
                i += 4;
            }
            Some(&op::DEY) if y > 0 => {
                y -= 1;
                i += 1;
            }
            Some(&op::STY_ZP) if y == 0 && code.get(i + 1) == Some(&FORMATION_RESULT_ZP) => break,
            _ => return Err(fail(at(i))),
        }
    }
    if let Some((_, _, target)) = matched.iter().find(|(_, _, target)| *target != i) {
        return Err(fail(at(*target)));
    }
    let mut out = vec![BaseFormation::from_index(0).expect("index 0"); TEAM_COUNT];
    for (team, y, _) in matched {
        out[usize::from(team)] = BaseFormation::from_index(y).ok_or_else(|| fail(at(0)))?;
    }
    if usize::from(start) >= BaseFormation::ALL.len() {
        return Err(fail(at(1)));
    }
    Ok(out)
}

/// Writes a compare chain for `formations` into a blank image. Each team
/// with a nonzero code index gets one compare; the chain's length depends
/// on how many there are, so this cannot patch the retail site in place.
pub(crate) fn encode(prg: &mut [u8], formations: &[BaseFormation]) -> Result<(), LayoutError> {
    let mut w = Writer::new(prg, "base formation code");
    let top = u8::try_from(BaseFormation::ALL.len() - 1).expect("few formations");
    let mut code = vec![op::LDY_IMM, top, op::LDA_ZP, FORMATION_TEAM_ZP];
    let mut branches = Vec::new();
    for y in (1..=top).rev() {
        for (team, f) in formations.iter().enumerate() {
            if f.index() == y {
                let team = u8::try_from(team).map_err(|_| {
                    w.fail(
                        FORMATION_CODE,
                        Problem::OutOfRange {
                            found: 255,
                            max: 27,
                        },
                    )
                })?;
                code.extend([op::CMP_IMM, team, op::BEQ, 0]);
                branches.push(code.len() - 1);
            }
        }
        code.push(op::DEY);
    }
    let done = code.len();
    code.extend([op::STY_ZP, FORMATION_RESULT_ZP]);
    for b in branches {
        let rel = done - (b + 1);
        code[b] = w.check(
            FORMATION_CODE + b,
            u32::try_from(rel).unwrap_or(u32::MAX),
            0x7F,
        )?;
    }
    w.put(FORMATION_CODE, &code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(chain: &[u8]) -> Vec<u8> {
        let mut prg = vec![0xFF; FORMATION_CODE + 256];
        prg[FORMATION_CODE..FORMATION_CODE + chain.len()].copy_from_slice(chain);
        prg
    }

    #[test]
    fn a_hand_assembled_chain_decodes() {
        // LDY #2; LDA $6E; CMP #3; BEQ +6; DEY; CMP #9; BEQ +1; DEY; STY $8F
        let chain = [
            0xA0, 0x02, 0xA5, 0x6E, 0xC9, 0x03, 0xF0, 0x06, 0x88, 0xC9, 0x09, 0xF0, 0x01, 0x88,
            0x84, 0x8F,
        ];
        let f = decode(&image(&chain)).expect("decodes");
        assert_eq!(f[3], BaseFormation::ThreeWide);
        assert_eq!(f[9], BaseFormation::FourWide);
        assert_eq!(
            f.iter().filter(|f| **f == BaseFormation::TwoWide).count(),
            26
        );
    }

    #[test]
    fn broken_chains_fail_closed() {
        let good = [
            0xA0, 0x02, 0xA5, 0x6E, 0xC9, 0x03, 0xF0, 0x02, 0x88, 0x88, 0x84, 0x8F,
        ];
        decode(&image(&good)).expect("decodes");
        let mut wrong_target = good;
        wrong_target[7] = 0x01;
        assert!(decode(&image(&wrong_target)).is_err());
        let mut missing_dey = good.to_vec();
        missing_dey.remove(9);
        assert!(decode(&image(&missing_dey)).is_err());
        let mut bad_team = good;
        bad_team[5] = 28;
        assert!(decode(&image(&bad_team)).is_err());
        let mut not_code = good;
        not_code[0] = 0xA9;
        assert!(decode(&image(&not_code)).is_err());
        let mut other_variable = good;
        other_variable[3] = 0x40;
        assert!(decode(&image(&other_variable)).is_err());
        let mut other_result = good;
        other_result[11] = 0x41;
        assert!(decode(&image(&other_result)).is_err());
    }

    #[test]
    fn short_images_fail_closed() {
        for len in [0, FORMATION_CODE - 1, FORMATION_CODE, FORMATION_CODE + 3] {
            let prg = vec![0xFF; len];
            let err = decode(&prg).expect_err("no chain fits");
            assert_eq!(err.table, "base formation code", "{len} bytes");
        }
        assert_eq!(decode(&[]).expect_err("empty").problem, Problem::OutOfImage);
    }

    #[test]
    fn encode_then_decode() {
        let mut f = vec![BaseFormation::TwoWide; TEAM_COUNT];
        f[1] = BaseFormation::FourWide;
        f[20] = BaseFormation::ThreeWide;
        f[27] = BaseFormation::FourWide;
        let mut prg = vec![0xFF; FORMATION_CODE + 256];
        encode(&mut prg, &f).expect("encodes");
        assert_eq!(decode(&prg).expect("decodes"), f);
    }
}
