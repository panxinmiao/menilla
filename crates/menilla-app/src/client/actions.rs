//! Pinned631 source spell book, action slots and display tables.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::SpellCatalog;
use benilla_protocol::messages::ActionButton;
use std::collections::{BTreeSet, HashMap};
pub(crate) mod book;
pub(crate) mod forms;
pub(crate) mod live;
pub(crate) mod net;
pub(crate) mod reactive;
pub(crate) mod slots;
#[cfg(test)]
mod tests;
pub(crate) mod toggle;

/// The source action/book words. Descriptor, cast and cooldown facts are lent
/// by their owners when a getter or refresh runs.
#[derive(Default)]
pub(crate) struct Actions {
    pub(crate) book: PlayerActions,
    pub(crate) slots: ActionSlots,
    pub(crate) learned: LearnedAbilities,
    pub(crate) reactive: reactive::ReactiveList,
    pub(crate) usable: HashMap<u32, (bool, bool)>,
    pub(crate) counts: HashMap<u32, u32>,
}

impl Actions {
    pub(crate) fn game_entry(&mut self) {
        self.slots.game_entry();
        // Source spell::net::on_world_enter owns only this learned global;
        // the arriving spell book resets its own lists at SMSG_INITIAL_SPELLS.
        self.learned.feed_pet = None;
        self.reactive.reset();
        self.usable.clear();
        self.counts.clear();
    }
}

#[derive(Clone, Debug)]
pub(crate) enum ActionDebt {
    Signal {
        event: &'static str,
        args: Vec<benilla_ui::script::ScriptValue>,
    },
    /// A source handler's mirror store occurs before its queued slot signal.
    Slot {
        action: u32,
        word: Option<ActionButton>,
    },
    MacroSpell {
        id: u32,
        spell: u32,
    },
    Line {
        key: &'static str,
        arg: String,
    },
    Tutorial(u32),
    SendFailed(&'static str),
    Unbound(ActionBoundary),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionBoundary {
    ItemUse { entry: u32 },
    ItemSlotRecord { entry: u32 },
    PetBook { spell: u32 },
}

pub(crate) fn signal(event: &'static str) -> ActionDebt {
    ActionDebt::Signal {
        event,
        args: vec![],
    }
}

/// The source bar use resolves its stored word now; spell dispatcher toggles
/// and TryCast remain with the real cast owner, and macros run inside the VM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UseRoute {
    Empty,
    Spell {
        spell: u32,
        on_self: bool,
        may_cast: bool,
        action_bar: bool,
    },
    Macro(u32),
    Item {
        entry: u32,
    },
}
pub(crate) fn use_action(slots: &ActionSlots, press: &benilla_ui::script::ActionUse) -> UseRoute {
    let Some(slot) = u8::try_from(press.action.saturating_sub(1))
        .ok()
        .and_then(|slot| slots.buttons.get(&slot))
    else {
        return UseRoute::Empty;
    };
    match slot.kind {
        benilla_protocol::messages::ACTION_KIND_SPELL => UseRoute::Spell {
            spell: slot.action,
            on_self: press.on_self,
            may_cast: press.may_cast,
            action_bar: true,
        },
        benilla_protocol::messages::ACTION_KIND_ITEM => UseRoute::Item { entry: slot.action },
        kind => benilla_ui::script::macro_slot_id(kind, slot.action)
            .map_or(UseRoute::Empty, UseRoute::Macro),
    }
}

impl Spells {
    /// The source installs no Spells resource when Spell.dbc fails. Each
    /// auxiliary table independently keeps its source empty-table fallback.
    pub(crate) fn load(chain: &mut benilla_formats::Chain) -> anyhow::Result<Self> {
        fn optional<T: Default>(value: anyhow::Result<T>, name: &str) -> T {
            value.unwrap_or_else(|error| {
                log::warn!("ui_action: {name} unavailable: {error:#}");
                T::default()
            })
        }
        Ok(Self {
            catalog: benilla_formats::load_spell_catalog(chain)?,
            forms: optional(
                benilla_formats::load_shapeshift_forms(chain),
                "SpellShapeshiftForm.dbc",
            ),
            ranges: optional(benilla_formats::load_spell_ranges(chain), "SpellRange.dbc"),
            cast_times: optional(
                benilla_formats::load_spell_cast_times(chain),
                "SpellCastTimes.dbc",
            ),
            durations: optional(
                benilla_formats::load_spell_durations(chain),
                "SpellDuration.dbc",
            ),
            radii: optional(benilla_formats::load_spell_radii(chain), "SpellRadius.dbc"),
        })
    }

