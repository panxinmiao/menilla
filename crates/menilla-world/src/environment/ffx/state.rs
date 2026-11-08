//! Direct pure-state port from benilla 7a403d0506fc4958f9aedb1f358d8032e3720240,
//! benilla-world/src/ffx_glow.rs. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
//! ECS resources are explicit input values. No game clock or room authority is owned here.
use benilla_formats::Submersion;

/// Bindings to the source resources. Elapsed time is the host's explicit
/// source render clock in integer milliseconds; this value owns no timer.
#[derive(Clone, Copy, Debug)]
pub struct FfxInput {
    pub view: FfxGlow,
    pub world_live: bool,
    pub zone_glow: Option<f32>,
    pub glue: GlueFfx,
    pub ghost: bool,
    /// Already normalized Viewer.drunk (min(drunkByte,100)/100).
    pub drunk_fraction: f32,
    pub eye_liquid: Option<Submersion>,
    pub elapsed_ms: u64,
    pub switches: FfxSwitches,
    /// Source opt-in WOW_DITHER deviation; false for reference defaults.
    pub dither: bool,
}

pub use menilla_ffx::{quarter_size, wave_lut_texels, FfxFrame, WAVE_LUT_EDGE};

pub fn frame(input: FfxInput) -> FfxFrame {
    // sync_gain: live lighting, or source 0.5 only while absent; glue is pinned.
    let gain = if input.world_live {
        input.zone_glow.unwrap_or(0.5)
    } else {
        input.glue.glow()
    };
    let submerged = input.eye_liquid.is_some_and(|v| v != Submersion::Dry);
    let haze = input
        .drunk_fraction
        .max(if submerged { 84.0 / 255.0 } else { 0.0 });
    let wave = FfxWave {
        phase1: (input.elapsed_ms % WAVE_PERIOD_MS[0]) as f32 / WAVE_PERIOD_MS[0] as f32,
        phase2: (input.elapsed_ms % WAVE_PERIOD_MS[1]) as f32 / WAVE_PERIOD_MS[1] as f32,
        active: input.world_live && input.eye_liquid.is_some_and(|v| v.any()),
    };
    let player =
        FfxPassState::world(if input.ghost { 1.0 } else { 0.0 }, haze).switched(input.switches);
    let glue = FfxPassState::glue(input.glue.death()).switched(input.switches);
    let mut uniform = combine_uniform(gain, player, glue, &input.view, wave);
    uniform[3] = if input.dither { 1.0 } else { 0.0 };
    FfxFrame {
        filter: blur_read(&uniform),
        wave: wave_armed(input.view.state, wave, player),
        uniform,
    }
}

/// A camera running the FFXGlow pass: the frame's one gamma→linear decode, plus the glow add.
#[derive(Clone, Copy, Debug)]
pub struct FfxGlow {
    /// The per-view multiplier on the zone glow weight; `0.0` keeps the decode, drops the glow.
    pub(crate) gain_scale: f32,
    /// Which FFX pass pair this view runs, and so what drives the combine's death gate `y` and
    /// haze `z`. The zone glow is scene data, outside it, so a bake keeps it.
    pub(crate) state: FfxState,
}

/// Which of the reference's two FFX pass pairs a view runs. The reference keeps the painting
/// screen's pair in one active-pass slot `[0xce8bb4]`; our views coexist, so it is per view.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FfxState {
    /// The WorldFrame pair (`0x6cc130` CFFXGlow → `[0xb4b350]`, `0x6cc690` CFFXDeath →
    /// `[0xb4b39c]`, built at `0x481c46`): the ghost death combine ([`FfxDeathFade`]) and the
    /// drunk/underwater haze ([`FfxHazeMix`]) of the live player. The world view only.
    Player,
    /// The glue pair (`[0xb414c4]` glow, `[0xb41468]` death, built at `0x46a723`/`0x46a752`): the
    /// death combine when the selected roster row is a ghost ([`GlueFfx::death`]), and no haze.
    Glue,
    /// Neither: a bake standing in for a UI model widget. The reference's pass runs inside the
    /// WorldFrame paint (`0x6cd890`/`0x6cda70`, at `0x48350e`/`0x48379d` in `0x483460`) on its own
    /// targets (`0xce8b5c`, `0xce8ae8`, `0xce8b98`), and its portrait bake `0x524f60` copies its
    /// pixels out of the framebuffer (`0x58acd0`/`0x449bf0`), so a bake never carries the pass.
    None,
}

