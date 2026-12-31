use critx_protocol::verification::{MAX_ARGV, VerifierDriver as Driver};
use critx_runners::catalog::{entry, tool, verifier};

/// Verifies: AC-12-3.
#[test]
fn installed_verifiers_select_bounded_commands_and_reports()
-> Result<(), Box<dyn std::error::Error>> {
    for (driver, program, reader) in [
        (Driver::CTest, "ctest", "junit"),
        (Driver::GTest, "gtest", "junit"),
        (Driver::CargoNextest, "cargo", "nextest-junit"),
        (Driver::CargoTest, "cargo", "text"),
        (Driver::Clippy, "cargo", "sarif@2.1.0"),
        (Driver::Miri, "cargo", "junit"),
        (Driver::ClangTidy, "clang-tidy", "clang-tidy"),
        (Driver::Cppcheck, "cppcheck", "cppcheck-xml"),
        (Driver::Kani, "cargo", "kani-json"),
        (Driver::Cbmc, "cbmc", "cbmc-json"),
        (Driver::FramaCWp, "frama-c", "critx-proof-receipt/1"),
        (Driver::Lean, "lake", "critx-proof-receipt/1"),
        (Driver::Z3, "z3", "critx-proof-receipt/1"),
    ] {
        let t = verifier(driver)?;
        assert_eq!(t.executable, program);
        assert_eq!(t.reader, reader);
        assert!(!t.argv.is_empty() && t.argv.len() <= MAX_ARGV);
        assert!(t.argv.iter().all(|arg| arg.len() <= 4096));
        assert_eq!(t.required_outputs.len(), 1);
        for role in t.required_outputs {
            assert_eq!(
                t.outputs.get(&role).ok_or("missing output")?.dialect,
                reader
            );
        }
        entry(&format!("tools/{}.policy.json", t.policy))?;
    }
    assert_eq!(tool("discover")?.reader, "nextest-population");
    assert!(verifier(Driver::CustomPinned).is_err());
    Ok(())
}
