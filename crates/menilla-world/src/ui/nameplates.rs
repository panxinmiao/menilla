//! Fixed benilla 03b99f4 vplates.rs world host. Widgets/Lua stay in benilla-ui.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::*;
use crate::presentation::combat_text::smart_rect::SmartBucket;
use benilla_ui::script::{
    unit_is_grey, PlateGeometry, PlateState, PLATE_BIT_ENEMY, PLATE_BIT_FRIEND,
};
use myth::math::Mat4;
use source_text::Rect;
#[path = "nameplate_border.rs"]
mod border;

#[derive(Default)]
pub struct SourceHostState {
    pub plate_bits: u8,
    pub world: crate::runtime::source_environment_config::SourceWorldOptions,
    plate_clicks: Vec<benilla_ui::script::PlateClick>,
}
impl SourceHostState {
    /// Run inside the verb, before Lua resumes; all other calls belong to the application.
    pub fn apply(&mut self, call: &ScriptCall) -> bool {
        match call {
            ScriptCall::Nameplates(write) => {
                self.plate_bits = write.apply(self.plate_bits);
                true
            }
            ScriptCall::Console(line) => self.world.console(line),
            // Snapshot consumers take these after input. A network client handles
            // PlateClick in its own CallHost before delegating source-only verbs.
            ScriptCall::PlateClick(click) => {
                self.plate_clicks.push(*click);
                true
            }
            _ => false,
        }
    }
    pub fn world_entry(&mut self) {
        self.plate_bits = 0;
        self.plate_clicks.clear();
    }
}

/// The existing snapshot-consumer click API; live clients use `PlateClick` in-call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamePlateClick {
    pub key: u64,
    pub button: String,
}

/// Actual descriptor/body facts. Unknown levels stay None; no owner, health,
/// relation, totem, ghost or created-by fact is inferred by this host.
#[derive(Clone, Debug)]
pub struct NameplateUnit {
    pub key: u64,
    pub position: Vec3,
    pub name_point: Vec3,
    pub health: f32,
    pub max_health: f32,
    pub name: String,
    pub level: Option<u32>,
    pub reaction: u8,
    pub friendly: bool,
    pub is_player: bool,
    pub selectable: bool,
    pub drawn: bool,
    pub ghost_visual: bool,
    pub reads_dead: bool,
    pub suppress_created: bool,
    pub totem: bool,
    pub boss: bool,
    pub raid_icon: Option<u8>,
}
#[derive(Clone, Copy)]
pub struct NameplateView {
    pub view_projection: Mat4,
    /// The camera's actual unit, not its eye; no unit means no plates.
    pub camera_unit: Option<(u64, Vec3)>,
    pub player_level: u32,
    pub target: Option<u64>,
    pub hovered: Option<u64>,
    pub looking: bool,
    pub ground_targeting: bool,
}

#[derive(Default)]
pub(super) struct Nameplates {
    mouse_told: Option<bool>,
    pub states: Vec<PlateState>,
    pub rects: Vec<egui::Rect>,
    frames: u64,
}

