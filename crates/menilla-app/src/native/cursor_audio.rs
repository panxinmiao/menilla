//! Cursor gesture sounds after the world UI pass, from Benilla's sound/ui.rs.
use super::Client;
use benilla_formats::ItemGesture;
use benilla_ui::script::CursorPayload;
use menilla_audio::Bus;

const CURSOR_GRAB: u32 = 902;
const CURSOR_DROP: u32 = 903;

#[derive(Default)]
pub(super) struct CursorAudio {
    vm: u64,
    previous: Option<CursorPayload>,
}

impl Client {
    pub(super) fn play_cursor_gestures(&mut self) {
        let Some(ui) = self.session.world_ui.as_ref() else {
            return;
        };
        if self.cursor_audio.vm != ui.script.session() {
            self.cursor_audio.vm = ui.script.session();
            self.cursor_audio.previous = None;
        }
        let now = ui.script.cursor_payload();
        if self.cursor_audio.previous == now {
            return;
        }
        let old = self.cursor_audio.previous.take();
        // Changing the source slot or stack count of a held item is silent.
        let same_item = matches!((&old, &now),
            (Some(CursorPayload::Item(old)), Some(CursorPayload::Item(new))) if old.item_id == new.item_id
        );
        if !same_item {
            if let Some(outgoing) = &old {
                self.play_cursor_gesture(outgoing, ItemGesture::PutDown);
            }
            if let Some(incoming) = &now {
                self.play_cursor_gesture(incoming, ItemGesture::Pickup);
            }
        }
        // A template missing at the gesture is silent, even if it arrives next frame.
        self.cursor_audio.previous = now;
    }

    fn play_cursor_gesture(&mut self, payload: &CursorPayload, gesture: ItemGesture) {
        let drop = gesture == ItemGesture::PutDown;
        // Clearing a preview plays its item sound before the generic drop (0x49526a, 0x495291).
        let preview_drop = drop.then_some(CURSOR_DROP);
        let (entry, generic) = match payload {
            CursorPayload::Item(item) => (Some(item.item_id), None),
            CursorPayload::Merchant(item) => (Some(item.item_id), preview_drop),
            CursorPayload::Ammo(ammo) => (Some(ammo.item_id), preview_drop),
            CursorPayload::Action(item) => (Some(item.action), preview_drop),
            CursorPayload::Money(_) => return self.audio.play_coin_sound(),
            CursorPayload::Spell(_)
            | CursorPayload::Macro(_)
            | CursorPayload::PetAction(_)
            | CursorPayload::StablePet(_) => {
                (None, Some(if drop { CURSOR_DROP } else { CURSOR_GRAB }))
            }
        };
        if let Some(display) = entry.and_then(|id| self.session.cached_item_display(id)) {
            self.play_item_gesture(display, gesture);
        }
        if let Some(kit) = generic {
            if let Err(error) = self
                .audio
                .source_play_kit(kit, None, Bus::Sfx, Default::default())
            {
                log::debug!("cursor sound {kit}: {error:#}");
            }
        }
    }
}
