//! Live answers from the packet-owned social list and Who array.
use super::{feed, ClientHost, SocialState, Tables, FRIEND_SLOTS, IGNORE_SLOTS};
use benilla_formats::AreaTableCatalog;
use benilla_ui::script::{live::LiveAsk, SocialAnswer, SocialRead};

fn read(
    social: &SocialState,
    read: SocialRead,
    areas: Option<&AreaTableCatalog>,
    names: Tables<'_>,
) -> SocialAnswer {
    let listed = |guids: &mut dyn Iterator<Item = u64>| guids.take_while(|&g| g != 0).count();
    match read {
        // `0x5ae490`: the guids from `+8` in steps of `0x20`, to the first 0.
        SocialRead::FriendCount => SocialAnswer::Count(listed(
            &mut social.slots.iter().take(FRIEND_SLOTS).map(|s| s.guid),
        )),
        // `0x5ae4b0` on `index − 1`, compared unsigned: slot 50 lies on `+0x640`.
        SocialRead::Friend(index) => {
            let slot = index.wrapping_sub(1) as usize;
            SocialAnswer::Friend(match social.slots.get(slot) {
                Some(s) => Some(feed::friend_row(s, areas, names)),
                None if slot == FRIEND_SLOTS => Some(feed::friend_row(
                    &feed::after_the_slots(social),
                    areas,
                    names,
                )),
                None => None,
            })
        }
        SocialRead::SelectedFriend => SocialAnswer::Index(social.selected_friend_index()),
        // `0x5ae550`: the guids from `+0x650` in steps of 8, to the first 0.
        SocialRead::IgnoreCount => SocialAnswer::Count(listed(
            &mut social.ignores.iter().take(IGNORE_SLOTS).copied(),
        )),
        // `0x5ae570`: `cmp edx,0x19; jbe` (`0x5ae576`), slot 25 the pending count at `+0x718`
        // and the dword after it, which nothing writes, held 0.
        SocialRead::IgnoreGuid(index) => {
            let slot = index.wrapping_sub(1) as usize;
            SocialAnswer::Guid(match social.ignores.get(slot) {
                Some(&guid) => guid,
                None if slot == IGNORE_SLOTS => u64::from(social.ignores_pending),
                None => 0,
            })
        }
        SocialRead::SelectedIgnore => SocialAnswer::Index(social.selected_ignore_index()),
        SocialRead::WhoCounts => SocialAnswer::WhoCounts {
            kept: social.who_count,
            total: social.who_total,
        },
        // `0x5ad71b` `cmp eax,[0xc2a120]; ja`: the kept count's own slot passes, reading what
        // an earlier answer left there.
        SocialRead::Who(index) => {
            let slot = index.wrapping_sub(1) as usize;
            // Deviation: after a full 50 the reference reads the 160 bytes past the array
            // (`0xc2a0f8`, the counts at `0xc2a120` among them); benilla answers the miss.
            SocialAnswer::Who(
                (slot <= social.who_count as usize)
                    .then(|| social.who_slots.get(slot))
                    .flatten()
                    .map(|e| feed::who_row(e, areas, names)),
            )
        }
    }
}

impl ClientHost {
    pub(in crate::client) fn social_read_live(&self, ask: &mut LiveAsk<'_>) -> bool {
        let shared = self.shared.borrow();
        let catalogs = &*self.catalogs;
        ask.answer(|q: &SocialRead| {
            Some(read(
                &shared.social,
                *q,
                Some(&catalogs.areas),
                catalogs.into(),
            ))
        })
    }
}
