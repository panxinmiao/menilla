//! A converted model may leave a variation unlinked even when it has the same id.
use menilla_assets::source_creature_animation::{
    pick_linked_variation, publish_animation_selection_metadata, PreparedAnimations,
};

#[test]
#[ignore = "requires the installed HumanMale M2 and AnimationData.dbc"]
fn installed_body_uses_authored_variation_links_in_the_rig_and_prepared_selector() {
    let mut chain = benilla_formats::Chain::open(&benilla_formats::wow_data().unwrap()).unwrap();
    let path = r"Character\Human\Male\HumanMale.m2";
    let mut model = menilla_assets::decode_model(&chain, path, &[], false).unwrap();
    let mut bytes = chain.read(path).unwrap();
    let mut clips = benilla_formats::parse_m2_animations(&bytes);
    let (id, slots) = clips
        .iter()
        .find_map(|head| {
            let family: Vec<_> = clips
                .iter()
                .filter(|clip| clip.anim_id == head.anim_id)
                .map(|clip| clip.seq_index)
                .take(3)
                .collect();
            (family.len() == 3).then_some((head.anim_id, family))
        })
        .expect("an authored family with at least three variations");
    // Only the in-memory copy is changed. Skip the middle variation although it
    // would take this roll if the selector simply walked all matching ids.
    let table = u32::from_le_bytes(bytes[0x20..0x24].try_into().unwrap()) as usize;
    for (&slot, (weight, next)) in slots.iter().zip([
        (0_u16, slots[2] as u16),
        (32767, u16::MAX),
        (32767, u16::MAX),
    ]) {
        let row = table + 0x44 * slot;
        bytes[row + 0x14..row + 0x16].copy_from_slice(&weight.to_le_bytes());
        bytes[row + 0x40..row + 0x42].copy_from_slice(&next.to_le_bytes());
    }
    clips = benilla_formats::parse_m2_animations(&bytes);
    publish_animation_selection_metadata(&mut chain, &bytes, &clips, &mut model).unwrap();
    let prepared = PreparedAnimations::from_metadata(&model.metadata, false).unwrap();
    for (roll, slot) in [(17, slots[2]), (32767, slots[0])] {
        assert_eq!(
            prepared
                .animations
                .pick_variation(id, roll)
                .unwrap()
                .seq_index,
            slot
        );
        assert_eq!(
            pick_linked_variation(&clips, id, || roll, |clip| clip.into())
                .unwrap()
                .seq_index,
            slot
        );
    }
    // v1 caches written before links were persisted keep their previous file-order roll.
    for row in model.metadata["source_animation_selection"]["sequences"]
        .as_array_mut()
        .unwrap()
    {
        row.as_object_mut().unwrap().remove("variation_next");
    }
    let legacy = PreparedAnimations::from_metadata(&model.metadata, false).unwrap();
    assert_eq!(
        legacy.animations.pick_variation(id, 17).unwrap().seq_index,
        slots[1]
    );

    clips.retain(|c| c.seq_index != slots[2]);
    assert_eq!(
        pick_linked_variation(&clips, id, || 17, |clip| clip.into())
            .unwrap()
            .seq_index,
        slots[0]
    );
}
