//! ItemDisplayInfo[22] -> ItemVisuals -> ItemVisualEffects, pinned equipment/resolve.rs.
//! A display's valid row suppresses enchant visuals, including an empty row.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use anyhow::Result;
use benilla_formats::{Chain, EnchantCatalog, ItemVisualCatalog, M2Attachment};
use serde_json::{json, Value};

pub fn effective_visual(
    visuals: &ItemVisualCatalog,
    enchants: &EnchantCatalog,
    base: i32,
    slots: &[u32; 7],
) -> i32 {
    if visuals.effects(base).is_some() {
        return base;
    }
    slots
        .iter()
        .filter_map(|&id| enchants.visual(id))
        .next()
        .unwrap_or(0)
}

/// Glows rest at the item's bind-pose attachment, not on its animated emitter bone.
pub fn resolve(
    chain: &mut Chain,
    base: i32,
    enchants: &[u32; 7],
    points: &[M2Attachment],
) -> Result<Value> {
    let visuals = benilla_formats::load_item_visual_catalog(chain)?;
    let visual = if visuals.effects(base).is_some() {
        base
    } else if enchants.iter().all(|&id| id == 0) {
        0
    } else {
        let enchant_rows = benilla_formats::load_enchant_catalog(chain)?;
        effective_visual(&visuals, &enchant_rows, base, enchants)
    };
    let effects = visuals
        .effects(visual)
        .into_iter()
        .flat_map(|row| {
            row.iter().enumerate().filter_map(|(slot, path)| {
                let path = path.as_deref()?;
                let point = points.iter().find(|p| usize::from(p.id) == slot)?;
                Some(json!({"slot":slot,"source_m2":path,"source_offset":point.position}))
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"visual":visual,"effects":effects}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn display_row_suppresses_enchants_and_slot_order_preserves_signed_visual() {
        let visuals = ItemVisualCatalog::from_visuals(HashMap::from([(7, Default::default())]));
        let enchants = EnchantCatalog::from_rows(
            HashMap::from([(1, -1), (2, 0), (3, 9), (4, 10)]),
            HashMap::new(),
            HashMap::new(),
        );
        let slots = [1, 2, 3, 4, 0, 0, 0];
        assert_eq!(effective_visual(&visuals, &enchants, 7, &slots), 7);
        assert_eq!(effective_visual(&visuals, &enchants, -1, &slots), -1);
        assert_eq!(
            effective_visual(&visuals, &enchants, 0, &[3, 4, 0, 0, 0, 0, 0]),
            9
        );
        assert_eq!(effective_visual(&visuals, &enchants, 0, &[0; 7]), 0);
    }
}