impl FfxGlow {
    /// The world camera: the zone glow and the live player's pass pair.
    pub const WORLD: Self = Self {
        gain_scale: 1.0,
        state: FfxState::Player,
    };
    /// The glue screens' scene: the zone glow and the glue pair, around the glue paint (`0x46fad3`
    /// calls `0x6cd890`, `0x46fae0` jumps to `0x6cda70`); GlueXML composites after, untinted.
    pub const GLUE_SCENE: Self = Self {
        gain_scale: 1.0,
        state: FfxState::Glue,
    };
    /// A portrait bake: the zone glow at world parity and no player-state pass, so a ghost's
    /// portrait keeps its living face and a drunk player's unit frame stays sharp.
    pub const BOOTH: Self = Self {
        gain_scale: 1.0,
        state: FfxState::None,
    };
    /// Decode only, no glow: a bake standing in for a UI model widget (a `<PlayerModel>` pane),
    /// which the reference paints after the WorldFrame's FFX pass, so it never glows.
    pub const UI_PANE: Self = Self {
        gain_scale: 0.0,
        state: FfxState::None,
    };
}

impl Default for FfxGlow {
    fn default() -> Self {
        Self::WORLD
    }
}

/// The three switches the reference's FFX pass reads every frame, as the `ffx`, `ffxGlow` and
/// `ffxDeath` CVars' integers (each registered "1" with the echo stub `0x6cde30`, so nothing is
/// cached). The begin/end pair (`0x6cd890`/`0x6cda70`) runs the active pass only while `ffx`
/// (`[0xce8a04]`, `0x6cd8a6`/`0x6cda76`) is on and the pass's own enable (vtable `+4`) says so:
/// `CFFXGlow` (`0x6cc5a0`) reads `ffxGlow` (`0x6cc5a8`), `CFFXDeath` (`0x6cded0`) reads `ffxDeath`
/// (`0x6cdf10`). A pass that does not run is not replaced by the other one: the slot holds one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FfxSwitches {
    /// `ffx`, the master.
    pub master: bool,
    /// `ffxGlow`: the glow pass, the drunk and underwater haze and the underwater warp with it.
    pub glow: bool,
    /// `ffxDeath`: the ghost's death pass.
    pub death: bool,
}

impl Default for FfxSwitches {
    /// Each registers "1".
    fn default() -> Self {
        Self {
            master: true,
            glow: true,
            death: true,
        }
    }
}

impl FfxSwitches {
    /// Whether the pass the slot holds runs: the death pass while a ghost, else the glow pass.
    fn runs(self, death_pass: bool) -> bool {
        self.master && if death_pass { self.death } else { self.glow }
    }
}

/// The glue screens' FFX state. The select build's tail (`0x472fba`–`0x473007`) forks on the
/// selected record's `CHARSELECT+0xfc & 0x2000` (`0x472fd9`), installs (`0x6cde60`) the glue
/// death or glow pass and pins `LightParams.glow` (`[0x6d48b0()+0x110]`) to a constant: both
/// combines' blur² weight, which the death combine packs as its alpha byte (`0x6cb930`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum GlueFfx {
    /// A glue model widget is shown and nothing has re-pinned it: login, create, and a character
    /// select with no characters. The widget's OnShow (`0x46fa60`) installs the glue glow pass and
    /// pins `*0x8380b4` = 0.30, once on show, so the select build's pins hold.
    #[default]
    Shown,
    /// Character select, a living selection: the glue glow pass, pinned at `*0x838574` = 0.40
    /// (`0x472ff7`/`0x473002`).
    SelectLiving,
    /// Character select, a ghost selection: the glue death pass, pinned at `*0x838570` = 0.15
    /// (`0x472fde`/`0x472fe9`).
    SelectGhost,
}

