//! Opaque, non-dereferenceable identities for `to_pointer`, not heap addresses.
//!
//! Object handles are stable while rooted. The type must participate too: the
//! table, closure and interned-string arenas may all contain the same handle.

pub(super) fn bits(kind: u32, id: u32) -> usize {
    #[cfg(target_pointer_width = "64")]
    {
        // Preserve the pinned native adapter's exact identity representation.
        ((u64::from(kind) << 40) | (u64::from(id) << 4) | 8) as usize
    }
    #[cfg(target_pointer_width = "32")]
    {
        bits32(kind, id) as usize
    }
}

#[cfg(any(target_pointer_width = "32", test))]
fn bits32(kind: u32, id: u32) -> u32 {
    // Two low bits distinguish the three object classes without dropping the
    // high handle bits. A wasm32 address space cannot hold 2^30 arena objects:
    // each table/function occupies more than four bytes, and strings already
    // have a 24-bit id limit. Check the boundary rather than truncate it, so an
    // invalid/future larger handle can never alias a different live object.
    assert!(kind <= 3, "invalid Lua object identity class");
    id.checked_mul(4)
        .and_then(|value| value.checked_add(kind))
        .expect("Lua object identity exceeds the 32-bit address space")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn wasm_identities_keep_high_handles_distinct_across_object_classes() {
        let mut seen = HashSet::new();
        // Include values that a truncation of the old id<<4 loses, the full
        // string-id boundary, and the largest encodable 32-bit arena handle.
        for id in [0, 1, (1 << 24) - 1, 1 << 28, (1 << 30) - 1] {
            for kind in 1..=3 {
                let identity = bits32(kind, id);
                assert_ne!(identity, 0);
                assert!(seen.insert(identity), "class/handle identity collision");
                assert_eq!(identity >> 2, id);
                assert_eq!(identity & 3, kind);
            }
        }
    }

    #[test]
    #[should_panic(expected = "exceeds the 32-bit address space")]
    fn wasm_rejects_an_unrepresentable_handle_instead_of_aliasing_it() {
        bits32(1, 1 << 30);
    }

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn native_pointer_values_match_the_pinned_adapter() {
        for kind in 0..=3 {
            for id in [0, 1, (1 << 24) - 1, u32::MAX] {
                let original = ((kind as usize) << 40) | ((id as usize) << 4) | 8;
                assert_eq!(bits(kind, id), original);
            }
        }
    }
}
