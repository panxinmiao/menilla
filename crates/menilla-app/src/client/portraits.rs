//! Canonical token/unheld reads for the native 631 portrait booths.
//! No writable copy of selection, party records or object identity.
use super::NativeSession;
use menilla_assets::ui::portraits::SLOTS;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UnseenPortrait {
    Player(String),
    Pet { display: u32, file: String },
}
#[derive(Clone, Debug)]
pub(crate) struct PortraitSubject {
    pub token: &'static str,
    pub guid: Option<u64>,
    /// Only a held TYPEMASK_UNIT has an allocation/body to bake.
    pub allocation: Option<u64>,
    pub player: bool,
    pub display: Option<u32>,
    /// Party handover key, also the unheld-target GUID cache probe.
    pub occupant: Option<u64>,
    pub unseen: Option<UnseenPortrait>,
    pub needs_name: bool,
}
impl NativeSession {
    /// Render's drain posts into the existing next-frame field notice lane.
    /// Lua runs only after that frame's clock and posted world cuts are applied.
    pub(crate) fn queue_portrait_updates(&mut self, guids: &[u64]) {
        self.name_lane.extend(guids.iter().map(|&guid| {
            (
                super::group::stamp(),
                super::relation_host::FieldNotice::Portrait(guid),
            )
        }));
    }
    pub(super) fn discard_portrait_updates(&mut self) {
        self.name_lane
            .retain(|(_, n)| !matches!(n, super::relation_host::FieldNotice::Portrait(_)));
    }
    pub(super) fn flush_idle_portrait_updates(
        &mut self,
        bindings: &mut impl super::WorldHost,
        output: &mut super::SessionFrame,
    ) {
        // Other field notices may belong to an unfinished multipart packet.
        // Only the already-posted render notices need the packet-free path.
        for (at, notice) in std::mem::take(&mut self.name_lane) {
            if matches!(notice, super::relation_host::FieldNotice::Portrait(_)) {
                self.deliver_field_notice(notice, bindings, output);
            } else {
                self.name_lane.push((at, notice));
            }
        }
    }
    pub(crate) fn portrait_subjects(&self, drawn: &[String]) -> Vec<PortraitSubject> {
        SLOTS
            .into_iter()
            .map(|token| {
                let gated = token == "targettarget"
                    || token.starts_with("partypet")
                    || token == benilla_ui::script::LOOT_PORTRAIT_UNIT;
                let guid = if gated && !drawn.iter().any(|s| s == token) {
                    None
                } else if token == benilla_ui::script::LOOT_PORTRAIT_UNIT {
                    self.shared.borrow().loot.source()
                } else {
                    super::selection_host::resolve_token(&self.shared.borrow(), token)
                }
                .filter(|&g| g != 0);
                let s = self.shared.borrow();
                let held = guid
                    .and_then(|g| s.objects.object(g))
                    .filter(|o| o.fields.object_type_mask().is_some_and(|m| m & 8 != 0));
                let player = held.map_or_else(
                    || guid.is_some_and(benilla_protocol::guid::is_player),
                    |o| o.fields.object_type_mask().is_some_and(|m| m & 0x10 != 0),
                );
                let traits = guid.and_then(|g| s.names.player_traits(g));
                let unheld_art = token == "target" || token == "pet" || token.starts_with("party");
                let unseen = if held.is_some() || !unheld_art {
                    None
                } else if player {
                    traits.map(|(race, _, sex)| UnseenPortrait::Player(temporary_player(race, sex)))
                } else {
                    guid.and_then(|g| s.group.as_of_now().pet_record(g))
                        .map(|(_, r)| UnseenPortrait::Pet {
                            display: r.pet_model_id.map_or(0, u32::from),
                            file: temporary_pet(),
                        })
                };
                let occupant = if token.starts_with("party") && !token.starts_with("partypet")
                    || token == "target" && held.is_none()
                {
                    guid
                } else {
                    None
                };
                PortraitSubject {
                    token,
                    guid,
                    allocation: held.map(|o| o.allocation),
                    player,
                    display: held
                        .filter(|_| !player)
                        .and_then(|o| o.fields.unit_displayid())
                        .map(|d| d as u32),
                    occupant,
                    unseen,
                    needs_name: held.is_none() && occupant.is_some() && player && traits.is_none(),
                }
            })
            .collect()
    }
    /// Called once when a portrait registers this name-cache callback; the
    /// answer's source owner calls Portraits::name_landed at its packet place.
    pub(crate) fn request_portrait_name(&self, guid: u64) {
        let s = self.shared.borrow();
        s.names
            .wait_for_player(guid, super::names::NameCallback::Portrait);
        s.names
            .resolve_player(guid, super::query_cache::Ask::Event(&self.io.commands));
    }
    /// Next frame's notice drain resolves tokens now, after canonical commits.
    pub(crate) fn deliver_portrait_updates(&mut self, guids: &[u64]) {
        let Some(ui) = self.world_ui.as_mut() else {
            return;
        };
        ui.script.hosted(&mut ui.host, |script| {
            benilla_ui::script::origin::within(
                benilla_ui::script::origin::Origin::Allowed("ui_unit::field_events::signal_unit"),
                || {
                    for &guid in guids {
                        for event in ["UNIT_PORTRAIT_UPDATE", "UNIT_MODEL_CHANGED"] {
                            for token in script.unit_tokens_of(guid) {
                                script.fire_event(
                                    event,
                                    vec![benilla_ui::script::ScriptValue::Str(token)],
                                );
                            }
                        }
                    }
                },
            );
        });
    }
    /// The drain uses a unit-mask lookup, not the UI token or render cache.
    pub(crate) fn portrait_held_unit(&self, guid: u64) -> bool {
        self.shared
            .borrow()
            .objects
            .object(guid)
            .is_some_and(|o| o.fields.object_type_mask().is_some_and(|m| m & 8 != 0))
    }
}
fn temporary_pet() -> String {
    r"Interface\CharacterFrame\TemporaryPortrait-Pet.blp".into()
}
fn temporary_player(race: u8, sex: u8) -> String {
    let race = match race {
        1 => "Human",
        2 => "Orc",
        3 => "Dwarf",
        4 => "NightElf",
        5 => "Scourge",
        6 => "Tauren",
        7 => "Gnome",
        8 => "Troll",
        _ => return r"Interface\CharacterFrame\TemporaryPortrait.blp".into(),
    };
    format!(
        r"Interface\CharacterFrame\TemporaryPortrait-{}-{race}.blp",
        if sex == 1 { "Female" } else { "Male" }
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unheld_art_is_the_original_source_race_sex_or_pet_file() {
        assert_eq!(
            temporary_player(4, 1),
            r"Interface\CharacterFrame\TemporaryPortrait-Female-NightElf.blp"
        );
        assert_eq!(
            temporary_player(6, 0),
            r"Interface\CharacterFrame\TemporaryPortrait-Male-Tauren.blp"
        );
        assert_eq!(
            temporary_player(9, 1),
            r"Interface\CharacterFrame\TemporaryPortrait.blp"
        );
        assert_eq!(
            temporary_pet(),
            r"Interface\CharacterFrame\TemporaryPortrait-Pet.blp"
        );
    }
}

#[cfg(test)]
#[path = "portraits/queue_tests.rs"]
mod queue_tests;