    #[cfg(test)]
    pub(crate) fn empty_for_tests() -> Self {
        Self {
            catalog: SpellCatalog::from_displays(HashMap::new()),
            forms: Default::default(),
            ranges: Default::default(),
            cast_times: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        }
    }
}

impl PlayerActions {
    pub(crate) fn has(&self, spell_id: u32) -> bool {
        self.spells.contains(&spell_id)
    }
}
/// The action slots (wire 0..119), the reference's slot arrays, which `0x4e58e0` writes inside the
/// call that places or clears one (`0x4e590a`), so the chunk's next verb reads the write, and
/// inside the spell packets' handlers that clear or replace one ([`spell_slots`]). Apart from
/// [`PlayerActions`] so the call host's bar verbs hold it alone ([`ActionBarSteps`]). The bar is
/// client-authoritative: vmangos stores a slot without a reply (`MasterPlayer::addActionButton`).
#[derive(Default)]
pub(crate) struct ActionSlots {
    /// Wire slot (0-based) to its packed action; the Lua action id is slot + 1.
    pub buttons: HashMap<u8, ActionButton>,
    /// `0xc4c2b4`: the words `SMSG_ACTION_BUTTONS` staged (`0x5e6680`), empty ones left out,
    /// which only our player's arrival loads into the bar ([`Self::load_staged`]). No game entry
    /// clears them.
    pub(crate) staged: HashMap<u8, ActionButton>,
    /// Whether the staged words are this login's and wait for our player's arrival to load them:
    /// set by `SMSG_ACTION_BUTTONS`, cleared by the load and by the game entry.
    unloaded: bool,
    /// Whether this login's bar holds what the arrival loaded: set by the load, cleared by the
    /// game entry, which empties the bar.
    loaded: bool,
}

impl ActionSlots {
    /// `SMSG_ACTION_BUTTONS`'s 120 words staged, every one replaced (`0x5e6680` into `0xc4c2b4`);
    /// the bar itself waits for our player's arrival.
    pub(crate) fn stage(&mut self, buttons: impl IntoIterator<Item = ActionButton>) {
        self.staged = buttons.into_iter().map(|b| (b.slot, b)).collect();
        self.unloaded = true;
    }

    /// Whether this login's staged words wait for the arrival's load ([`Self::stage`],
    /// [`Self::load_staged`]): a worldport's book, which vmangos sends ahead of its bar
    /// (`Player.cpp:19253`, `:19256`), finds the last staging loaded.
    pub(crate) fn staged_unloaded(&self) -> bool {
        self.unloaded
    }

    /// Our player's arrival's load of the staged words (`0x5deae2`-`0x5deb12`): each stored into
    /// the bar through `0x4e5d60`, but a word whose top nibble is clear and that `knows` does not
    /// hold (`0x60c740`, skipped at `0x5deaf5`), an empty word among them, whose slot keeps what it
    /// held. The 1-based ids stored, in slot order.
    pub(crate) fn load_staged(&mut self, knows: impl Fn(u32) -> bool) -> Vec<u32> {
        self.unloaded = false;
        self.loaded = true;
        let mut staged: Vec<ActionButton> = self.staged.values().copied().collect();
        staged.sort_by_key(|b| b.slot);
        let mut loaded = Vec::new();
        for b in staged {
            let word = (u32::from(b.kind) << 24) | b.action;
            if word & 0xf000_0000 == 0 && !knows(word) {
                continue;
            }
            self.buttons.insert(b.slot, b);
            loaded.push(u32::from(b.slot) + 1);
        }
        loaded
    }

    /// The game entry's reset (`ResetActionBarState 0x4e4f50`): every word 0, and no staging yet
    /// for this login.
    pub(crate) fn game_entry(&mut self) {
        self.buttons.clear();
        self.unloaded = false;
        self.loaded = false;
    }

