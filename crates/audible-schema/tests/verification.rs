//! Cross-check workspace membership, shared `reborn-kit` revision pinning, and
//! Bevy-free portable layer boundaries from `audible-schema`.
//! Keep these checks outside `audible-verify` and `audible-client` so losing
//! workspace membership or leaking Bevy into portable crates is visible.

use serde::Deserialize;
use std::path::PathBuf;
use std::process::Command;

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    uses_default_features: bool,
    path: Option<PathBuf>,
    source: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
}

impl Workspace {
    fn load() -> Self {
        // Cargo resolves package names, aliases and inherited workspace dependencies.
        let output = Command::new(env!("CARGO"))
            .args([
                "metadata",
                "--locked",
                "--offline",
                "--no-deps",
                "--format-version=1",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn member(&self, name: &str) -> &Package {
        self.packages
            .iter()
            .find(|package| package.name == name)
            .unwrap_or_else(|| panic!("missing public workspace member {name}"))
    }
}

impl Package {
    fn runtime(&self) -> impl Iterator<Item = &Dependency> {
        self.dependencies.iter().filter(|dep| dep.kind.is_none())
    }

    fn dependency(&self, name: &str) -> &Dependency {
        self.runtime()
            .find(|dep| dep.name == name)
            .unwrap_or_else(|| panic!("{} requires {name}", self.name))
    }

    fn has_target(&self, kind: &str, name: &str) -> bool {
        self.targets
            .iter()
            .any(|target| target.name == name && target.kind.iter().any(|k| k == kind))
    }
}

fn is_bevy_or_client_dep(name: &str) -> bool {
    name == "audible-client"
        || name == "bevy"
        || name.starts_with("bevy_")
        || name.starts_with("bevy-")
        || name.starts_with("kit-bevy-")
}

#[test]
fn public_verifier_consumes_the_local_core_and_the_pack_stacks_kit_revision() {
    let ws = Workspace::load();
    let core = ws.member("audible-core");
    let verifier = ws.member("audible-verify");
    let schema = ws.member(env!("CARGO_PKG_NAME"));

    assert!(
        core.runtime().next().is_none(),
        "simulation must stay dependency-free"
    );
    assert_eq!(
        verifier.dependency("audible-core").path.as_deref(),
        core.manifest_path.parent()
    );
    let pack_source = schema
        .dependency("kit-pack")
        .source
        .as_ref()
        .expect("public kit source");
    assert_eq!(
        verifier.dependency("kit-oracle").source.as_ref(),
        Some(pack_source)
    );
}

#[test]
fn client_crate_shares_kit_revision_and_portable_layers_stay_bevy_free() {
    let ws = Workspace::load();
    let audio = ws.member("audible-audio");
    let core = ws.member("audible-core");
    let schema = ws.member(env!("CARGO_PKG_NAME"));
    let importer = ws.member("audible-importer");
    let verifier = ws.member("audible-verify");
    let client = ws.member("audible-client");

    let pack_source = schema
        .dependency("kit-pack")
        .source
        .as_ref()
        .expect("public kit source");

    // Simulation core stays completely dependency-free across all dep kinds.
    assert!(
        core.dependencies.is_empty(),
        "audible-core must stay dependency-free"
    );

    // Portable crates must never take runtime, dev, or build deps on Bevy or audible-client.
    for portable in [audio, core, schema, importer, verifier] {
        for dep in &portable.dependencies {
            assert!(
                !is_bevy_or_client_dep(&dep.name),
                "portable crate {} must not depend on {} (kind={:?})",
                portable.name,
                dep.name,
                dep.kind
            );
        }
    }

    // audible-client consumes local core + verify, shared pinned kit-bevy-host, and minimal Bevy.
    assert_eq!(
        client.dependency("audible-core").path.as_deref(),
        core.manifest_path.parent()
    );
    assert_eq!(
        client.dependency("audible-verify").path.as_deref(),
        verifier.manifest_path.parent()
    );
    assert_eq!(
        client.dependency("kit-bevy-host").source.as_ref(),
        Some(pack_source)
    );
    let bevy = client.dependency("bevy");
    assert_eq!(bevy.source.as_deref(), Some(CRATES_IO));
    assert!(
        !bevy.uses_default_features,
        "audible-client must disable default Bevy features"
    );
    assert!(
        client.has_target("bin", "audible-client"),
        "audible-client must expose the diagnostic CLI binary"
    );
    assert!(
        client.has_target("test", "inert") && client.has_target("test", "lavapipe"),
        "audible-client must keep inert and ignored lavapipe test targets separate"
    );

    // Every reborn-kit dependency in the workspace must pin the same git revision.
    for package in &ws.packages {
        for dep in &package.dependencies {
            if dep.name.starts_with("kit-") {
                assert_eq!(
                    dep.source.as_ref(),
                    Some(pack_source),
                    "{} dependency {} drifted from workspace reborn-kit revision",
                    package.name,
                    dep.name
                );
            }
        }
    }
}
