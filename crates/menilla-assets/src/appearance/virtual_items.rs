//! Virtual unit items use supplied display/info fields, never display-name guesses.
use anyhow::Result;
use benilla_formats::{
    load_item_display_catalog, parse_m2_attachments, parse_m2_skeleton, Chain, RenderSubmesh,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The Unit virtual-item descriptor fields are independent of its display id.
/// None retains the source missing-field default without claiming a weapon class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualItem {
    pub display: u32,
    pub class: Option<u8>,
    pub subclass: Option<u8>,
    pub inventory_type: Option<u8>,
    pub material: Option<u8>,
    pub sheath: Option<u8>,
}
impl VirtualItem {
    pub fn display(display: u32) -> Self {
        Self {
            display,
            ..Self::default()
        }
    }
}

/// Canonical UNIT_VIRTUAL_ITEM slots on a non-character unit body. Like live
/// player props, every equipped slot retains one carrier across sheath moves.
pub fn append_source_slots(
    chain: &mut Chain,
    body: &[u8],
    items: [VirtualItem; 3],
    sheath: u8,
    meshes: &mut Vec<RenderSubmesh>,
) -> Result<Vec<Value>> {
    if items.iter().all(|item| item.display == 0) {
        return Ok(vec![]);
    }
    let displays = load_item_display_catalog(chain)?;
    let points = parse_m2_attachments(body)?;
    let bones = parse_m2_skeleton(body)?.bones.len();
    if bones == 0 {
        return Ok(vec![]);
    }
    let mut rows = Vec::new();
    for (slot, item) in items.into_iter().enumerate() {
        if item.display == 0 {
            continue;
        }
        let live = super::equipment::held_item_attachment(
            slot,
            u32::from(item.inventory_type.unwrap_or(0)),
            item.sheath.unwrap_or(0),
            sheath,
        );
        let fallback = if slot == 0 {
            1
        } else if slot == 1 && item.inventory_type == Some(14) {
            0
        } else if slot == 2 && item.inventory_type != Some(15) {
            1
        } else {
            2
        };
        let live = live.filter(|at| points.iter().any(|point| point.id == *at));
        let attach = live.unwrap_or(fallback);
        if !points.iter().any(|point| point.id == attach) {
            continue;
        }
        if let Some(mut row) = super::equipment::append_item(
            chain,
            &displays,
            item.display,
            0,
            if slot == 1 && item.inventory_type == Some(14) {
                "Shield"
            } else {
                "Weapon"
            },
            attach,
            false,
            slot == 2,
            0,
            0,
            &points,
            bones,
            meshes,
        )? {
            row["held_slot"] = json!(slot);
            row["held_item_facts"] = serde_json::to_value(item)?;
            row["inventory_slot"] = json!(15 + slot);
            row["requires_live_palette"] = json!(true);
            row["initially_visible"] = json!(live.is_some());
            rows.push(row);
        }
    }
    Ok(rows)
}

/// Prepares all host-declared display changes in the body's existing palette.
/// Runtime switching changes only equipment gates; the body driver is retained.
pub fn append(
    chain: &mut Chain,
    body: &[u8],
    phases: &[[VirtualItem; 2]],
    meshes: &mut Vec<RenderSubmesh>,
) -> Result<Vec<Value>> {
    if phases.iter().flatten().all(|item| item.display == 0) {
        return Ok(Vec::new());
    }
    let displays = load_item_display_catalog(chain)?;
    let points = parse_m2_attachments(body)?;
    let bones = parse_m2_skeleton(body)?.bones.len();
    let mut prepared = Vec::new();
    for phase in phases {
        for (hand, item) in phase.iter().copied().enumerate() {
            if item.display == 0
                || prepared.iter().any(|row: &Value| {
                    row["held_slot"] == json!(hand) && row["display_id"] == json!(item.display)
                })
            {
                continue;
            }
            // Source resolve_equipment defaults missing virtual info to zero;
            // drawn slot placement then uses right/left, except an explicit shield.
            let shield = item.inventory_type == Some(14);
            let attach = if hand == 0 {
                1
            } else if shield {
                0
            } else {
                2
            };
            if let Some(mut row) = super::equipment::append_item(
                chain,
                &displays,
                item.display,
                0,
                if shield { "Shield" } else { "Weapon" },
                attach,
                false,
                false,
                0,
                0,
                &points,
                bones,
                meshes,
            )? {
                row["held_slot"] = json!(hand);
                row["virtual_item"] = serde_json::to_value(item)?;
                prepared.push(row);
            }
        }
    }
    Ok(prepared)
}
