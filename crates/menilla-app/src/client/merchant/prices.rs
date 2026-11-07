//! Pinned631 vendor price discount, shared by client-computed prices only.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::super::relations::{RelUnit, Relations};
/// `0x801620`, the f32 0.1 the reputation term loads (`0x612b9d`).
const REPUTATION_TERM: f32 = 0.1;
/// `0x8029c8`, the f32 0.05 each honor step adds (`0x612bcf`, `0x612bd7`).
const HONOR_STEP: f32 = 0.05;
/// `UNIT_FLAG_PVP`, bit 12 of the vendor's `UNIT_FIELD_FLAGS`, which the honor steps need
/// (`0x612bb4 shr ecx,0xc`).
const UNIT_FLAG_PVP: u32 = 0x1000;

/// `0x612b80`: 0.1 when the vendor's reaction to the player is at least 5, Honored (`0x612b98`,
/// signed), then, only at a vendor flagged `UNIT_FLAG_PVP`, 0.05 at an honor rank byte of 6 and
/// 0.05 more at 8 (`0x612bc9`, `0x612bcd`, unsigned), whatever the reaction. The f32 terms are
/// summed in f64 and never narrowed, so 0.15 is no f32.
pub(crate) fn price_discount(reaction: u8, vendor_unit_flags: u32, pvp_rank: u8) -> f64 {
    let mut d = if reaction >= 5 {
        f64::from(REPUTATION_TERM)
    } else {
        0.0
    };
    if vendor_unit_flags & UNIT_FLAG_PVP != 0 && pvp_rank >= 6 {
        d += f64::from(HONOR_STEP);
        if pvp_rank >= 8 {
            d += f64::from(HONOR_STEP);
        }
    }
    d
}

/// [`price_discount`] for `vendor` and the player `me`, whose descriptor is `player`: the vendor's
/// reaction toward the player (`vendor->UnitReaction(player)` at `0x612b93`), the vendor's own
/// `UNIT_FIELD_FLAGS` (`[[vendor+0x110]+0xa0]`) and the player's current honor rank,
/// `PLAYER_BYTES_3` byte 3 (`[[player+0xe68]+0x1f]`), not the highest rank held.
pub(crate) fn vendor_price_discount(
    rel: &Relations,
    vendor: &RelUnit,
    me: &RelUnit,
    player: &benilla_protocol::ObjectFields,
) -> f64 {
    price_discount(
        rel.reaction(vendor, me),
        vendor.flags,
        player.player_pvp_rank().unwrap_or(0),
    )
}
