//! Canonical live-adapter contracts beyond the original pure relation matrix.
use super::{fixture::*, *};
use benilla_protocol::{EntityKind, SessionEvent};
use benilla_ui::script::{live, CallHost, CallTail, RelationAnswer, ScriptCall, UiScript};

const ME: u64 = 0x10;
const NPC: u64 = 0xf130_0001_2b00_0018;

fn hold(objects: &mut ObjectWorld, unit: &RelUnit, entry: u32) {
    let mut pairs: Vec<_> = store_of(unit).raw_fields().collect();
    pairs.extend([
        (0, unit.guid as u32),
        (1, (unit.guid >> 32) as u32),
        (3, entry),
        (18, unit.persuaded as u32),
        (19, (unit.persuaded >> 32) as u32),
        (36, u32::from(unit.race) | (u32::from(unit.class) << 8)),
        (147, unit.npc_flags),
    ]);
    objects.apply(&SessionEvent::ObjectCreate {
        guid: unit.guid,
        kind: if unit.is_player {
            EntityKind::Player
        } else {
            EntityKind::Unit
        },
        display_id: None,
        position: [0.; 3],
        orientation: 0.,
        scale: 1.,
        speeds: None,
        mover: None,
        transport_progress: None,
        transport: None,
        spline: None,
        fields: ObjectFields::from_pairs(&pairs).into_created(if unit.is_player {
            ObjectType::Player
        } else {
            ObjectType::Unit
        }),
    });
    assert!(objects.object(unit.guid).unwrap().is_unit());
}
struct Host {
    objects: ObjectWorld,
    names: NameCache,
    reputations: Reputations,
    roster: GroupRoster,
    factions: std::sync::Arc<FactionCatalog>,
    self_guid: Option<u64>,
}
impl Host {
    fn new() -> Self {
        Self {
            objects: ObjectWorld::default(),
            names: NameCache::default(),
            reputations: Reputations::default(),
            roster: GroupRoster::default(),
            factions: factions(),
            self_guid: None,
        }
    }
    fn live(&self) -> LiveRelations<'_> {
        LiveRelations {
            objects: &self.objects,
            names: &self.names,
            factions: Some(&self.factions),
            reputations: &self.reputations,
            roster: Some(&self.roster),
            self_guid: self.self_guid,
        }
    }
}
impl CallHost for Host {
    fn apply(&mut self, _: &mut UiScript, _: ScriptCall) -> Option<CallTail> {
        None
    }
    fn read_live(&mut self, ask: &mut LiveAsk<'_>) -> bool {
        self.live().answer_live(ask)
    }
}
fn ask(script: &mut UiScript, host: &mut Host, query: RelationQuery) -> RelationAnswer {
    let lua = script.lua().clone();
    script.hosted(host, |_| live::ask(&lua, &query).unwrap())
}

/// The source ECS-only test's invariant on the canonical native representation:
/// knowing a login guid is distinct from holding its active-player object.
pub(super) fn known_self_needs_its_actual_created_object() {
    let mut host = Host::new();
    assert_eq!(host.live().me(), None);
    host.self_guid = Some(ME);
    host.objects.begin(ME);
    assert_eq!(host.live().me(), None);
    hold(&mut host.objects, &player(ME, HUMAN), 0);
    assert_eq!(host.live().me().map(|unit| unit.guid), Some(ME));
    host.objects.world_load();
    assert_eq!(host.live().me_guid(), Some(ME), "worldport keeps SelfGuid");
    assert_eq!(host.live().me(), None, "the old avatar was destroyed");
    assert_eq!(host.live().unit(ME), None);
}

#[test]
fn hosted_queries_observe_template_landing_descriptor_changes_and_release_at_the_call() {
    let mut host = Host::new();
    host.self_guid = Some(ME);
    host.objects.begin(ME);
    hold(&mut host.objects, &flagged(player(ME, HUMAN), GHOST), 0);
    hold(&mut host.objects, &creature(NPC, ORC), 299);
    let mut script = UiScript::new().unwrap();
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::CanAttack(NPC, ME)),
        RelationAnswer::Flag(Some(false)),
        "an uncached creature cannot see a ghost"
    );
    host.names.apply_event(
        &SessionEvent::CreatureName {
            entry: 299,
            name: Some("Source creature".into()),
            subname: None,
            creature_type: Some(7),
            pet_family: 0,
            rank: 0,
            type_flags: 2,
            pet_spell_list: 0,
            display_id: 0,
            civilian: false,
            racial_leader: false,
        },
        &host.objects,
    );
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::CanAttack(NPC, ME)),
        RelationAnswer::Flag(Some(true)),
        "the actual template now supplies visibility"
    );
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::CanAttack(ME, NPC)),
        RelationAnswer::Flag(Some(true))
    );
    host.objects.apply(&SessionEvent::ObjectValues {
        guid: NPC,
        fields: ObjectFields::from_pairs(&[(46, NOT_SELECTABLE)]),
    });
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::CanAttack(ME, NPC)),
        RelationAnswer::Flag(Some(false)),
        "the next call reads the changed descriptor"
    );
    host.objects.apply(&SessionEvent::ObjectsRemoved(vec![NPC]));
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::Holds(NPC)),
        RelationAnswer::Holds(false)
    );
    assert_eq!(
        ask(&mut script, &mut host, RelationQuery::CanAttack(ME, NPC)),
        RelationAnswer::Flag(None)
    );
    assert!(
        host.objects.released(NPC).is_some(),
        "released storage is not a held unit"
    );
    assert!(script.errors().is_empty());
}

#[test]
fn held_reaction_uses_the_source_pre_self_neutral_and_player_zero_scales() {
    let mut host = Host::new();
    host.self_guid = Some(ME);
    host.objects.begin(ME);
    hold(&mut host.objects, &creature(NPC, ORC), 299);
    assert_eq!(host.live().held_reaction(NPC, false), Some(4));
    assert_eq!(host.live().player_reaction(NPC), Some(0));
    hold(&mut host.objects, &player(ME, HUMAN), 0);
    assert_eq!(host.live().held_reaction(ME, true), Some(0));
    assert_eq!(host.live().held_reaction(NPC, false), Some(2));
    assert_eq!(host.live().player_reaction(NPC), Some(2));
}
