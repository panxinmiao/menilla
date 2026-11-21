//! Social requests and row selection at the stock Lua call boundary.
use benilla_ui::{
    crt::str_cmp_i,
    script::{SocialCall, TutorialCall, UiScript},
};
use menilla_session::ClientCommand;

use super::{query, ChatLine, ClientHost, SharedState, FRIEND_SLOTS, IGNORE_SLOTS};
use crate::client::{query_cache::Ask, tutorial};

impl ClientHost {
    pub(in crate::client) fn social_call(&mut self, script: &mut UiScript, call: SocialCall) {
        let mut failure = None;
        let mut s = self.shared.borrow_mut();
        let SharedState {
            social,
            names,
            commands,
            tutorials,
            ..
        } = &mut *s;
        let command = match call {
            SocialCall::ShowFriends => Some(ClientCommand::FriendListRequest),
            SocialCall::AddFriend(name) => {
                tutorials.apply(TutorialCall::Flag(tutorial::id::FRIENDS), commands);
                Some(ClientCommand::AddFriend { name })
            }
            SocialCall::RemoveFriendIndex(index) => social
                .slots
                .get(slot_index(index))
                .filter(|slot| slot.guid != 0)
                .map(|slot| ClientCommand::DelFriend { guid: slot.guid }),
            SocialCall::RemoveFriendName(name) => {
                let guid = social.slots.iter().find_map(|slot| {
                    let cached = slot.name.as_deref()?;
                    (str_cmp_i(cached, &name) == 0).then_some(slot.guid)
                });
                if guid.is_none() {
                    failure = Some(ChatLine::key("ERR_FRIEND_NOT_FOUND"));
                }
                guid.map(|guid| ClientCommand::DelFriend { guid })
            }
            SocialCall::SelectFriend(index) => {
                let index = slot_index(index);
                if index != FRIEND_SLOTS {
                    social.selected_friend = social.slots.get(index).map_or(0, |slot| slot.guid);
                }
                None
            }
            SocialCall::AddIgnore(name) => match ignore_named(social, names, &name) {
                Some((_, cached)) => {
                    failure = Some(super::named_line("ERR_IGNORE_ALREADY_S", cached));
                    None
                }
                None => Some(ClientCommand::AddIgnore { name }),
            },
            SocialCall::DelIgnore(name) => match ignore_named(social, names, &name) {
                Some((guid, _)) => Some(ClientCommand::DelIgnore { guid }),
                None => {
                    failure = Some(ChatLine::key("ERR_IGNORE_NOT_FOUND"));
                    None
                }
            },
            SocialCall::AddOrDelIgnore(name) => Some(match ignore_named(social, names, &name) {
                Some((guid, _)) => ClientCommand::DelIgnore { guid },
                None => ClientCommand::AddIgnore { name },
            }),
            SocialCall::SelectIgnore(index) => {
                let index = slot_index(index);
                social.selected_ignore = match social.ignores.get(index) {
                    Some(&guid) => guid,
                    None if index == IGNORE_SLOTS => u64::from(social.ignores_pending),
                    None => 0,
                };
                None
            }
            SocialCall::Who(filter) => {
                let tags = query::WhoTags::from_texts(
                    query::WHO_TAG_KEYS.map(|key| script.global_text(key)),
                );
                let request = query::parse(
                    &filter,
                    &tags,
                    Some(&self.catalogs.areas),
                    (&*self.catalogs).into(),
                );
                Some(ClientCommand::Who {
                    request: Box::new(request),
                })
            }
            SocialCall::SortWho(sort_type) => {
                social.who_sort.promote(&sort_type);
                social.sort_who(Some(&self.catalogs.areas), (&*self.catalogs).into());
                None
            }
            SocialCall::LfgQuery { criterion, class } => {
                Some(ClientCommand::LfgQuery { criterion, class })
            }
            SocialCall::SetLookingForGroup { slots, comment } => {
                Some(ClientCommand::SetLookingForGroup { slots, comment })
            }
        };
        if let Some(command) = command {
            let _ = commands.send(command);
        }
        drop(s);
        if let Some(line) = failure {
            line.show(script, &self.shared);
            script.signal_point(self);
        }
    }
}

fn slot_index(index: u32) -> usize {
    index.wrapping_sub(1) as usize
}

fn ignore_named<'a>(
    social: &super::SocialState,
    cache: &'a crate::client::names::NameCache,
    name: &str,
) -> Option<(u64, &'a str)> {
    social.ignores.iter().find_map(|&guid| {
        let cached = cache.resolve_player(guid, Ask::Read)?;
        (str_cmp_i(cached, name) == 0).then_some((guid, cached))
    })
}