pub fn plate_basis(viewport: Vec2) -> f32 {
    let diagonal = viewport.x.hypot(viewport.y);
    if diagonal <= 1280. {
        diagonal
    } else {
        1280. + (diagonal - 1280.) * 0.5
    }
}
fn con_color(player: u32, level: u32) -> [f32; 3] {
    match i64::from(level) - i64::from(player) {
        5.. => [1., 25. / 255., 25. / 255.],
        3..=4 => [1., 127. / 255., 63. / 255.],
        -2..=2 => [1., 1., 0.],
        _ if !unit_is_grey(player, level) => [63. / 255., 178. / 255., 63. / 255.],
        _ => [127. / 255.; 3],
    }
}
/// The stock plate's bar tint from its zero-based reaction.
pub fn bar_colour(reaction: u8, player: bool) -> [f32; 3] {
    if reaction <= 1 {
        [1., 0., 0.]
    } else if player {
        [0., 0., 1.]
    } else if reaction >= 4 {
        [0., 1., 0.]
    } else {
        [1., 1., 0.]
    }
}
fn project(vp: Mat4, world: Vec3, size: Vec2) -> Option<Vec2> {
    let clip = vp * world.extend(1.);
    if !clip.is_finite() || clip.w <= 0. {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if !(0.0..=1.0).contains(&ndc.z) {
        return None;
    }
    let point = Vec2::new((ndc.x + 1.) * 0.5 * size.x, (1. - ndc.y) * 0.5 * size.y);
    ((0.0..=size.x).contains(&point.x) && (0.0..=size.y).contains(&point.y)).then_some(point)
}

impl Nameplates {
    pub fn sync(
        &mut self,
        script: &mut UiScript,
        bits: u8,
        view: NameplateView,
        units: &[NameplateUnit],
        window: (u32, u32),
        dpi: f32,
    ) {
        self.frames += 1;
        self.states.clear();
        self.rects.clear();
        if self.mouse_told != Some(view.looking) {
            script.set_nameplate_mouse(!view.looking);
            self.mouse_told = Some(view.looking);
        }
        script.set_nameplate_hit_test_veto(view.ground_targeting);
        let Some((centre, centre_position)) = view.camera_unit else {
            script.retire_nameplates();
            return;
        };
        if bits & (PLATE_BIT_ENEMY | PLATE_BIT_FRIEND) == 0 {
            script.retire_nameplates();
            return;
        }
        let dpi = dpi.max(f32::MIN_POSITIVE);
        let window_size = Vec2::new(window.0 as f32, window.1 as f32) / dpi;
        let screen =
            source_config::UiScreen::of(window_size, SourceUiConfig::read(script).widescreen);
        let size = screen.size;
        let seam = size.y / 768.;
        if seam <= 0. {
            script.retire_nameplates();
            return;
        }
        let basis = plate_basis(size);
        let gx = |v: f32| (v * basis).round();
        let (pw, ph) = (gx(0.1), gx(0.025));
        if pw <= 0. || ph <= 0. {
            script.retire_nameplates();
            return;
        }
        let sort_at = Vec2::new(0.4 * size.length(), size.y - 0.3 * size.length());
        let hovered = script.hovered_nameplate();
        let mut candidates = units
            .iter()
            .filter_map(|unit| {
                if unit.key == centre
                    || !unit.selectable
                    || !unit.drawn
                    || unit.health <= 0.
                    || unit.ghost_visual
                    || unit.suppress_created
                    || unit.position.distance_squared(centre_position) > 400.
                    || (unit.friendly && (bits & PLATE_BIT_FRIEND == 0 || unit.totem))
                    || (!unit.friendly && (bits & PLATE_BIT_ENEMY == 0 || unit.reads_dead))
                {
                    return None;
                }
                let point = screen.point(project(
                    view.view_projection,
                    unit.name_point + Vec3::Y * (2. / 3.),
                    window_size,
                )?);
                Some((point.distance_squared(sort_at), point, unit))
            })
            .collect::<Vec<_>>();
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut bucket = SmartBucket::default();
        for (_, point, unit) in candidates {
            let desired = Rect::new(
                point.x - pw * 0.5,
                point.y,
                point.x + pw * 0.5,
                point.y + ph,
            );
            let solved = bucket.resolve(desired, size);
            let left = (solved.min.x * dpi).round() / dpi;
            let top = (solved.min.y * dpi).round() / dpi;
            let plate = Rect::new(left, top, left + pw, top + ph);
            bucket.claim(plate);
            let hover = hovered == Some(unit.key);
            self.states.push(PlateState {
                key: unit.key,
                top_centre: (
                    (plate.min.x + plate.max.x) * 0.5 / seam,
                    (size.y - plate.min.y) / seam,
                ),
                health: unit.health,
                max_health: unit.max_health,
                bar_colour: bar_colour(unit.reaction, unit.is_player),
                name: unit.name.clone(),
                level: unit.level,
                skull: unit.level.is_some_and(|level| {
                    unit.boss
                        || (unit.reaction <= 1
                            && level >= view.player_level + 10
                            && !unit_is_grey(view.player_level, level))
                }),
                level_colour: unit
                    .level
                    .map_or([1.; 3], |level| con_color(view.player_level, level)),
                raid_icon: unit.raid_icon,
                alpha: if view.target.is_some_and(|key| key != unit.key) {
                    178
                } else {
                    255
                },
                lit: hover || view.hovered == Some(unit.key) || view.target == Some(unit.key),
                hovered: hover,
            });
            let min = screen.window_point(plate.min) * dpi;
            let max = screen.window_point(plate.max) * dpi;
            if !view.looking && !view.ground_targeting {
                self.rects.push(egui::Rect::from_min_max(
                    egui::pos2(min.x, min.y),
                    egui::pos2(max.x, max.y),
                ));
            }
        }
        script.sync_nameplates(
            PlateGeometry {
                width: pw / seam,
                height: ph / seam,
                bar_off_x: gx(0.0031) / seam,
                bar_off_y: gx(0.003125) / seam,
                bar_width: gx(0.0804) / seam,
                bar_height: gx(0.007025) / seam,
                level_off_x: gx(0.0092) / seam,
                level_off_y: gx(0.0071) / seam,
                skull_size: gx(0.01) / seam,
                raid_size: gx(0.02) / seam,
                name_height: (0.01 * basis).round().min(32.) / seam,
                level_height: (0.0086 * basis).round().min(32.) / seam,
                shadow_offset: 1. / seam,
            },
            &self.states,
        );
    }
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({"source":"benilla 03b99f4 vplates -> original benilla-ui widgets",
            "frames":self.frames,"live":self.states.len(),"units":self.states.iter().map(|state|serde_json::json!({"guid":state.key,"top_centre":state.top_centre,"health":state.health,"max_health":state.max_health,"alpha":state.alpha,"lit":state.lit,"hovered":state.hovered})).collect::<Vec<_>>()})
    }
}

