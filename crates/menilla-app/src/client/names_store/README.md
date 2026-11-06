# Creature template file owner

`CreatureStoreFile` extracts benilla `63167449`'s `WdbFile<NameCache>` and its
`SavedCache for NameCache` implementation. The canonical decoded records remain
in `NameCache`. This owner keeps only the original creature answer bodies and
the source file's realm, generation, dirty bit and virtual-time accumulator.

## Integration order

1. Construct with the explicit `StateStore` and the actual `Chain::locale()` used
   by login. A locale's configured tag can differ from its DBC-column name:
   `enGB` reads column zero but keeps its own tag, and missing Wow.ini has tag 0.
2. At the source `PreUpdate` place, before Update readers, derive the current
   identity from the roster's `pending_pick` and matching character. The source
   uses its realm name, or the explicit source fallback `Realm` if absent. When
   this identity exists, call `load_realm(realm, names)` first. Then call
   `tick(virtual_delta_secs, names)` every frame, including frames without an
   identity. Neither system has a ClientState or loading gate.
3. At each `SavedAnswer` packet, call `keep_answer` before the decoded
   `CreatureName` is committed by the live name handler. Its `true` result
   identifies only `SMSG_CREATURE_QUERY_RESPONSE`; a short body is recognized but
   cannot alter the body bank. There is no parsed-record reconstruction of bytes.
4. On Disconnected, the caller clears only
   `names.creature_store_mut().clear_pending()`. The records and raw bank stay.
   Connected clears/initializes the unsaved player/pet stores through their own
   source handler. UI teardown frees callback lists without clearing records or
   firing callbacks, through the name-cache owner.
5. On application exit, `flush(names)` ignores the periodic wait. The source
   does not add an extra creature-file flush to the ordinary Logout command.
   Surface every returned error through the session's existing diagnostic path.

The 10-second value is a periodic virtual-time check: every frame adds the
actual source delta; reaching 10 resets the accumulator to zero and tries a
write. Answers, immediate flushes and realm loads do not restart it. No wall
clock or additional timer is introduced.

## File and failure laws

The path is `state_home/cache/<file_token(realm)>/creaturecache.bin`. The token
keeps Unicode letters/digits and changes other characters to `_`, or uses
`unknown` for an empty name. The header still compares the exact original realm
bytes. Different realm names can share a sanitized directory; a mismatching
header remains cold rather than serving the other realm's templates. This is
the source fork's own container, not a claim of stock `.wdb` compatibility.

The five little-endian dwords are tag `0x574d4f42`, build `0x16f3`, the real
locale tag, container format `1`, and realm UTF-8 byte length. Exact realm bytes
follow, then `{key, body_length, original_body}` entries and two zero dwords.
The source decoder accepts key zero irrespective of its size word and ignores
trailing bytes; short headers/entries and mismatching header fields are cold.
An individually malformed protocol body is ignored without dropping other
valid container entries. A live record already present before load wins over
disk, and disk installs use `names::file_creature`, without callbacks.

Refusal bodies remove their top-bit-cleared key. A write sorts valid decoded
keys and includes only those possessing original bytes. Pending, refused,
player and pet records never enter this file. Raw-body arrivals can require a
write even when the decoded store's generation has not changed.

Writes preserve source create-parent -> temporary file -> write_all ->
sync_all -> rename order. The generation/dirty flag advance only after rename
succeeds. Reads, the exact retired `cache/<token>.tsv` cleanup, final files and
temporary files all pass `StateStore::guard`, resolving existing ancestors and
links; atomic-write paths are checked again after creating parents. No explicit
state home means no cache reads, cleanup or writes, and does not pretend to have
saved the in-memory bank. A failed retired-file removal remains a logged,
nonfatal cleanup warning, as the source load continues.

On realm change, the source first attempts the old write, then clears its
records/body bank and loads the new realm even if that write failed. This port
preserves that order and returns the failure explicitly. It does not retry the
discarded old bank or mix it into the new realm. These are re-queryable template
records, and an unsuccessful transition flush is not reported as persistence.

## Bounded evidence and open owners

The `client::names_store::tests` selector uses real creature protocol bodies and
the production parse/decode/file helper, hermetic external state folders, real
atomic I/O and actual error paths. It checks source headers/acceptance, complete
record roundtrip/raw ordering, refusal, live-before-load, virtual save timing,
realm transitions and write failure, session-only operation and path guards.
The actual symlink case explicitly reports when host privileges prevent its
creation; passing the other tests alone does not establish that host case.

Build/CPU/native integration validation is performed centrally by the root
agent and recorded in `../NAMES-STORE-PROVENANCE.json`. This file owner does not
establish live external-server acceptance or full-client migration completion.
Game-object, item-name, item, NPC-text, quest, page-text and item-text saved
stores remain unbound here. Player/pet names are deliberately session-only.
