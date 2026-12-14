//! Cross-check the public verifier against the same kit used by pack consumers.
//! Keep this check outside the verifier so losing its workspace membership is visible.

use serde::Deserialize;
use std::path::PathBuf;
use std::process::Command;

#[derive(Deserialize)]
struct Workspace {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    path: Option<PathBuf>,
    source: Option<String>,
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
}

#[test]
fn public_verifier_consumes_the_local_core_and_the_pack_stacks_kit_revision() {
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
    let ws: Workspace = serde_json::from_slice(&output.stdout).unwrap();
    let member = |name: &str| {
        ws.packages
            .iter()
            .find(|package| package.name == name)
            .unwrap_or_else(|| panic!("missing public workspace member {name}"))
    };
    let core = member("audible-core");
    let verifier = member("audible-verify");
    let schema = member(env!("CARGO_PKG_NAME"));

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
