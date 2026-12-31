//! Real compilation, linking, discovery, execution and doctest infrastructure evidence.
//! This fixture does not qualify any product.

/// Add two bounded fixture values.
///
/// ```
/// assert_eq!(critx_test_chain_smoke::add(19, 23), 42);
/// ```
pub fn add(left: u16, right: u16) -> u32 {
    u32::from(left) + u32::from(right)
}

#[cfg(test)]
mod tests {
    use super::add;

    #[test]
    fn ordinary_unit_test() {
        assert_eq!(add(0, u16::MAX), u32::from(u16::MAX));
    }

    #[test]
    fn byte_bound_source_expectation() {
        // A second independently bound source snapshot can change only this input
        // to 41 and exercise real test failure through the unchanged pipeline.
        let expected: u32 = include_str!("../expected.txt").trim().parse().unwrap();
        assert_eq!(add(19, 23), expected);
    }
}
