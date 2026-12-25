//! A release of `arbordb` takes the derive made for it, and no other.
//!
//! The code that the derive writes names hidden items of `arbordb`, which change from one release to the next:
//! with the derive of another one, a project fails to compile, on code that its author never wrote.
//! What a release requires is settled once it is published, so it is checked here, before.

use serde_json::Value;
use std::{fs, path::Path, process::Command};

/// Runs `cargo` in `directory`, and returns what it prints.
#[track_caller]
fn cargo(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new(env!("CARGO"))
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));

    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn a_release_requires_the_derive_made_for_it_and_no_other() {
    let metadata = cargo(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &["metadata", "--no-deps", "--offline", "--format-version", "1"],
    );
    let metadata: Value = serde_json::from_str(&metadata).unwrap();

    let packages = metadata["packages"].as_array().unwrap();
    let arbordb = packages.iter().find(|package| package["name"] == "arbordb").unwrap();
    let mut requirements: Vec<(&str, Option<&str>)> = arbordb["dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|dependency| dependency["name"] == "arbordb-derive")
        .map(|dependency| (dependency["req"].as_str().unwrap(), dependency["target"].as_str()))
        .collect();

    // Cargo documents no order for them.
    requirements.sort();

    // The two crates share one version. The first requirement is behind the `derive` feature.
    // The other one holds without it, for no target, so that nothing is built:
    // a project that depends on the derive directly gets the same one.
    let exactly = concat!("=", env!("CARGO_PKG_VERSION"));
    assert_eq!(requirements, [(exactly, None), (exactly, Some("cfg(any())"))]);
}

/// `[patch]` stands in for the publication of the derive of this tree:
/// Cargo takes it wherever it would take it from crates.io.
#[test]
#[ignore = "asks crates.io for the release before this one"]
fn a_project_that_stays_on_the_release_before_keeps_the_derive_of_that_one() {
    let project = tempfile::tempdir().unwrap();
    let derive = Path::new(env!("CARGO_MANIFEST_DIR")).with_file_name("arbordb-derive");
    let manifest = format!(
        r#"
            [package]
            name = "stays"
            edition = "2024"

            [workspace]

            [dependencies]
            arbordb = {{ version = "<{}", features = ["derive"] }}

            [patch.crates-io]
            arbordb-derive = {{ path = {derive:?} }}
        "#,
        env!("CARGO_PKG_VERSION"),
    );

    fs::create_dir(project.path().join("src")).unwrap();
    fs::write(project.path().join("src/lib.rs"), "").unwrap();
    fs::write(project.path().join("Cargo.toml"), manifest).unwrap();
    cargo(project.path(), &["generate-lockfile"]);

    let taken = cargo(project.path(), &["pkgid", "arbordb-derive"]);
    let by = cargo(project.path(), &["pkgid", "arbordb"]);
    assert!(
        taken.starts_with("registry+"),
        "once the derive of this tree is published, a project that stays on {by} takes it: {taken}"
    );
}
