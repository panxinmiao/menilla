//! Confirmed purse changes, sampled after the VM as in Benilla's sound/money.rs.
use super::Client;
use benilla_protocol::ObjectFields;

impl Client {
    pub(super) fn play_coinage_change(&mut self) {
        let objects = self.session.objects();
        let player = objects
            .active_player()
            .and_then(|guid| objects.object(guid));
        if coinage_changed(&mut self.previous_coinage, player.map(|p| &p.fields)) {
            self.audio.play_coin_sound();
        }
    }
}

fn coinage_changed(previous: &mut Option<u32>, player: Option<&ObjectFields>) -> bool {
    let Some(player) = player else {
        *previous = None;
        return false;
    };
    let Some(money) = player.player_money() else {
        return false;
    };
    previous.replace(money).is_some_and(|old| old != money)
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::{field::FIELD_PLAYER_FIELD_COINAGE, messages::ObjectType};

    #[test]
    fn the_first_purse_seeds_and_only_a_confirmed_change_plays() {
        let mut previous = None;
        let empty = ObjectFields::from_pairs(&[]).into_created(ObjectType::Player);
        let funded = ObjectFields::from_pairs(&[(FIELD_PLAYER_FIELD_COINAGE, 125)]);
        assert!(!coinage_changed(&mut previous, Some(&empty)));
        assert!(coinage_changed(&mut previous, Some(&funded)));
        assert!(!coinage_changed(&mut previous, Some(&funded)));
        // A partial descriptor cannot masquerade as a zero balance.
        assert!(!coinage_changed(
            &mut previous,
            Some(&ObjectFields::from_pairs(&[]))
        ));
        assert!(coinage_changed(&mut previous, Some(&empty)));
        assert!(!coinage_changed(&mut previous, None));
        assert!(!coinage_changed(&mut previous, Some(&funded)));
    }
}
