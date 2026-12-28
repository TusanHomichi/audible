//! Presentation-only pack documents (`themes/*.json` and `audio_cues/*.json`)
//! validated via `kit-ui` at mount time with per-token/per-cue provenance.
//!
//! Because both families are marked `presentation_only` in [`crate::spec::content_spec`],
//! overlays touching only themes, audio cues, shaders, fonts, CHR, or audio assets
//! keep [`kit_pack::saves::SaveScope::Vanilla`].

use std::collections::BTreeMap;

use crate::finding::Finding as SchemaFinding;
use crate::spec::{AUDIO_CUES_DIR, AUDIO_CUES_DOC, THEME_DIR, THEME_DOC};
use kit_diag::JsonPointer;
use kit_pack::error::Seg;
use kit_pack::key::Key;
use kit_pack::loader::{Content, FileRole, Finding as PackFinding, Rule, RuleCx, SemanticClaim};
use kit_pack::node::Node;
use kit_ui::{AudioCueLimits, AudioCueSpec, AudioCueTable, Rgba8, ThemeLimits, ThemeSpec};
use serde_json::{Map, Value};

fn node_to_json(node: &Node) -> Value {
    match node {
        Node::Prim(v) | Node::Any(v) => v.clone(),
        Node::Struct(fields) => {
            let mut map = Map::new();
            for (k, v) in fields {
                map.insert(k.clone(), node_to_json(v));
            }
            Value::Object(map)
        }
        Node::Table(table) => {
            let mut map = Map::new();
            for (k, v) in &table.rows {
                map.insert(k.to_string(), node_to_json(v));
            }
            Value::Object(map)
        }
        Node::List(items) => Value::Array(items.iter().map(node_to_json).collect()),
        Node::Set(items) => {
            Value::Array(items.iter().map(|a| Value::String(a.to_string())).collect())
        }
        Node::Grid(rows) => Value::Array(rows.iter().map(|r| Value::Array(r.clone())).collect()),
    }
}

/// Mount-time `kit-pack` validation rule checking every `themes/*.json` and
/// `audio_cues/*.json` document against [`kit_ui::ThemeSpec`] and
/// [`kit_ui::AudioCueTable`] strict limits.
#[derive(Debug, Default)]
pub(crate) struct PresentationValidator;

impl Rule for PresentationValidator {
    fn check(&self, cx: &RuleCx<'_>) -> Vec<PackFinding> {
        match cx.spec {
            THEME_DOC => {
                let bytes = match serde_json::to_vec(&node_to_json(cx.node)) {
                    Ok(b) => b,
                    Err(err) => {
                        return vec![PackFinding {
                            at: Vec::new(),
                            message: format!("failed to encode theme document: {err}"),
                        }];
                    }
                };
                match ThemeSpec::from_json_bounded(&bytes, &ThemeLimits::default()) {
                    Ok(_) => Vec::new(),
                    Err(errs) => errs
                        .into_iter()
                        .map(|err| PackFinding {
                            at: Vec::new(),
                            message: err.to_string(),
                        })
                        .collect(),
                }
            }
            AUDIO_CUES_DOC => {
                let bytes = match serde_json::to_vec(&node_to_json(cx.node)) {
                    Ok(b) => b,
                    Err(err) => {
                        return vec![PackFinding {
                            at: Vec::new(),
                            message: format!("failed to encode audio_cues document: {err}"),
                        }];
                    }
                };
                match AudioCueTable::from_json_bounded(&bytes, &AudioCueLimits::default()) {
                    Ok(_) => Vec::new(),
                    Err(errs) => errs
                        .into_iter()
                        .map(|err| PackFinding {
                            at: Vec::new(),
                            message: err.to_string(),
                        })
                        .collect(),
                }
            }
            _ => Vec::new(),
        }
    }
}

fn slot_owner_layer(
    content: &Content,
    doc_name: &str,
    section: &str,
    key: &str,
    doc_base_layer: usize,
) -> usize {
    let path = [
        Seg::Doc(doc_name.to_owned()),
        Seg::Field(section.to_owned()),
        Seg::Key(Key::str(key)),
    ];
    content
        .ledger()
        .and_then(|ledger| ledger.last_writer_within(&path))
        .map_or(doc_base_layer, |mod_ix| (mod_ix as usize) + 1)
}

