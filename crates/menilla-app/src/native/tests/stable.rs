use super::*;
use benilla_protocol::{
    messages::{ObjectType, StabledPet},
    EntityKind, ObjectFields,
};
use menilla_assets::ui::ServicePreview;

const MASTER: u64 = 0xf130_0000_01ab_1234;
const BOAR_ENTRY: u32 = 113;
const BOAR_DISPLAY: u32 = 607;

#[test]
#[ignore = "requires installed MYTH_WOW_DATA and a headless GPU; MemoryNet"]
fn installed_native_stable_draws_the_stabled_pet_in_the_stock_model_pane() {
    let start = Destination {
        map: 90,
        position: [-733.636, 1.86838, -249.09],
        orientation: std::f32::consts::PI,
        label: "stable native fixture",
    };
    let (mut client, mut engine, mut elapsed, harness, _) = transfer_fixture(start);
    assert!(client
        .session
        .catalogs
        .creatures
        .model(BOAR_DISPLAY)
        .is_some());
    let send = |event| harness.events.send(event).unwrap();
    let [x, y, z] = start.position;
    send(SessionEvent::ObjectCreate {
        guid: MASTER,
        kind: EntityKind::Unit,
        display_id: Some(49),
        position: [x + 2., y, z],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&[
            (2, 9),
            (22, 100),
            (28, 100),
            (34, 10),
            (35, 1),
            (131, 49),
            (132, 49),
            (147, 8192),
        ])
        .into_created(ObjectType::Unit),
    });
    send(SessionEvent::ObjectUpdateEnd);
    send(SessionEvent::ListStabledPets {
        npc: MASTER,
        num_stable_slots: 1,
        pets: vec![StabledPet {
            pet_number: 37,
            creature_entry: BOAR_ENTRY,
            level: 10,
            name: "Stabledprobe".into(),
            loyalty: 2,
            slot: 1,
        }],
    });
    send(SessionEvent::CreatureName {
        entry: BOAR_ENTRY,
        name: Some("Stonetusk boar".into()),
        subname: None,
        creature_type: Some(1),
        pet_family: 5,
        rank: 0,
        type_flags: 0,
        pet_spell_list: 0,
        display_id: BOAR_DISPLAY,
        civilian: false,
        racial_leader: false,
    });
    wait(
        &mut client,
        &mut engine,
        &mut elapsed,
        "display-backed stable model",
        |client| {
            client.session.world_ui.as_ref().is_some_and(|ui| {
                ui.script.character_panes().iter().any(|p| {
                    p.name.as_deref() == Some("PetStableModel")
                        && p.guid == 0
                        && p.display == BOAR_DISPLAY
                        && p.copy.is_some()
                })
            })
        },
    );
    let (rect, stretch) = {
        let ui = client.session.world_ui.as_ref().unwrap();
        let rect = ui
            .script
            .extract()
            .into_iter()
            .find_map(|q| {
                (ui.script.quad_owner_name(q.target).as_deref() == Some("PetStableModel")
                    && matches!(q.content, benilla_ui::script::QuadContent::ModelPane { .. }))
                .then_some(q.rect)
                .flatten()
            })
            .unwrap();
        (rect, ui.source_screen().stretch)
    };
    let with_pet = engine.renderer.readback_pixels().unwrap();
    capture(&client, &mut engine, "stable-pet-preview");
    render_stock_pane_control(&mut client, &mut engine, |ui| {
        ui.set_service_preview(ServicePreview::Stable, None);
    });
    let without_pet = engine.renderer.readback_pixels().unwrap();
    let (width, height) = engine.size();
    let scale = height as f32 / 768.;
    let left = (rect.left * scale * stretch).max(0.) as u32;
    let right = (rect.right * scale * stretch).min(width as f32) as u32;
    let top = ((768. - rect.top) * scale).max(0.) as u32;
    let bottom = ((768. - rect.bottom) * scale).min(height as f32) as u32;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| ((y * width + x) * 4) as usize))
        .filter(|&i| with_pet[i..i + 3] != without_pet[i..i + 3])
        .count();
    assert!(
        changed > 500,
        "only {changed} pixels drew from the stable model target"
    );
}
