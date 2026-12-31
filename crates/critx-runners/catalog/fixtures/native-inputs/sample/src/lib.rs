#[test]
fn invalid_argument_matches_fixture() {
    assert_eq!(
        sample_errno::invalid_argument().to_string(),
        include_str!("../expected.txt").trim()
    );
}