enum PresClaim {
    Color(String, Rgba8),
    Spacing(String, u16),
    Border(String, u16),
    Font(String, String),
    AudioCue(String, AudioCueSpec),
}

/// Composed, validated presentation configuration extracted from mounted
/// `themes/*.json` and `audio_cues/*.json` pack documents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CompiledPresentation {
    /// Merged moddable [`ThemeSpec`] overlay, if any pack supplied theme tokens.
    pub theme: Option<ThemeSpec>,
    /// Merged logical [`AudioCueTable`] routing rules (empty when unoverridden).
    pub audio_cues: AudioCueTable,
}

impl CompiledPresentation {
    /// Composes and validates all mounted `themes/*.json` and
    /// `audio_cues/*.json` documents with per-token / per-cue provenance.
    ///
    /// # Errors
    ///
    /// Returns [`SchemaFinding`]s if unordered overlays conflict on the same
    /// theme token or audio cue across files, or if the composed theme/table
    /// violates `kit-ui` limits.
    pub fn from_content(content: &Content) -> Result<Self, Vec<SchemaFinding>> {
        let mut theme_docs: BTreeMap<String, usize> = BTreeMap::new();
        let mut cue_docs: BTreeMap<String, usize> = BTreeMap::new();
        let mut layer_sources: BTreeMap<(String, usize), String> = BTreeMap::new();

        for (layer_idx, pack) in content.packs.iter().enumerate() {
            for file in &pack.files {
                if !matches!(file.role, FileRole::Doc | FileRole::Patch | FileRole::Added)
                    || file.target.extension() != Some("json")
                {
                    continue;
                }
                if file.target.strip_dir(THEME_DIR).is_some() {
                    let doc_name = file.target.as_str().to_owned();
                    layer_sources
                        .insert((doc_name.clone(), layer_idx), file.path.as_str().to_owned());
                    theme_docs.entry(doc_name).or_insert(layer_idx);
                } else if file.target.strip_dir(AUDIO_CUES_DIR).is_some() {
                    let doc_name = file.target.as_str().to_owned();
                    layer_sources
                        .insert((doc_name.clone(), layer_idx), file.path.as_str().to_owned());
                    cue_docs.entry(doc_name).or_insert(layer_idx);
                }
            }
        }
        if theme_docs.is_empty() && cue_docs.is_empty() {
            return Ok(Self::default());
        }

        let source_for = |doc_name: &str, layer_idx: usize| -> String {
            layer_sources
                .get(&(doc_name.to_owned(), layer_idx))
                .cloned()
                .unwrap_or_else(|| doc_name.to_owned())
        };
        let mut claims = Vec::new();
        let mut payloads = Vec::new();

        for (doc_name, &base_layer) in &theme_docs {
            let Some(node) = content.get(doc_name) else {
                continue;
            };
            let bytes = serde_json::to_vec(&node_to_json(node)).map_err(|err| {
                vec![SchemaFinding::new(
                    THEME_DIR,
                    JsonPointer::root(),
                    err.to_string(),
                )]
            })?;
            let spec =
                ThemeSpec::from_json_bounded(&bytes, &ThemeLimits::default()).map_err(|errs| {
                    errs.into_iter()
                        .map(|err| {
                            SchemaFinding::new(THEME_DIR, JsonPointer::root(), err.to_string())
                        })
                        .collect::<Vec<_>>()
                })?;
            for (k, v) in spec.colors {
                let owner = slot_owner_layer(content, doc_name, "colors", &k, base_layer);
                let hex = v.to_hex();
                claims.push(SemanticClaim::from_bytes(
                    format!("theme.color:{k}"),
                    owner,
                    source_for(doc_name, owner),
                    hex.as_bytes(),
                ));
                payloads.push(PresClaim::Color(k, v));
            }
            for (k, v) in spec.spacing {
                let owner = slot_owner_layer(content, doc_name, "spacing", &k, base_layer);
                claims.push(SemanticClaim::from_bytes(
                    format!("theme.spacing:{k}"),
                    owner,
                    source_for(doc_name, owner),
                    &v.to_le_bytes(),
                ));
                payloads.push(PresClaim::Spacing(k, v));
            }
            for (k, v) in spec.borders {
                let owner = slot_owner_layer(content, doc_name, "borders", &k, base_layer);
                claims.push(SemanticClaim::from_bytes(
                    format!("theme.border:{k}"),
                    owner,
                    source_for(doc_name, owner),
                    &v.to_le_bytes(),
                ));
                payloads.push(PresClaim::Border(k, v));
            }
            for (k, v) in spec.fonts {
                let owner = slot_owner_layer(content, doc_name, "fonts", &k, base_layer);
                claims.push(SemanticClaim::from_bytes(
                    format!("theme.font:{k}"),
                    owner,
                    source_for(doc_name, owner),
                    v.as_bytes(),
                ));
                payloads.push(PresClaim::Font(k, v));
            }
        }

        for (doc_name, &base_layer) in &cue_docs {
            let Some(node) = content.get(doc_name) else {
                continue;
            };
            let bytes = serde_json::to_vec(&node_to_json(node)).map_err(|err| {
                vec![SchemaFinding::new(
                    AUDIO_CUES_DIR,
                    JsonPointer::root(),
                    err.to_string(),
                )]
            })?;
            let table = AudioCueTable::from_json_bounded(&bytes, &AudioCueLimits::default())
                .map_err(|errs| {
                    errs.into_iter()
                        .map(|err| {
                            SchemaFinding::new(AUDIO_CUES_DIR, JsonPointer::root(), err.to_string())
                        })
                        .collect::<Vec<_>>()
                })?;
            for (cue_id, spec) in table.cues {
                let owner = slot_owner_layer(content, doc_name, "cues", &cue_id, base_layer);
                let canonical = serde_json::to_vec(&spec).unwrap_or_default();
                claims.push(SemanticClaim::from_bytes(
                    format!("audio_cue:{cue_id}"),
                    owner,
                    source_for(doc_name, owner),
                    &canonical,
                ));
                payloads.push(PresClaim::AudioCue(cue_id, spec));
            }
        }

        let resolution = content.classify_semantic_resources(&claims);
        if !resolution.is_ok() {
            let findings = resolution
                .errors
                .into_iter()
                .map(|err| {
                    let msg = err.to_string();
                    let dir = if msg.contains("audio_cue:") {
                        AUDIO_CUES_DIR
                    } else {
                        THEME_DIR
                    };
                    SchemaFinding::new(dir, JsonPointer::root(), msg)
                })
                .collect();
            return Err(findings);
        }

        let mut merged_theme = ThemeSpec::default();
        let mut has_theme = false;
        let mut merged_cues = AudioCueTable::default();
        for winner in resolution.winners.values() {
            match &payloads[winner.claim_index] {
                PresClaim::Color(k, v) => {
                    merged_theme.colors.insert(k.clone(), *v);
                    has_theme = true;
                }
                PresClaim::Spacing(k, v) => {
                    merged_theme.spacing.insert(k.clone(), *v);
                    has_theme = true;
                }
                PresClaim::Border(k, v) => {
                    merged_theme.borders.insert(k.clone(), *v);
                    has_theme = true;
                }
                PresClaim::Font(k, v) => {
                    merged_theme.fonts.insert(k.clone(), v.clone());
                    has_theme = true;
                }
                PresClaim::AudioCue(k, v) => {
                    merged_cues.cues.insert(k.clone(), v.clone());
                }
            }
        }

        if has_theme {
            merged_theme
                .validate(&ThemeLimits::default())
                .map_err(|errs| {
                    errs.into_iter()
                        .map(|err| {
                            SchemaFinding::new(THEME_DIR, JsonPointer::root(), err.to_string())
                        })
                        .collect::<Vec<_>>()
                })?;
        }
        if !merged_cues.cues.is_empty() {
            merged_cues
                .validate(&AudioCueLimits::default())
                .map_err(|errs| {
                    errs.into_iter()
                        .map(|err| {
                            SchemaFinding::new(AUDIO_CUES_DIR, JsonPointer::root(), err.to_string())
                        })
                        .collect::<Vec<_>>()
                })?;
        }

        Ok(Self {
            theme: has_theme.then_some(merged_theme),
            audio_cues: merged_cues,
        })
    }
}
