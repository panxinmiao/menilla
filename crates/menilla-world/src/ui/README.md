# Shared Myth stock UI host

`StockUi<H: UiHost>` is consumed by both game and standalone viewer; the default
`ViewerUi` alias uses `ViewerHost`. Custom applications supply read-only initial
facts/CVar overrides and an addon callback through `load_with_host`, before the
same source login burst. Their snapshot feeds borrow the same script and host;
there is no second Lua core or renderer. Resource sessions, clipboard IO and
window/render composition stay in the caller.


`ViewerUi::new_with_world` opens the user's actual MPQ `FrameXML.toc`, walks its
entries and includes in source order, then registers the install's `Bindings.xml`
and `DefaultBindings.wtf`. The unchanged `benilla-ui` VM owns Lua, widget state,
anchors, events, animation clocks, tooltips, input capture and focus. Initial
read-only world/unit records are seated before the first stock OnLoad. Loading,
tick, native input and layout drain all lend the same synchronous `CallHost`.
The source chat-cache event burst runs between `VARIABLES_LOADED` and
`PLAYER_LOGIN`, seating the stock RGBA/font/message records before login handlers.

`on_event` is the sole native event transport. The host services `take_clipboard`
through its platform clipboard, and applies `take_world_wheel` after UI dispatch.
The keyboard's declined frame/EditBox walk continues to the original registered
binding body, with the source one-modifier fallback and press-time release latch.
`prepare_render` completes model streaming and builds the painter snapshot.
`publish_world_unit` feeds actual GUID snapshots and the existing tooltip health
watcher. `sync_world_hover` publishes the picked GUID and pushes the current
`mouseover` snapshot. Entering a unit seats its target chain, runs the default
tooltip anchor and fires the mouseover event. While the pointer stays on the
unit, the native client's name and skinnable callbacks refresh the displayed
unit by GUID inside the packet. Leaving clears the token. Applications supply
the world picks and relations and retain selection authority.
`wire` composites after source world FFX and before the one final gamma decode;
egui is only the viewer's separate debug surface. The source TTF metrics, kerning,
markup, glyph cells and text quads share a single cache for measure and draw.

The GPU adapter implements source DISABLE, ALPHAKEY, BLEND, ADD and MOD arithmetic,
screen clipping, crop windows, gradients, desaturation, source portrait coverage,
authored minimap masks and 256-square WMO interior composites. Minimap arrows are
the VM's original M2 children. Ordinary orthographic file panes use native source
M2 poses, material tracks and per-pane clocks. The `preview` module renders the
actual published actor with independent source portrait/character light domains,
source FFX BOOTH/UI_PANE policy and authored portrait camera lookup.
Requested file panes with particles/ribbons own an `EffectsRuntime` scene and an
unencoded Rgba16Float tile, matching the upstream model atlas. A definition loaded
for model facts does not create a scene or count as a visible render request.

`new_glue` opens a separate original GlueXML VM for front-end tools. A session
server is not part of the world viewer: external verbs are recorded in diagnostics
as unavailable requests, without replacing the Lua functions. Perspective file
panes with custom lights/fog and standalone movie previews report explicit render
gaps. Native Glue supplies the installation's movie reader and audio clock.
The compositor places decoded movie frames in the stock MovieFrame region.
Use `errors()` and `diagnostics()` to check the rendering and interaction paths.

`probe_models` is an explicit injected validation mode. It opens the original
CharacterFrame and moves existing stock AutoCast/Cooldown widgets into view with
their original methods. It creates no replacement widgets or Lua API; diagnostics
record both the injection and the exact original globals exercised.