impl<H: UiHost> StockUi<H> {
    pub(super) fn nameplate_border_texture(
        &mut self,
        path: &str,
        size: (u32, u32),
    ) -> Option<usize> {
        let size = (size.0.max(1), size.1.max(1));
        let key = format!("resampled:{}x{}:{path}", size.0, size.1);
        if let Some(&id) = self.texture_ids.get(&key) {
            return Some(id);
        }
        let original = self.texture(path)?;
        let source = &self.textures[original];
        let pixels =
            border::resample_sharp(&source.rgba, source.width, source.height, size.0, size.1);
        let id = self.push_texture(size.0, size.1, pixels);
        self.texture_ids.insert(key, id);
        Some(id)
    }
    pub fn source_environment_config(
        &self,
    ) -> crate::runtime::source_environment_config::SourceEnvironmentConfig {
        crate::runtime::source_environment_config::SourceEnvironmentConfig::read(
            &self.script,
            self.host.source_state().world,
        )
    }
    pub fn reset_nameplates(&mut self) {
        self.host.source_state_mut().world_entry();
        self.retire_nameplate_widgets();
    }
    /// Hide source widgets and hit regions while the scene has no plate feed.
    /// Only world entry may reset the Lua-owned enable bits.
    pub fn retire_nameplate_widgets(&mut self) {
        self.nameplates.states.clear();
        self.nameplates.rects.clear();
        self.script
            .hosted(&mut self.host, |script| script.retire_nameplates());
    }
    pub fn sync_nameplates(&mut self, view: NameplateView, units: &[NameplateUnit]) {
        let bits = self.host.source_state().plate_bits;
        self.script.hosted(&mut self.host, |script| {
            self.nameplates
                .sync(script, bits, view, units, self.size, self.font_dpi)
        });
    }
    pub fn shows_nameplate(&self, guid: u64) -> bool {
        self.host.source_state().plate_bits & (PLATE_BIT_ENEMY | PLATE_BIT_FRIEND) != 0
            && self.nameplates.states.iter().any(|plate| plate.key == guid)
    }
    pub fn take_nameplate_clicks(&mut self) -> Vec<NamePlateClick> {
        std::mem::take(&mut self.host.source_state_mut().plate_clicks)
            .into_iter()
            .map(|click| NamePlateClick {
                key: click.guid,
                button: match click.action {
                    benilla_ui::script::PlateAction::Select => "LeftButton",
                    benilla_ui::script::PlateAction::Interact => "RightButton",
                }
                .into(),
            })
            .collect()
    }
    pub fn hovered_nameplate(&self) -> Option<u64> {
        self.script.hovered_nameplate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn unit(key: u64) -> NameplateUnit {
        NameplateUnit {
            key,
            position: Vec3::ZERO,
            name_point: Vec3::new(0., 2., 0.),
            health: 37.,
            max_health: 100.,
            name: format!("unit {key}"),
            level: Some(12),
            reaction: 1,
            friendly: false,
            is_player: false,
            selectable: true,
            drawn: true,
            ghost_visual: false,
            reads_dead: false,
            suppress_created: false,
            totem: false,
            boss: false,
            raid_icon: None,
        }
    }
    fn view() -> NameplateView {
        NameplateView {
            view_projection: Mat4::perspective_infinite_reverse_rh(
                55f32.to_radians(),
                1280. / 720.,
                0.1,
            ) * Mat4::look_at_rh(Vec3::new(0., 3., 10.), Vec3::ZERO, Vec3::Y),
            camera_unit: Some((1, Vec3::ZERO)),
            player_level: 10,
            target: Some(2),
            hovered: None,
            looking: false,
            ground_targeting: false,
        }
    }
    #[test]
    fn source_verbs_build_original_widgets_click_identity_and_retain_the_pool() {
        let mut script = UiScript::new().unwrap();
        let mut host = ViewerHost::default();
        script.set_window_size(1280., 720.);
        script
            .run("CreateFrame('Frame','WorldFrame'):SetAllPoints()")
            .unwrap();
        script
            .hosted(&mut host, |s| s.run("ShowNameplates()"))
            .unwrap();
        let mut runtime = Nameplates::default();
        runtime.sync(
            &mut script,
            host.source_state().plate_bits,
            view(),
            &[unit(2), unit(3)],
            (1280, 720),
            1.,
        );
        script.tick(0.);
        assert_eq!(script.nameplate_pool_len(), 2);
        assert_eq!(runtime.states[0].alpha, 255);
        assert_eq!(runtime.states[1].alpha, 178);
        assert_ne!(
            runtime.states[0].top_centre, runtime.states[1].top_centre,
            "claimed source rectangles do not overlap"
        );
        let health=script.eval::<(f32,f32)>("local function second(...) return arg[2] end local p=WorldFrame:GetChildren(); local bar=p:GetChildren(); return bar:GetValue(),second(bar:GetMinMaxValues())").unwrap();
        assert_eq!(health, (37., 100.));
        script.resolve();
        let at = runtime.rects[0].center();
        let seam = 720. / 768.;
        let (x, y) = (at.x / seam, 768. - at.y / seam);
        script.hosted(&mut host, |script| {
            script.mouse_move(x, y);
            script.mouse_button(x, y, "LeftButton", true);
            script.mouse_button(x, y, "LeftButton", false);
        });
        let clicks = std::mem::take(&mut host.source.plate_clicks);
        assert_eq!(clicks.len(), 1);
        assert_eq!(clicks[0].guid, 2);
        script
            .hosted(&mut host, |s| s.run("HideNameplates()"))
            .unwrap();
        runtime.sync(
            &mut script,
            host.source_state().plate_bits,
            view(),
            &[unit(2)],
            (1280, 720),
            1.,
        );
        assert!(runtime.states.is_empty());
        assert_eq!(
            script.nameplate_pool_len(),
            2,
            "anonymous original frames retain addon identity"
        );
    }
    #[test]
    fn actual_draw_health_distance_and_friendly_totem_facts_gate_before_projection() {
        let mut script = UiScript::new().unwrap();
        script
            .run("CreateFrame('Frame','WorldFrame'):SetAllPoints()")
            .unwrap();
        let mut units = vec![unit(2), unit(3), unit(4), unit(5)];
        units[0].drawn = false;
        units[1].health = 0.;
        units[2].position = Vec3::new(20.001, 0., 0.);
        units[3].friendly = true;
        units[3].totem = true;
        let mut runtime = Nameplates::default();
        runtime.sync(
            &mut script,
            PLATE_BIT_ENEMY | PLATE_BIT_FRIEND,
            view(),
            &units,
            (1280, 720),
            1.,
        );
        assert!(runtime.states.is_empty());
        units[2].position = Vec3::new(20., 0., 0.);
        runtime.sync(
            &mut script,
            PLATE_BIT_ENEMY,
            view(),
            &units,
            (1280, 720),
            1.,
        );
        assert_eq!(
            runtime.states.len(),
            1,
            "source distance boundary is inclusive"
        );
        let mut detached = view();
        detached.camera_unit = None;
        runtime.sync(
            &mut script,
            PLATE_BIT_ENEMY,
            detached,
            &units,
            (1280, 720),
            1.,
        );
        assert!(runtime.states.is_empty());
    }
}
