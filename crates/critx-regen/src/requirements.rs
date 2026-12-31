//! Import requirements from the operator's selected source and resource bytes.
pub use regen_core::requirement_set::FORMAT;
use regen_core::{Cancellation, Error, Result, contracts::Limits};
pub use regen_formats::requirement_set::{Imported, Input, Resources};
use regen_formats::{Profile, requirement_set};
/// File extensions select the source syntax. No platform or scope is inferred from prose.
pub fn import(
    source: Input<'_>,
    resources: &Resources<'_>,
    limits: &Limits,
    cancel: &dyn Cancellation,
) -> Result<Imported> {
    let profile = match std::path::Path::new(source.0)
        .extension()
        .and_then(|v| v.to_str())
    {
        Some("md") => Profile::CommonMark,
        Some("rst") => Profile::RstNeeds,
        Some("reqif") => Profile::Reqif,
        Some("sysml") => Profile::Sysml,
        _ => {
            return Err(Error::invalid(
                "requirement_source",
                "expected .md, .reqif, .rst or .sysml",
            ));
        }
    };
    requirement_set::import(profile, source, resources, limits, cancel)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markdown_preserves_declared_targets_and_source() -> Result<()> {
        let b = b"| ID | Shall | Acceptance | Strength | Targets |\n|---|---|---|---|---|\n| REQ-SCOPE-1 | The reader shall display Linux. | The label is visible. | V2 | sentinel-a, sentinel-b |\n";
        let r = import(
            ("spec.md", b),
            &Resources::default(),
            &Limits::bounded(),
            &regen_core::NeverCancel,
        )?;
        let [item] = r.set.requirements.as_slice() else {
            return Err(Error::invalid("requirements", "expected one requirement"));
        };
        let [source] = r.set.sources.as_slice() else {
            return Err(Error::invalid("sources", "expected one source"));
        };
        assert_eq!(
            item.targets.as_deref(),
            Some(["sentinel-a".to_owned(), "sentinel-b".to_owned()].as_slice())
        );
        assert_eq!(source.sha256, regen_core::sha256(b));
        Ok(())
    }
    #[test]
    fn markdown_import_does_not_invent_platform_scope() {
        let b=b"| ID | Shall | Acceptance | Strength |\n| --- | --- | --- | --- |\n| REQ-SCOPE-1 | The reader shall display Linux. | The label is visible. | V2 |\n";
        let r = import(
            ("spec.md", b),
            &Resources::default(),
            &Limits::bounded(),
            &regen_core::NeverCancel,
        )
        .unwrap();
        assert!(r.set.requirements[0].targets.is_none());
        assert!(r.undeclared.contains_key("REQ-SCOPE-1"));
        assert_eq!(r.set.sources[0].sha256, regen_core::sha256(b));
    }
}

#[cfg(test)]
mod native_formats {
    use super::*;
    #[test]
    fn native_extensions_use_the_selected_mapping_and_configuration() {
        macro_rules! fixture {
            ($file:literal) => {
                include_bytes!(concat!("../tests/fixtures/import/", $file)).as_slice()
            };
        }
        for (name, body) in [
            ("lock.reqif", fixture!("lock.reqif")),
            ("lock.rst", fixture!("lock.rst")),
            ("lock.sysml", fixture!("lock.sysml")),
        ] {
            let r = import(
                (name, body),
                &Resources {
                    mapping: (name != "lock.sysml")
                        .then_some(("mapping.json", fixture!("mapping.json"))),
                    needs_configuration: (name == "lock.rst")
                        .then_some(("ubproject.toml", fixture!("ubproject.toml"))),
                    ..Default::default()
                },
                &Limits::bounded(),
                &regen_core::NeverCancel,
            )
            .unwrap();
            assert_eq!(r.set.requirements.len(), 2);
            assert_eq!(r.set.mapping.is_some(), name != "lock.sysml");
            if name == "lock.rst" {
                assert!(
                    r.skipped
                        .iter()
                        .any(|id| id == "test_lock_engages_within_200_ms")
                );
            }
        }
        assert_eq!(
            import(
                ("unknown.xml", b""),
                &Resources::default(),
                &Limits::bounded(),
                &regen_core::NeverCancel
            )
            .err()
            .unwrap()
            .code,
            "requirement_source"
        );
    }
}
