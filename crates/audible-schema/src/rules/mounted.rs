//! Read only the fields each rule needs from the composed documents.
//! Table keys stay logical keys until the kit locates them in a base or
//! patch. Dense arrays use consecutive integer keys in ascending order.

use super::{Game, Problem, Problems};
use crate::{model, spec};
use kit_pack::loader::{Rule, RuleCx};
use kit_pack::node::{Node, Table};

#[derive(Debug)]
pub(crate) struct LeagueRules;

impl Rule for LeagueRules {
    fn check(&self, cx: &RuleCx<'_>) -> Vec<Problem> {
        let mut errors = Problems::default();
        if let Err(message) = visit(&mut errors, cx.spec, cx.node) {
            // A mismatch between this reader and the content spec must
            // never turn a missing check into a successful mount.
            errors.0.push(Problem {
                at: Vec::new(),
                message: message.into(),
            });
        }
        errors.0
    }
}

fn table(node: &Node) -> Result<&Table, &'static str> {
    match node {
        Node::Table(t) => Ok(t),
        _ => Err("expected a league table"),
    }
}

fn field<'a>(node: &'a Node, name: &str) -> Result<&'a Node, &'static str> {
    match node {
        Node::Struct(fields) => fields.get(name).ok_or("missing required league field"),
        _ => Err("expected a league record"),
    }
}

fn text<'a>(node: &'a Node, name: &str) -> Result<&'a str, &'static str> {
    match field(node, name)? {
        Node::Prim(v) => v.as_str(),
        _ => None,
    }
    .ok_or("expected a name")
}

fn byte(node: &Node, name: &str) -> Result<u8, &'static str> {
    match field(node, name)? {
        Node::Prim(v) => v.as_u64().and_then(|n| u8::try_from(n).ok()),
        _ => None,
    }
    .ok_or("expected a byte")
}

fn visit(problems: &mut Problems, doc: &str, root: &Node) -> Result<(), &'static str> {
    if doc == model::doc_name(model::ROSTERS) {
        for (t, team) in table(root)?.rows.values().enumerate() {
            for (s, player) in table(team)?.rows.values().enumerate() {
                problems.player(
                    t,
                    s,
                    text(player, "first_name")?,
                    text(player, "last_name")?,
                );
            }
        }
    } else if doc == model::doc_name(model::PLAYS) {
        for (s, slot) in table(field(root, "menu")?)?.rows.values().enumerate() {
            for (i, play) in table(slot)?.rows.values().enumerate() {
                problems.play(s, i, text(play, "name")?);
            }
        }
        for pool in [spec::OFFENSE_SCRIPTS, spec::DEFENSE_SCRIPTS] {
            for key in table(field(root, pool)?)?.rows.keys() {
                let id = key
                    .as_int()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or("expected a numeric script ID")?;
                problems.script(pool, id);
            }
        }
    } else if doc == model::doc_name(model::ALL_STARS) {
        for (c, picks) in table(root)?.rows.values().enumerate() {
            for (i, pick) in table(picks)?.rows.values().enumerate() {
                problems.pick(c, i, usize::from(byte(pick, "slot")?));
            }
        }
    } else if doc == model::doc_name(model::SCHEDULE) {
        for (w, week) in table(root)?.rows.values().enumerate() {
            let games = table(week)?
                .rows
                .values()
                .map(|g| {
                    Ok(Game {
                        away: byte(g, "away")?,
                        home: byte(g, "home")?,
                    })
                })
                .collect::<Result<Vec<_>, &'static str>>()?;
            problems.week(w, games);
        }
    }
    Ok(())
}
