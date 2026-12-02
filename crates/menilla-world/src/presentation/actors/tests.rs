use super::*;

#[test]
fn only_doors_and_buttons_lose_their_hull_when_the_server_opens_them() {
    use benilla_protocol::field::FIELD_GAMEOBJECT_STATE;

    let solid = |words: &[(u16, u32)]| {
        let fields = ObjectFields::from_pairs(words);
        collision::gameobject_solid(ActorInput {
            guid: 1,
            kind: EntityKind::GameObject,
            fields: &fields,
            position_wow: [0.; 3],
            orientation: 0.,
        })
    };
    // VMaNGOS can omit both zero words on a door seen already open.
    assert!(!solid(&[]));
    assert!(solid(&[(FIELD_GAMEOBJECT_STATE, 1)]));
    assert!(!solid(&[(FIELD_GAMEOBJECT_STATE, 2)]));
    let type_id = 21; // GAMEOBJECT_TYPE_ID
    assert!(solid(&[(type_id, 1), (FIELD_GAMEOBJECT_STATE, 1)]));
    assert!(!solid(&[(type_id, 1), (FIELD_GAMEOBJECT_STATE, 0)]));
    assert!(solid(&[(type_id, 3), (FIELD_GAMEOBJECT_STATE, 0)])); // chest
    assert!(solid(&[(type_id, 15)])); // moving transport
}

#[test]
fn scale_retarget_starts_from_the_shown_scale_and_lands_at_two_seconds() {
    let mut scale = ScaleEase::new(1.);
    scale.retarget(3.);
    assert!((scale.advance(1.) - 2.).abs() < 1e-6);
    scale.retarget(4.);
    assert!(
        (scale.sample() - 2.).abs() < 1e-6,
        "retarget does not snap to the old target"
    );
    assert!((scale.advance(1.) - 3.).abs() < 1e-6);
    assert_eq!(scale.advance(1.), 4.);
}
#[test]
fn descriptor_scale_already_contains_the_dbc_display_scale() {
    let fields = ObjectFields::from_pairs(&[(4, 2.5f32.to_bits())]);
    let input = ActorInput {
        guid: 1,
        kind: EntityKind::Unit,
        fields: &fields,
        position_wow: [0.; 3],
        orientation: 0.,
    };
    assert_eq!(source::scale(input), 2.5);
}

#[test]
fn refused_item_reply_settles_the_real_descriptor_slot_without_a_retry_or_display_guess() {
    let entry = 1234;
    let field = benilla_protocol::field::FIELD_PLAYER_VISIBLE_ITEM_1_CREATOR + 2 + 12 * 3;
    let fields = ObjectFields::from_pairs(&[(field, entry)])
        .into_created(benilla_protocol::messages::ObjectType::Player);
    let mut items = BTreeMap::new();
    assert_eq!(
        source::player_equipment(&fields, &items).unwrap_err(),
        vec![entry]
    );
    items.insert(entry, VirtualItem::default());
    let naked = source::player_equipment(&fields, &items)
        .expect("server refusal releases the held appearance");
    assert_eq!(naked[3].display, 0);
    items.insert(entry, VirtualItem::display(777));
    let shirt = source::player_equipment(&fields, &items).unwrap();
    assert_eq!(
        shirt[3].display, 777,
        "entry id is never interpreted as a display id"
    );
}