impl GlueFfx {
    /// The glue pair's death gate, with no ramp. The swap re-runs on every selection, an
    /// already-built record included (`0x472a6d`), so the scene changes on the click's frame.
    fn death(self) -> f32 {
        match self {
            Self::SelectGhost => 1.0,
            Self::Shown | Self::SelectLiving => 0.0,
        }
    }

    /// `LightParams.glow` (`0xce9c70`) on a glue screen; the death combine packs it into its alpha
    /// byte (`0x6cb9ec`: 0.15 → 38, 0.40 → 102). Deviation: kept a float where every reference
    /// pack (`0x6cb0e2`/`0x6cb557`/`0x6cb9e1`) quantizes it to a byte, because the two differ by
    /// under a thousandth (38/255 against 0.15).
    fn glow(self) -> f32 {
        match self {
            // `*0x8380b4`, the widget's OnShow pin.
            Self::Shown => 0.30,
            // `*0x838574`, the select build's living arm.
            Self::SelectLiving => 0.40,
            // `*0x838570`, the select build's ghost arm.
            Self::SelectGhost => 0.15,
        }
    }
}

/// The underwater screen warp's inputs. With the camera eye in liquid, `CFFXGlow::Render`
/// (`0x6cc630`) walks a second pass list ending in FFXGlowWave (`0x6cb1f0`, render `0x6cb310`),
/// which displaces the combine's two samples through a sine bump map. The guard compares the
/// eye-liquid byte `[0xc7f288]` with `0xf` (dry) alone (`0x6cc644`): lava and slime warp too.
#[derive(Clone, Copy, Default, Debug)]
pub struct FfxWave {
    /// `(t mod 3174)/3174`, the u-axis phase.
    phase1: f32,
    /// `(t mod 2805)/2805`, the v-axis phase; the two rejoin only every ~49 minutes.
    phase2: f32,
    /// The swap: in-world (`0x467d00`) and the eye in liquid (`0x672470` not `0xf`), with no ramp.
    active: bool,
}

/// The phase periods (`[0xce89c4]`, `[0xce89c8]`), moduli of an integer millisecond clock.
const WAVE_PERIOD_MS: [u64; 2] = [3174, 2805];

/// Whether a view draws the warped combine: the WorldFrame pair (the glue pair reaches the same
/// render, but the guard's in-world half `0x467d00` never trips there), [`FfxWave::active`], no
/// ghost, whose `CFFXDeath::Render` (`0x6cdf20`) has one list and no guard, and a glow pass that
/// runs ([`FfxSwitches`]).
fn wave_armed(state: FfxState, wave: FfxWave, world: FfxPassState) -> bool {
    matches!(state, FfxState::Player) && wave.active && world.death == 0.0 && world.runs
}

/// One view's combine uniform: the zone glow × [`FfxGlow::gain_scale`], the death gate and haze of
/// its pass pair, the dither arm, then the wave phases, written every frame so the clock runs free.
/// A pair whose pass is switched off ([`FfxSwitches`]) leaves the scene as it was drawn: no glow,
/// no haze, no death combine, only the decode.
fn combine_uniform(
    zone_gain: f32,
    world: FfxPassState,
    glue: FfxPassState,
    glow: &FfxGlow,
    wave: FfxWave,
) -> [f32; 8] {
    let feed = match glow.state {
        FfxState::Player => world,
        FfxState::Glue => glue,
        FfxState::None => FfxPassState::INERT,
    };
    let (gain, feed) = if feed.runs {
        (zone_gain * glow.gain_scale, feed)
    } else {
        (0.0, FfxPassState::INERT)
    };
    [
        gain,
        feed.death,
        feed.haze,
        0.0, // Host explicitly supplies the opt-in dither bit in FfxFrame below.
        wave.phase1,
        wave.phase2,
        0.0,
        0.0,
    ]
}

