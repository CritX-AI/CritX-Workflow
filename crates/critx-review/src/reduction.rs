//! Check whether review units separate items with shared touched support.
//! Packet decisions and waiver bases belong to `critx_protocol::review`.

/// `on` is in the support of `of`: it can affect it. Lean: one member of
/// `support of`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Support {
    pub of: u32,
    pub on: u32,
}

/// Two item IDs share support if one touched occurrence can affect both.
#[must_use]
pub fn shares_support(support: &[Support], touched: &[u32], a: u32, b: u32) -> bool {
    touched.iter().any(|&on| {
        support.contains(&Support { of: a, on }) && support.contains(&Support { of: b, on })
    })
}

/// Items with different labels must have disjoint touched support.
/// The caller supplies the packet's item IDs and the unit label for each ID.
pub fn admissible_units(
    support: &[Support],
    touched: &[u32],
    label: &impl Fn(u32) -> u32,
    items: &[u32],
) -> bool {
    items.iter().enumerate().all(|(i, &left)| {
        items.iter().take(i).all(|&right| {
            label(left) == label(right) || !shares_support(support, touched, left, right)
        })
    })
}

#[cfg(kani)]
mod proofs {
    use super::*;

    const N: usize = 3;
    const T: usize = 2;

    /// Lean: `units_independent`. Under an admissible labelling two items
    /// with different labels share no touched support: no touched occurrence
    /// is in the support of both. Bound: 3 items, 3 support rows, 2 touched
    /// identifiers; any 32-bit identifiers and labels.
    #[kani::proof]
    #[kani::unwind(5)]
    fn units_with_different_labels_share_no_touched_support() {
        let items: [u32; N] = kani::any();
        let item_length: usize = kani::any();
        kani::assume(item_length <= N);
        let rows: [Support; 3] = kani::any();
        let row_length: usize = kani::any();
        kani::assume(row_length <= 3);
        let touched: [u32; T] = kani::any();
        let touched_length: usize = kani::any();
        kani::assume(touched_length <= T);
        let labels: [u32; N] = kani::any();
        let rest: u32 = kani::any();
        // Any labelling of items: one label for each distinct item.
        let label = |item: u32| {
            let mut index = 0;
            while index < N {
                if items[index] == item {
                    return labels[index];
                }
                index += 1;
            }
            rest
        };
        let (support, touched) = (&rows[..row_length], &touched[..touched_length]);
        kani::assume(admissible_units(
            support,
            touched,
            &label,
            &items[..item_length],
        ));
        let left: usize = kani::any();
        let right: usize = kani::any();
        kani::assume(left < item_length && right < item_length);
        if label(items[left]) != label(items[right]) {
            assert!(!shares_support(support, touched, items[left], items[right]));
            let first: usize = kani::any();
            let second: usize = kani::any();
            let shared: usize = kani::any();
            kani::assume(first < row_length && second < row_length && shared < touched_length);
            kani::cover!(
                touched.len() == 2
                    && touched[0] != touched[1]
                    && rows[first].of == items[left]
                    && rows[second].of == items[right]
                    && rows[first].on == touched[0]
                    && rows[second].on == touched[1],
                "differently labeled items each have distinct touched support"
            );
            assert!(
                !(rows[first].of == items[left]
                    && rows[second].of == items[right]
                    && rows[first].on == touched[shared]
                    && rows[second].on == touched[shared])
            );
        }
    }
}