    /// Whether our player's arrival has loaded this login's bar ([`Self::load_staged`]) since the
    /// game entry emptied it.
    pub(crate) fn loaded(&self) -> bool {
        self.loaded
    }
}

/// The known spells and the book's lists the registrar keeps, which the learn, unlearn and
/// supersede handlers write at their packet, the bar's slots apart ([`ActionSlots`]).
#[derive(Default)]
pub(crate) struct PlayerActions {
    /// The known spells (`SMSG_INITIAL_SPELLS` and the learns since), the reference's known-spell
    /// bits `0xb710fc` (`0x4b2603`): a set, which keeps no learn order.
    pub spells: BTreeSet<u32>,
    /// The order the profession lines' lists hold their spells (`CGPlayer_C + 0x1c74`): the login
    /// list in wire order (`0x5dea8b`-`0x5deab9` replays it through `LearnSpell 0x5e9c20`), each
    /// learn appended with no duplicate check (`0x5e9d72`), an unlearn taking out the last copy
    /// with the rest closing up (`0x5ea0fe`, `0x5ea123`).
    pub profession_order: Vec<u32>,
    /// The order the craft types' lists hold theirs (`+0x1cd0`): a learn appends a spell the list
    /// lacks (`0x5e9db3`, `0x5e9e0f`), an unlearn takes out its first copy (`0x5ea1b8`).
    pub craft_order: Vec<u32>,
    /// `CGPlayer_C+0x1d10`, the spell each effect slot holds (`0x5ea360`): written by a learn
    /// (`list_learn`), never cleared by an unlearn, emptied with the book.
    pub effect_slots: [Option<u32>; 4],
    /// `[0xb700b0]`: the known spells whose `Effect[0]` is `SPELL_EFFECT_OPEN_LOCK`, in learn
    /// order. The login list enters in wire order (`0x5dea8b`-`0x5deab9`), each learn appends at
    /// the tail with no duplicate check (`0x4b2665`-`0x4b2689`), and an unlearn removes the last
    /// copy and closes the gap (`0x4b2d60`-`0x4b2d87`). The lock resolver `0x5f83d0` and the
    /// item tooltip's lock walk `0x5da5e0` scan it from the front, so its order picks between
    /// 6478 "Opening" and 22810 "Opening - No Text", which open the same locks.
    pub openers: Vec<u32>,
    /// `[0xb71118]`: the dispel list, each `EffectMiscValue` of a registered spell's
    /// `SPELL_EFFECT_DISPEL` effects not aimed at an enemy, appended once at the registration
    /// (`0x4b26a2`-`0x4b26ee`). No unlearn takes one out; the book's reset empties it
    /// (`0x4b2486`-`0x4b24c2`). `raidFilter`'s debuff test reads it (`0x4b3920`).
    pub dispels: Vec<u32>,
    /// `[0xb70098]`, the spell `Stuck()` casts: the last registered spell whose `Effect[0]` is
    /// `SPELL_EFFECT_STUCK` (`0x4b2614`-`0x4b261d`); `None` is its 0, after the book's reset
    /// (`0x4b2433`).
    pub stuck_spell: Option<u32>,
    /// `[0xc4d2a8]` (count `[0xc4d2a4]`): `SMSG_INITIAL_SPELLS`'s list in wire order, which our
    /// player's arrival learns one spell at a time (`0x5dea8b`-`0x5deab9`).
    pub initial: Vec<u32>,
    /// `[0xb71108]` (count `[0xb71104]`): the form bar's spells in bar order, which the registrar
    /// grows one learn at a time and the book's reset empties ([`crate::ui_shapeshift`]).
    pub forms: Vec<u32>,
    /// The form-list edits since our latest create, while its arrival waits on the arrival lane:
    /// the reference's arrival runs inside the create's packet, ahead of every later learn, so the
    /// arrival's replay applies these after its own ([`crate::ui_world_enter`]).
    pub form_edits: Option<Vec<forms::FormEdit>>,
}

impl PlayerActions {
    /// Whether a known spell's first effect is `SPELL_EFFECT_DUAL_WIELD` (40): the reference's
    /// `[0xc4d770]`, which a learn of such a spell sets (`0x5e9fc1`-`0x5e9fcd`), its unlearn clears
    /// (`0x5ea269`-`0x5ea271`) and `0x5eab70` reads. No catalog, no such spell.
    pub(crate) fn knows_dual_wield(&self, spells: Option<&Spells>) -> bool {
        spells.is_some_and(|s| {
            self.spells
                .iter()
                .any(|&id| s.catalog.get(id).is_some_and(|sd| sd.effects[0] == 40))
        })
    }
}

/// The spell DBC catalogs, absent without client data; the cast-visual router shares the catalog.

pub(crate) struct Spells {
    pub(crate) catalog: SpellCatalog,
    /// Form id to its `SpellShapeshiftForm.dbc` row: `BonusActionBar` pages the bar
    /// (`GetBonusBarOffset 0x4e7620`), `flags1` holds the stance and cancel bits.
    pub(crate) forms: std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>,
    /// `SpellRange.dbc`, the `GetMinMaxRange 0x6e3480` inputs; empty on a failed load.
    pub(crate) ranges: benilla_formats::SpellRangeCatalog,
    /// `SpellCastTimes.dbc`, read through `CastingTimeIndex` (`GetCastTime 0x6e3340`).
    pub(crate) cast_times: benilla_formats::SpellCastTimeCatalog,
    /// `SpellDuration.dbc`: the `$d`/`$o` tokens' source (`GetDuration 0x6ea000`).
    pub(crate) durations: benilla_formats::SpellDurationCatalog,
    /// `SpellRadius.dbc`: the `$a` token's yards.
    pub(crate) radii: benilla_formats::SpellRadiusCatalog,
}

#[derive(Default)]
pub(crate) struct LearnedAbilities {
    /// `[0xb700e4]`: the known `SPELL_EFFECT_SKINNING` spell, which the skin click also casts.
    pub(crate) skinning: Option<u32>,
    /// `[0xb700e8]`: the known `SPELL_EFFECT_SKIN_PLAYER_CORPSE` spell; no cursor reads it yet.
    pub(crate) skin_player_corpse: Option<u32>,
    /// `[0xcecad8]`: the known `SPELL_EFFECT_FEED_PET` spell, latched by `0x6ea1d0` (from
    /// `0x5e9e49`); gate 3 of [`drop_item::drop_item_on_unit`] and the spell it casts. No unlearn
    /// clears it; the world entry does (`0x6e7311`).
    pub(crate) feed_pet: Option<u32>,
}

impl LearnedAbilities {
    /// The registrar's legs (`0x4b2623`-`0x4b263b`): each registered spell whose `Effect[0]` is
    /// skinning or the corpse skin overwrites its latch, so the last registered holds it.
    pub(crate) fn registered(&mut self, spell_id: u32, spells: Option<&Spells>) {
        let effect = spells
            .and_then(|s| s.catalog.get(spell_id))
            .map(|d| d.effects[0]);
        match effect {
            Some(benilla_formats::SPELL_EFFECT_SKINNING) => self.skinning = Some(spell_id),
            Some(SPELL_EFFECT_SKIN_PLAYER_CORPSE) => self.skin_player_corpse = Some(spell_id),
            _ => {}
        }
    }

