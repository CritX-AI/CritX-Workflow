//! Compare catalog selections with the targets Cargo actually discovers in each checkout.
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path, process::Command};

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}
#[derive(Deserialize)]
struct Package {
    name: String,
    targets: Vec<Target>,
}
#[derive(Deserialize)]
struct Target {
    doctest: bool,
}

#[test]
fn doctest_suites_select_a_doctestable_target() -> Result<(), Box<dyn std::error::Error>> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog/fixtures");
    let workflow = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let siblings =
        std::env::var_os("CRITX_SIBLING_ROOT").map_or_else(|| workflow.join(".."), Into::into);
    let mut groups = BTreeMap::new();
    for suite in critx_runners::catalog::suites() {
        let suite = suite?;
        if suite.stages.iter().any(|s| s == "doctest") {
            groups
                .entry(suite.workspace.clone())
                .or_insert_with(Vec::new)
                .push(suite);
        }
    }
    for (workspace, suites) in groups {
        let root = match workspace.as_str() {
            "critx-workflow" => workflow.clone(),
            "rust-smoke" => fixtures.join("rust-smoke"),
            "sample" => fixtures.join("native-inputs/sample"),
            "regen" if siblings.join("ReGen").try_exists()? => siblings.join("ReGen"),
            name => {
                let path = siblings.join(name);
                if !path.try_exists()? {
                    eprintln!(
                        "Skipping {name} doctest selections: sibling checkout {} is absent",
                        path.display()
                    );
                    continue;
                }
                path
            }
        };
        let metadata = Command::new(env!("CARGO"))
            .current_dir(root)
            .args([
                "metadata",
                "--format-version",
                "1",
                "--no-deps",
                "--locked",
                "--offline",
            ])
            .output()?;
        assert!(
            metadata.status.success(),
            "{workspace}: {}",
            String::from_utf8_lossy(&metadata.stderr)
        );
        let metadata: Metadata = serde_json::from_slice(&metadata.stdout)?;
        for suite in suites {
            let mut applicable = false;
            for name in &suite.packages {
                let package = metadata
                    .packages
                    .iter()
                    .find(|p| &p.name == name)
                    .ok_or_else(|| format!("{}: missing package {name}", suite.id))?;
                applicable |= package.targets.iter().any(|target| target.doctest);
            }
            assert!(
                applicable,
                "{}: no selected package has a doctest target; remove the doctest stage",
                suite.id
            );
        }
    }
    Ok(())
}
