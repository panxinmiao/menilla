//! Immutable packet receipt identities; no descriptor, pose or spell ownership.
use super::{combat_presentation::PresentationDebt, NativeSession};
use benilla_protocol::SessionEvent;
use menilla_session::world::{ObjectNotice, ObjectWorld};
use std::collections::BTreeMap;
#[derive(Clone, Debug)]
pub(crate) struct GoReceipt {
    pub(crate) event: SessionEvent,
    pub(crate) at: u64,
    pub(crate) owners: BTreeMap<u64, u64>,
    pub(crate) unit_caster: Option<u64>,
}
impl GoReceipt {
    pub(crate) fn capture(event: &SessionEvent, objects: &ObjectWorld) -> Self {
        let mut ids = Vec::new();
        if let SessionEvent::SpellGo {
            caster,
            unit_caster,
            hits,
            misses,
            ..
        } = event
        {
            ids.push(*caster);
            ids.push(*unit_caster);
            ids.extend(hits);
            ids.extend(misses.iter().map(|m| m.target));
        }
        if let SessionEvent::SpellChainTargets {
            caster, targets, ..
        } = event
        {
            ids.push(*caster);
            ids.extend(targets);
        }
        Self {
            unit_caster: match event {
                SessionEvent::SpellGo { unit_caster, .. } => objects
                    .object(*unit_caster)
                    .filter(|r| r.is_unit())
                    .map(|_| *unit_caster),
                _ => None,
            },
            event: event.clone(),
            at: super::group::stamp(),
            owners: ids
                .into_iter()
                .filter_map(|guid| objects.object(guid).map(|r| (guid, r.allocation)))
                .collect(),
        }
    }
}
/// Source display rebuild cut, at the display notify place before later field/packet edges.
pub(crate) fn display_notice(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
    names_watch: &super::names_watch::NamesWatch,
    creatures: Option<&benilla_formats::CreatureCatalog>,
) -> Option<PresentationDebt> {
    let (unit, allocation) = names_watch.display_rebuild_owner(notice, objects, creatures)?;
    Some(PresentationDebt::RebuildFx {
        unit,
        allocation,
        at: super::group::stamp(),
    })
}
/// The same first aura-array callback used by arm_aura_state_fx. Only its
/// ordering stamp/actual allocation crosses the pump, never descriptor copies.
pub(crate) fn aura_notice(
    notice: &ObjectNotice,
    objects: &ObjectWorld,
) -> Option<PresentationDebt> {
    let (guid, index, notify) = match notice {
        ObjectNotice::Field {
            guid,
            index,
            notify,
            ..
        }
        | ObjectNotice::FieldVisit {
            guid,
            index,
            notify,
            ..
        } => (*guid, *index, notify),
        _ => return None,
    };
    if notify.first_changed_visit(47..101) != Some(index) {
        return None;
    }
    let record = objects.object(guid).filter(|r| r.is_unit())?;
    Some(PresentationDebt::AuraFxEdge {
        unit: guid,
        allocation: record.allocation,
        at: super::group::stamp(),
    })
}
impl NativeSession {
    /// Root emits the cut beside the existing synchronous display-notify publication.
    pub(crate) fn collect_spell_fx_display_notice(&mut self, notice: &ObjectNotice) {
        let mut s = self.shared.borrow_mut();
        if let Some(debt) = display_notice(
            notice,
            &s.objects,
            &self.names_watch,
            Some(&self.catalogs.creatures),
        ) {
            s.combat_presentation.queue_fx_notice(debt);
        }
        if let Some(debt) = aura_notice(notice, &s.objects) {
            s.combat_presentation.queue_fx_notice(debt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{messages::ObjectType, EntityKind, ObjectFields};
    fn create(world: &mut ObjectWorld, guid: u64, unit: bool) {
        world
            .apply(&SessionEvent::ObjectCreate {
                guid,
                kind: if unit {
                    EntityKind::Unit
                } else {
                    EntityKind::GameObject
                },
                display_id: Some(1),
                position: [0.; 3],
                orientation: 0.,
                scale: 1.,
                speeds: None,
                mover: None,
                transport_progress: None,
                transport: None,
                spline: None,
                fields: ObjectFields::from_pairs(&[
                    (0, guid as u32),
                    (2, if unit { 9 } else { 0x21 }),
                    (4, 1f32.to_bits()),
                    (22, 1),
                    (131, 1),
                ])
                .into_created(if unit {
                    ObjectType::Unit
                } else {
                    ObjectType::GameObject
                }),
            })
            .unwrap();
        world.apply(&SessionEvent::ObjectUpdateEnd).unwrap();
    }
    fn go(caster: u64, unit_caster: u64) -> SessionEvent {
        SessionEvent::SpellGo {
            caster,
            unit_caster,
            spell_id: 133,
            cast_flags: 0,
            hits: vec![1],
            misses: vec![],
            target: Some(1),
            go_target: None,
            target_mask: 2,
            source: None,
            dest: Some([1.; 3]),
            ammo_display_id: None,
            item_caster: None,
        }
    }
    #[test]
    fn normalized_gameobject_guid_does_not_fabricate_the_required_unit_caster() {
        let mut world = ObjectWorld::default();
        create(&mut world, 1, true);
        create(&mut world, 2, false);
        let receipt = GoReceipt::capture(&go(2, 0), &world);
        assert!(receipt.owners.contains_key(&2));
        assert_eq!(
            receipt.unit_caster, None,
            "source m_casterUnit=0 skips cast/dest/projectile legs even while the GO is held"
        );
        let receipt = GoReceipt::capture(&go(1, 1), &world);
        assert_eq!(receipt.unit_caster, Some(1));
    }
    #[test]
    fn captured_cast_and_chain_allocations_never_rebind_to_a_reused_guid() {
        let mut world = ObjectWorld::default();
        create(&mut world, 1, true);
        let go = GoReceipt::capture(&go(1, 1), &world);
        let chain = GoReceipt::capture(
            &SessionEvent::SpellChainTargets {
                caster: 1,
                spell_id: 689,
                targets: vec![1],
            },
            &world,
        );
        world.apply(&SessionEvent::ObjectDestroyed(1)).unwrap();
        create(&mut world, 1, true);
        assert_ne!(go.owners[&1], world.object(1).unwrap().allocation);
        assert_eq!(
            go.owners, chain.owners,
            "both original packet receipts keep the same actual old owner"
        );
    }
}
