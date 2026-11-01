//! Fixed benilla ui_items::{quality_color,item_link_full}, without realm bindings.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
pub fn item_link(item_id: u32, name: &str, quality: u32) -> String {
    item_link_full(item_id, 0, 0, 0, name, quality)
}
pub fn item_link_full(
    item_id: u32,
    enchant_id: u32,
    random_property_id: u32,
    suffix_factor: u32,
    name: &str,
    quality: u32,
) -> String {
    let color = match quality {
        0 => "ff9d9d9d",
        2 => "ff1eff00",
        3 => "ff0070dd",
        4 => "ffa335ee",
        5 => "ffff8000",
        6 => "ffe6cc80",
        _ => "ffffffff",
    };
    let [item_id, enchant_id, random_property_id, suffix_factor] =
        [item_id, enchant_id, random_property_id, suffix_factor].map(|n| n as i32);
    format!(
        "|c{color}|Hitem:{item_id}:{enchant_id}:{random_property_id}:{suffix_factor}|h[{name}]|h|r"
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_links_keep_quality_signed_words_and_reset() {
        assert_eq!(
            item_link(42, "Name", 4),
            "|cffa335ee|Hitem:42:0:0:0|h[Name]|h|r"
        );
        assert_eq!(
            item_link_full(u32::MAX, u32::MAX - 1, 0x8000_0000, 7, "Name", 99),
            "|cffffffff|Hitem:-1:-2:-2147483648:7|h[Name]|h|r"
        );
    }
}
