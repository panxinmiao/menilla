# Native spell effect host

This module binds the pinned benilla `63167449` client mechanism to the existing
Myth source model/particle/ribbon and HDR implementation. It contains no spell
rules, hit decisions, cooldowns, damage or alternate descriptor/catalog owner.

`client::PresentationDebt` is emitted at the original cast/packet place. Its
immutable receipt retains the canonical allocation and source ordering stamp.
`native::SpellFxBindings` borrows actual DBC rows and feeds this runtime; it does
not select replacement effects for a failed or empty row. In particular, spell
168 has no authored persistent state model in the installed test data.

Models and BLPs are decoded on one native CPU worker. The GPU bank, texture
indices, near/far water streams, owner creation serial, depth and gamma HDR pass
are shared with ordinary world/model-owned effects. Late asset completion can
cache data but cannot resurrect an already reaped or released effect.
The source world cut clears logical effects in debt order. Physical WorldView
replacement rebases retained local texture data onto the new bank without
discarding commands emitted after the cut or decoding the same MPQ data again.
Native drawing defers publication until effects and camera shake are composed,
then uploads the shared draw groups once.
The object-manager cut preserves DynamicObject loop fades and releases actual
model-pool registrations without resetting their shared orphan-fade state.
Leaving InWorld retains the separate source force-stop path; positional
`$SND`/`$DSO` one-shots are not turned into pooled three-second loops.

`prepare` performs the one aura occupancy election before the real actor driver.
It publishes whole-kit body nodes and stores the corresponding effect edges.
The frame consumes those edges after the one pose update. Display rebuilds
rearm existing persistent State instances and replay sounds; they do not reinsert
body nodes or change the aura pin head order.
Instant hit animation and wound intents also settle before that driver;
projectile arrivals retain their later source arrival phase.

The generic host covers authored kit slots and world plants, ordinary casts,
precast loops, persistent state/channel models, unit/ground missiles, arrivals,
miss/reflect routing, chain beams, held-weapon trails, kit/flight sound and camera
shake. DynamicObject area models and authored shards share this host while
retaining their source allocation, quality snapshot and three-second loop-sound
stop. Generic CEffect sound markers feed the existing model sound owner. The
blood and level-up adapters use the same actual Kit/AddEffect route; floating
combat words consume their actual source receipts in the native UI owner.
Field-owned health and mana remain entirely server-owned.

`gpu_tests.rs` is an opt-in, read-only installed-data fixture. It uses actual
Human source bones and DBC/M2/BLP rows, and reads back the real shared GPU pass.
Samples are test inputs only; production contains no spell-id dispatch. Set
`MENILLA_SPELL_FX_EVIDENCE` to retain PPM frames and the sanitized JSON result.
This fixture proves this host and actual GPU output, not an authenticated login,
a complete map, sound hardware playback or human play acceptance.

The native room/frustum route uses an absolute camera (`local eye + origin`),
matching the absolute effect bounds used by the room policy. Submitted vertices
and the draw camera remain local. The fixture also exercises this production
route at the Northshire world origin with actual precast GPU pixels; origin-zero,
unrouted output alone does not cover this seam.

The native morph latch follows actual aura edges and record rebuilds. Animation,
trail, sound and model replay retain their source producer phases. Actual flight
arrivals hand off through the next frame's reader; instant hits retain their
existing path. A live target without a rendered body remains a unit endpoint,
and only a genuinely departed native allocation becomes a ground endpoint.
See the MORPH/ARRIVAL provenance manifests for the source schedules and scope.

This is not a claim that every upstream VFX family has finished migration.
Remaining work includes retained DespawnFade owners and loot-sparkle lifetimes, melee
natural/weapon audio, exact standalone flat-quad receiver projection, particle
transport ride transitions, ammo object textures, and logical unit endpoints
when their render model is unavailable (beyond the flight target's base fallback).
The current native teardown still destroys a released root immediately, unlike
the source's retained fading entity; arrivals in that fade window are not parity.
Unbound consequences remain visible in
diagnostics instead of being reported as played. The source permits normalized
GameObject casters without a CGUnit caster; this host preserves that distinction
rather than inventing a unit attachment or projectile origin.
