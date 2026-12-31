// SPDX-License-Identifier: Apache-2.0
use super::*;
#[test]
fn only_real_cells_have_source_targets() {
    let d = Draft::parse("| A | B | C |\r\n| :- | :-: | -: |\r\n| α ||\r\n").unwrap();
    let rows = d.view();
    let table = &rows[0];
    let elements = table["elements"].as_array().unwrap();
    assert_eq!(
        elements
            .iter()
            .filter(|v| v["kind"] == "cell")
            .map(|v| v["text"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["A", "B", "C", "α", ""]
    );
    assert_eq!(
        table["html"]
            .as_str()
            .unwrap()
            .matches("data-studio-element")
            .count(),
        elements.len()
    );
}
#[cfg(feature = "mutate")]
#[test]
fn edit_preserves_column_and_list_boundaries() {
    let d = Draft::parse("| A | B |\n| - | - |\n| one | two |\n\n- parent\n  - child\n").unwrap();
    assert_eq!(d.replacement("b1-e5", "a|b").unwrap(), r"a\|b");
    assert!(d.replacement("b1-e5", "a\nb").is_err());
    assert!(d.replacement("b2-e2", "- first\n- second").is_err());
    assert_eq!(d.replacement("b2-e2", "- revised").unwrap(), "- revised");
}