/// One pass pair's live death gate and haze mix, and whether the pass its slot holds runs.
#[derive(Clone, Copy)]
struct FfxPassState {
    death: f32,
    haze: f32,
    runs: bool,
}

impl FfxPassState {
    fn world(death: f32, haze: f32) -> Self {
        Self {
            death,
            haze,
            runs: true,
        }
    }

    /// Death only: the reference packs the haze into `primary.z` of the glow combine (`0x6cb020`)
    /// from the in-world player's state, which a glue screen does not have.
    fn glue(death: f32) -> Self {
        Self {
            death,
            haze: 0.0,
            runs: true,
        }
    }

    /// The pair under the three switches: the glue pair is built by the same constructors
    /// (`0x46a723`/`0x46a752`) and reads the same records, and its paint calls the same begin
    /// (`0x46fad3`).
    fn switched(self, switches: FfxSwitches) -> Self {
        Self {
            runs: switches.runs(self.death > 0.0),
            ..self
        }
    }

    /// What a view running neither pair reads: a bake.
    const INERT: Self = Self {
        death: 0.0,
        haze: 0.0,
        runs: true,
    };
}

/// Whether a combine reads the blur: only through `w` (`x`) and the haze (`z`), so with both zero
/// the three filter passes (Box4, Gauss4 H and V) do not run.
fn blur_read(uniform: &[f32; 8]) -> bool {
    uniform[0] != 0.0 || uniform[2] != 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The world pair, live: a released ghost, sober.
    fn ghost_world() -> FfxPassState {
        FfxPassState::world(1.0, 0.0)
    }
    fn living_glue() -> FfxPassState {
        FfxPassState::glue(0.0)
    }
    /// The world pair, live: alive, sober and dry.
    fn alive() -> FfxPassState {
        FfxPassState::world(0.0, 0.0)
    }

    /// Checked as one table, so a new preset cannot quietly join the wrong side.
    #[test]
    fn only_the_two_screen_views_run_a_pass_pair() {
        for (name, view) in [("BOOTH", FfxGlow::BOOTH), ("UI_PANE", FfxGlow::UI_PANE)] {
            assert_eq!(
                view.state,
                FfxState::None,
                "{name} is a bake standing in for a UI widget — it runs no pass pair"
            );
        }
        assert_eq!(FfxGlow::WORLD.state, FfxState::Player);
        assert_eq!(FfxGlow::GLUE_SCENE.state, FfxState::Glue);
        // A bake still glows like the world.
        assert_eq!(FfxGlow::BOOTH.gain_scale, 1.0);
        assert_eq!(FfxGlow::GLUE_SCENE.gain_scale, 1.0);
        assert_eq!(FfxGlow::UI_PANE.gain_scale, 0.0);
    }

    /// Death-combined, a ghost's portrait would bake steel-blue; the zone glow still reaches it.
    #[test]
    fn a_ghosts_bake_is_not_death_combined() {
        let zone = 0.5;
        assert_eq!(
            combine_uniform(
                zone,
                ghost_world(),
                living_glue(),
                &FfxGlow::WORLD,
                FfxWave::default()
            ),
            [0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(
            combine_uniform(
                zone,
                ghost_world(),
                living_glue(),
                &FfxGlow::BOOTH,
                FfxWave::default()
            ),
            [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "the booth keeps the zone glow and drops the death gate"
        );
        assert_eq!(
            combine_uniform(
                zone,
                ghost_world(),
                living_glue(),
                &FfxGlow::UI_PANE,
                FfxWave::default()
            ),
            [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn a_drunk_players_bake_stays_sharp() {
        let (zone, drunk) = (0.5, FfxPassState::world(0.0, 1.0));
        assert_eq!(
            combine_uniform(
                zone,
                drunk,
                living_glue(),
                &FfxGlow::WORLD,
                FfxWave::default()
            ),
            [0.5, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(
            combine_uniform(
                zone,
                drunk,
                living_glue(),
                &FfxGlow::BOOTH,
                FfxWave::default()
            ),
            [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]
        );
    }

    #[test]
    fn each_pass_pair_reaches_only_its_own_view() {
        let zone = 0.5;
        let ghost_glue = FfxPassState::glue(1.0);
        let alive_world = FfxPassState::world(0.0, 0.0);
        assert_eq!(
            combine_uniform(
                zone,
                alive_world,
                ghost_glue,
                &FfxGlow::GLUE_SCENE,
                FfxWave::default()
            ),
            [0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "a ghost roster row death-combines the glue scene"
        );
        assert_eq!(
            combine_uniform(
                zone,
                alive_world,
                ghost_glue,
                &FfxGlow::WORLD,
                FfxWave::default()
            ),
            [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "…and never the world view, whose own player is alive"
        );
        assert_eq!(
            combine_uniform(
                zone,
                ghost_world(),
                living_glue(),
                &FfxGlow::GLUE_SCENE,
                FfxWave::default()
            ),
            [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "and a world ghost never reaches the glue view"
        );
    }

    /// Against a fully hazed world, the state that would leak if the two pairs were ever merged.
    #[test]
    fn the_glue_pair_never_hazes() {
        let drunk_world = FfxPassState::world(0.0, 1.0);
        assert_eq!(
            combine_uniform(
                0.5,
                drunk_world,
                FfxPassState::glue(1.0),
                &FfxGlow::GLUE_SCENE,
                FfxWave::default()
            ),
            [0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            "the glue view death-combines on its own gate and never hazes"
        );
    }

    /// The swap's guard is `0x467d00() != 0 && 0x672470() != 0xf` (`0x6cc630`), and a ghost runs
    /// the death pass in place of the glow pass.
    #[test]
    fn the_warp_arms_only_for_a_living_submerged_world_view() {
        let wet = FfxWave {
            phase1: 0.0,
            phase2: 0.0,
            active: true,
        };
        let dry = FfxWave::default();
        assert!(
            wave_armed(FfxState::Player, wet, alive()),
            "in-world, submerged, alive — the reference walks its second list"
        );
        assert!(
            !wave_armed(FfxState::Player, dry, alive()),
            "a dry camera keeps the first list"
        );
        assert!(
            !wave_armed(FfxState::Player, wet, ghost_world()),
            "a ghost runs CFFXDeath, which owns one list and no guard"
        );
        assert!(
            !wave_armed(FfxState::Glue, wet, alive()),
            "the glue pair reaches the same Render, but 0x467d00 gates it out of the swap"
        );
        assert!(
            !wave_armed(FfxState::None, wet, alive()),
            "a bake runs neither pair"
        );
    }

    /// The underwater, drunk world the glow pass does the most for.
    fn wet() -> FfxWave {
        FfxWave {
            phase1: 0.0,
            phase2: 0.0,
            active: true,
        }
    }

    /// `ffxGlow` 0: `CFFXGlow`'s enable (`0x6cc5a8`) fails, so the begin/end pair runs no pass. The
    /// combine is the scene alone, the three filter passes are skipped, the warp never arms, and
    /// the death pass, glue pair included, still runs.
    #[test]
    fn glow_off_drops_the_glow_pass_and_only_it() {
        let off = FfxSwitches {
            glow: false,
            ..FfxSwitches::default()
        };
        let drunk = FfxPassState::world(0.0, 1.0).switched(off);
        let u = combine_uniform(
            0.5,
            drunk,
            living_glue().switched(off),
            &FfxGlow::WORLD,
            wet(),
        );
        assert_eq!(
            u[..3],
            [0.0, 0.0, 0.0],
            "no glow add, no haze, no death gate"
        );
        assert!(!blur_read(&u), "Box4 and both Gauss4 passes are skipped");
        assert!(
            !wave_armed(FfxState::Player, wet(), drunk),
            "the underwater warp is the glow pass's second list"
        );
        let glue = combine_uniform(
            0.5,
            drunk,
            living_glue().switched(off),
            &FfxGlow::GLUE_SCENE,
            wet(),
        );
        assert_eq!(
            glue[..3],
            [0.0, 0.0, 0.0],
            "the glue glow reads the same record"
        );
        let ghost = ghost_world().switched(off);
        assert_eq!(
            combine_uniform(0.5, ghost, living_glue(), &FfxGlow::WORLD, wet())[..3],
            [0.5, 1.0, 0.0],
            "a ghost's death pass does not read ffxGlow"
        );
    }

    /// `ffxDeath` 0: the ghost's slot holds `CFFXDeath`, whose enable (`0x6cdf10`) fails, and the
    /// glow pass is not put back in its place, so the ghost sees the plain scene.
    #[test]
    fn death_off_drops_the_death_pass_without_restoring_the_glow() {
        let off = FfxSwitches {
            death: false,
            ..FfxSwitches::default()
        };
        let u = combine_uniform(
            0.5,
            ghost_world().switched(off),
            living_glue().switched(off),
            &FfxGlow::WORLD,
            FfxWave::default(),
        );
        assert_eq!(u[..3], [0.0, 0.0, 0.0]);
        assert!(!blur_read(&u));
        assert_eq!(
            combine_uniform(
                0.5,
                alive().switched(off),
                living_glue(),
                &FfxGlow::WORLD,
                FfxWave::default()
            )[..3],
            [0.5, 0.0, 0.0],
            "the living keep their glow"
        );
        let glue_ghost = FfxPassState::glue(1.0).switched(off);
        assert_eq!(
            combine_uniform(0.5, alive(), glue_ghost, &FfxGlow::GLUE_SCENE, wet())[..3],
            [0.0, 0.0, 0.0],
            "a ghost roster row loses its death combine too"
        );
    }

    /// `ffx` 0 (`0x6cd8a6`): neither pass runs, on either pair.
    #[test]
    fn the_master_off_drops_both_passes() {
        let off = FfxSwitches {
            master: false,
            ..FfxSwitches::default()
        };
        for (feed, what) in [(alive(), "alive"), (ghost_world(), "a ghost")] {
            let feed = feed.switched(off);
            let u = combine_uniform(0.5, feed, living_glue(), &FfxGlow::WORLD, wet());
            assert_eq!(u[..3], [0.0, 0.0, 0.0], "{what}");
            assert!(!blur_read(&u), "{what}");
            assert!(!wave_armed(FfxState::Player, wet(), feed), "{what}");
        }
        let on = alive().switched(FfxSwitches::default());
        let u = combine_uniform(0.5, on, living_glue(), &FfxGlow::WORLD, wet());
        assert!(blur_read(&u), "all three on, the glow pass runs");
        assert!(wave_armed(FfxState::Player, wet(), on));
    }

    /// Dry, the uniform's first row is the plain combine's and the node binds the dry pipeline.
    #[test]
    fn a_dry_frame_pays_nothing_for_the_warp() {
        let live = FfxWave {
            phase1: 0.4,
            phase2: 0.7,
            active: false,
        };
        let u = combine_uniform(
            0.5,
            FfxPassState::world(0.0, 0.0),
            living_glue(),
            &FfxGlow::WORLD,
            live,
        );
        assert_eq!(
            u[..4],
            [0.5, 0.0, 0.0, 0.0],
            "the combine lane is exactly what it was before the wave lane existed"
        );
        assert!(
            !wave_armed(FfxState::Player, live, alive()),
            "and the node binds the unwarped pipeline"
        );
    }

    #[test]
    fn the_two_phases_run_independently_off_one_clock() {
        let phase = |ms: u64, i: usize| (ms % WAVE_PERIOD_MS[i]) as f32 / WAVE_PERIOD_MS[i] as f32;
        assert_eq!(WAVE_PERIOD_MS, [3174, 2805]);
        // Each wraps on its own period and nowhere else.
        assert!(phase(3173, 0) > 0.999 && phase(3174, 0) == 0.0);
        assert!(phase(2804, 1) > 0.999 && phase(2805, 1) == 0.0);
        // At one phase's wrap the other is mid-stride.
        assert!(phase(3174, 1) > 0.13 && phase(3174, 1) < 0.14);
        // The joint period: lcm(3174, 2805) ms ≈ 49 min 28 s.
        let gcd = |mut a: u64, mut b: u64| {
            while b != 0 {
                (a, b) = (b, a % b);
            }
            a
        };
        let joint =
            WAVE_PERIOD_MS[0] / gcd(WAVE_PERIOD_MS[0], WAVE_PERIOD_MS[1]) * WAVE_PERIOD_MS[1];
        assert_eq!(joint, 2_967_690);
    }

    #[test]
    fn the_wave_lut_is_one_sine_per_axis() {
        let lut = wave_lut_texels();
        let edge = WAVE_LUT_EDGE as usize;
        assert_eq!(lut.len(), edge * edge * 2);
        let at = |x: usize, y: usize| {
            let i = (y * edge + x) * 2;
            (lut[i], lut[i + 1])
        };
        for x in 0..edge {
            for y in [0usize, 37, 91, 127] {
                assert_eq!(at(x, y).0, at(x, 0).0, "du must not vary down the texture");
                assert_eq!(at(x, y).1, at(0, y).1, "dv must not vary across it");
            }
        }
        // Biased back as the shipped `ps_2_0` permutation does, each texel is its sine within one
        // 8-bit step, the reference's own quantization.
        for i in 0..edge {
            let want = (std::f32::consts::TAU * i as f32 / edge as f32).sin();
            let got = (at(i, i).0 as f32 / 255.0 - 0.5) * 2.0;
            assert!(
                (got - want).abs() <= 2.0 / 255.0,
                "texel {i}: {got} vs sin {want}"
            );
        }
    }

    /// The reference packs `(s·0.5 + 0.5)·255`, clamps, and truncates by `__ftol`: `sin = 0` packs
    /// to 127, not 128, a half-step bias the reference ships too.
    #[test]
    fn the_wave_pack_truncates_like_ftol() {
        let lut = wave_lut_texels();
        // x = 0 and x = 64 are the sine's two zeros; both truncate down.
        assert_eq!(lut[0], 127, "sin(0) = 0 → trunc(127.5) = 127");
        assert_eq!(lut[64 * 2], 127, "sin(π) ≈ 0 → 127");
        // The quarter points saturate the ends of the range.
        assert_eq!(lut[32 * 2], 255, "sin(π/2) = 1 → 255");
        assert_eq!(lut[96 * 2], 0, "sin(3π/2) = −1 → 0");
    }

    /// The default is the shown, unselected glue screen (login, create, an empty account).
    #[test]
    fn the_glue_screens_pin_three_verified_glow_weights() {
        assert_eq!(GlueFfx::default(), GlueFfx::Shown);
        assert_eq!(
            GlueFfx::Shown.glow(),
            0.30,
            "*0x8380b4, the widget's OnShow"
        );
        assert_eq!(GlueFfx::SelectLiving.glow(), 0.40, "*0x838574");
        assert_eq!(GlueFfx::SelectGhost.glow(), 0.15, "*0x838570");
        // Only the ghost arm installs the death pass.
        assert_eq!(GlueFfx::SelectGhost.death(), 1.0);
        assert_eq!(GlueFfx::Shown.death(), 0.0);
        assert_eq!(GlueFfx::SelectLiving.death(), 0.0);
        // The packed byte (`0x6cb9ec`: ×255, +512, `fstp`, `shr 14`): 38, the ghost's death
        // combine alpha, and 102, the living glow pass's `w`.
        let alpha_byte = |glow: f32| ((glow * 255.0 + 512.0).to_bits() >> 14) & 0xff;
        assert_eq!(alpha_byte(GlueFfx::SelectGhost.glow()), 38);
        assert_eq!(alpha_byte(GlueFfx::SelectLiving.glow()), 102);
    }
}
