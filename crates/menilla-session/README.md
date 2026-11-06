# menilla-session

The source WoW 1.12.1 GlueXML session manager and native parked network IO,
without Bevy, graphics, a window or game rules. The original protocol and UI
types cross this boundary directly. `PROVENANCE.json` and `IO-PROVENANCE.json`
identify the source files and the extraction changes.

`SharedGlueMgr` implements the existing `benilla_ui::script::GlueHost`. Its
verbs return real `GlueSignal` entries, including `Resume` points, so a Lua
listener runs before the next source operation begins. The manager is shared
on the VM's owning thread; no borrow remains held while a handler runs Lua.

An application integrates the crate in this order:

1. Open its read-only MPQ chain, load its own DBC catalogs and local CVar state,
   and create `SharedGlueMgr`. Supply agreement flags through `set_notices`
   and PIN policy through `set_pin`.
2. Call `seat` on each new GlueXML VM before XML `OnLoad` handlers run. The
   application's loader still owns build/locale data, the character-create
   catalog, addon discovery, addon replies and the realmlist control's globals.
3. Deliver inbound `SessionEvent` values to `apply_event` in wire order. Pass
   the current abandon generation, source clock and run policy through
   `FrameContext`. A false return leaves the event for its actual world owner;
   it does not mean that event has been implemented by this manager.
4. Run `frame` after the packet dispatch. Supply the real rename callback:
   it moves the application's per-character files before the source roster
   and VM records change. `RosterNames` reads original DBC-backed text and
   model availability; missing rows remain missing.
5. Drain requests once, preserving each drain's captured generation. Send its
   park requests in order on the **same** park channel. Apply the login policy
   after those requests have been stamped/sent, as the source deferred login
   policy does. A cancel increments `NetHandles::login_abandon` afterward,
   invalidating already queued realm attempts. Never restamp those attempts
   with the incremented generation, which would revive a canceled dial.
6. Persist `take_last_character_index` before transmitting its character entry,
   and call `world_entered` at the actual world-entry lifecycle edge. A logout
   keeps the existing world link; rebuild the GlueXML VM and seat the same
   manager rather than starting another account login.

On native platforms `io::spawn_net` supplies the original long-lived reader
and writer, SRP6 login and PIN exchange, ordered realm/character parks,
character create/delete/rename, world split/reclaim, cancellation generations
and inline RTT sampling. `ClientCommand` retains the source command/opcode
surface. Optional `io::install_trace_hooks` uses the application's existing
trace sink and clock; packet redaction stays here. Tracing opens no file in
this crate.

`world::InboundHold`, `ends_its_packet` and `ObjectWorld` supply the source
entry-load and descriptor-lifetime core, consumed by `NativeSession`. See
`WORLD-PROVENANCE.json` for what is retained and which subsystem hooks remain
unbound. The world module does not create a render entity or infer game rules.

The application still owns credential/account policy, retry pacing, local
state paths, addon loading, gameplay UI bindings and Myth presentation. It must explicitly handle every
`GlueLogin` variant; forwarding only `Submit` leaves cancellation and logout
incomplete. Native IO does not supply a browser TCP transport. This crate
alone is not a completed networked Myth client.

Scoped verification is `cargo test -p menilla-session --lib`. The retained
source tests cover manager laws, synchronous Lua calls, queue arithmetic,
packet redaction and real SRP6/world handshakes on ephemeral loopback
servers. They do not log in to an external server, prove MPQ rendering or
exercise OS input. Two public-adapter tests cover the new glue/IO-event
boundary, kept-link rebuilds, stale authentications and rename ordering.
