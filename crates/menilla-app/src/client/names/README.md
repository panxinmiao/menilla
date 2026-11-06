# Source names owner

The cache, descriptor key selection and reply callbacks here come from benilla
`63167449d89a65dfc4f62400cacb1bbf54d9f1ff`. `NAMES-PROVENANCE.json` records the
source files and exact scope. Networking uses the existing `Sender<ClientCommand>`;
ObjectWorld remains the canonical object store.

`query_cache.rs` preserves three states in addition to a miss: a valid record,
a pending request, and a status-0 refusal. `Ask::Read` never sends. `Ask::New`
asks an unseen key once but leaves a refusal quiet. `Ask::Event` is the real
event/callback lookup and retries a refusal immediately, once while pending.
Zero is never looked up or sent. There is no invented TTL, retry timer or fixed
capacity eviction.

NameCache keeps players by GUID, pets by descriptor pet number and creature
records by descriptor entry. A held creature's name lookup reads its cached
record; its create/entry/display owner asks for that record. A companion pet
GUID with pet number zero still names a creature entry. A charmed creature with
a pet number names the pet cache. The source's documented unheld GUID fallback
is retained. Player response traits and all creature record fields survive
unchanged; a Connected name seed has no invented traits.

## Host integration

1. On Connected, `clear_world_session`, then `insert_player` with the actual
   self GUID/name and no traits. This is before the world UI file load reads it.
   Ordinary Worldport does not create a new name-cache world session.
2. At the real player/unit PostInit hook, call `lookup_fields`. In the actual
   pinned Rust helper this sends a pet/player name lookup **before** its
   creature record lookup; `resolve_display_records` only stamps display-row
   metadata and does not send. Preserve this implementation even though the
   source create-hook prose describes the reference client's display-first
   order. Do not add an extra eager template ask to make the prose true.
3. At the entry watcher, `resolve_creature(new_entry,guid,Ask::Event)`: a hit
   queues `name_update(guid)` at that callback place; a miss waits. At a real
   display-record rebuild, call `ask_creature_record`. Reactivation alone is
   not a rebuild: unchanged display records do not retry a refused template.
4. `apply_event(event,&objects)` handles PlayerName, PetName, CreatureName and
   InvalidatePlayer, returning `Some(debts)`; unrelated events return None.
   PlayerName must run ahead of other name-answer consumers. The record is
   already installed when those consumers read it. SavedAnswer remains the
   separate file owner's event, preceding CreatureName on the existing IO path.
5. Drop cache/shared mutable borrows before hosted callbacks. Execute the
   direct debts at the handler's place. Queue `debt.is_notice()` debts in the
   persistent packet lane, flushing after that packet's handlers/ends and
   before the next packet. Do not replay a whole frame after later packets
   have changed its objects/cache. Notice order is PlateRelease -> TooltipUnit
   -> PlateGate -> UNIT_NAME_UPDATE, then UNIT_CLASSIFICATION_CHANGED for a
   creature reply. Registered player waits keep their own order and source
   duplicates; they are not coalesced with the held-unit callback.
6. Live identity name reads use `resolve_fields` with Ask::New when a sender
   exists, otherwise Read. `names::live::answer_live` implements the two
   original NameLive families: PlayerNameQuery is read-only and authoritatively
   answers a miss as Some(None); UnitRecordQuery declines when no unit is held.
   It does not push a replacement UnitState/name snapshot.
7. UI teardown calls `free_store_callbacks`, running none. Connected clears
   unsaved player/pet stores; disconnect `clear_pending` keeps player answers
   but drops their pending asks and the pet store. The saved creature owner
   separately clears its pending asks, preserving benilla's reconnect behavior.

`NameDebt` describes obligations, not completed UI/gameplay actions. Missing
battlefield/dialog/trade/chat/auction consumers, plate/tooltip refreshers or
token-projected signals must remain explicit in the application's unbound
report. Merely returning or logging a debt does not implement its owner.

## Catalog and file boundaries

For UnitRecordQuery, supply the real `CreatureTypeTable` loaded by
`benilla_formats::load_creature_type_table` and the `HashMap<u32,ShapeshiftForm>`
loaded by `load_shapeshift_forms`. No full spell gameplay resource is needed.
The pure source resolver keeps positive form -> cached template (zero included)
-> shipped race-type precedence. Source absent-resource branches remain
available: a missing form table contributes no override, and missing localized
words answer no word. Record a load failure rather than substitute guessed
English names or an empty successful catalog. Creature family identity is a
separate host adapter over the actual family DBC and cached pet_family ID.

`file_creature(SessionEvent,&mut NameCache)` is the file owner's record installer.
It files the same complete record without live callbacks. `creature_store` and
`creature_store_mut` expose the source QueryCache interface for its actual
generation/valid-record/clear-pending policy. The file owner retains original
SavedAnswer bytes, realm/build/locale header, guarded state path, debounce and
exit write; no player or pet names are persisted here.

The core does not implement the complete ViewLog/notice-lane, relation/selection,
plate/tooltip or other query-store inventory. Its live adapter reads the current
held ObjectWorld; any broader historical lane view remains the app's existing
as-of-store owner, not a frame snapshot added by this cache.

Scoped tests are `client::query_cache::tests` (the 13 pure source laws) and
`client::names` (seven key/reply/lifetime boundaries plus one creature-type and
one actual hosted live-query test). Cargo and installed-client acceptance are
run centrally after the app wiring; these CPU contracts do not establish a live
server login or visual/OS nameplate acceptance.