    /// `LearnSpell`'s Feed Pet leg: a spell with no `Attributes & 0x20` (`0x5e9c8e`), no cast UI
    /// (`0x5e9d88`) and `SPELL_EFFECT_FEED_PET` first (`0x5e9e42`).
    pub(crate) fn learned(&mut self, spell_id: u32, spells: Option<&Spells>) {
        let latches = spells
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(|d| {
                d.attributes & benilla_formats::SPELL_ATTR_IS_TRADESKILL == 0
                    && (d.cast_ui as i32) <= 0
                    && d.effects[0] == SPELL_EFFECT_FEED_PET
            });
        if latches {
            self.feed_pet = Some(spell_id);
        }
    }

    /// `0x4b2c50`'s legs: a latch holding `spell_id` goes to 0 (`0x4b2c83`-`0x4b2c9d`).
    pub(crate) fn unregistered(&mut self, spell_id: u32) {
        for latch in [&mut self.skinning, &mut self.skin_player_corpse] {
            if *latch == Some(spell_id) {
                *latch = None;
            }
        }
    }

    /// `ResetSpellBook 0x4b23a0` zeroes the two registrar latches (`0x4b2439`, `0x4b243f`).
    pub(crate) fn book_reset(&mut self) {
        self.skinning = None;
        self.skin_player_corpse = None;
    }
}

/// The "Remove Insignia" effect, the second one `0x4b25e0` latches.
const SPELL_EFFECT_SKIN_PLAYER_CORPSE: u32 = 0x74;

/// The effect latched into `[0xcecad8]` at learn time (`0x5e9e42`); only Feed Pet 6991 has it.
const SPELL_EFFECT_FEED_PET: u32 = 0x65;
