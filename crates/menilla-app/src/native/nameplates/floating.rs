//! Pinned nameplates.rs: 0x6070a0 gating, 0x608f50 line stack and 0x6c6e90 seating.
use crate::client::{
    nameplate_facts::{FloatingName, FloatingNameOptions},
    NativeSession,
};
use anyhow::Result;
use benilla_ui::script::{JustifyH, JustifyV, Outline, RankTitle, UiScript};
use menilla_assets::{
    source_attachments::{Endpoint, SourceEndpoints},
    ui::source_text::{layout_text_quads, FontSpec, Justify, Rect, TextSeat, UiFontAtlas},
    world_text::{GlyphVertex, WorldText},
};
use menilla_world::WorldView;
use myth::{assets::SceneHandle, prelude::*, scene::Frustum};
use std::collections::{BTreeMap, BTreeSet};

// This matches the pinned adapter's bake; geometry itself is in pitch units.
const BAKE_PX: f32 = 36.;
const PREFIXES: [(u32, &str); 3] = [
    (2, "CHAT_FLAG_AFK"),
    (4, "CHAT_FLAG_DND"),
    (8, "CHAT_FLAG_GM"),
];

#[derive(Default)]
pub(super) struct FloatingNames {
    pub(super) pass: WorldText,
    labels: BTreeMap<(u64, u64), Label>,
    presented: BTreeSet<u64>,
    font: Option<(u64, u64, u32)>,
    scene: Option<SceneHandle>,
    time: Option<f64>,
    flash: CombatFlash,
}

#[derive(Default)]
struct CombatFlash {
    last_reset_ms: u32,
    rising: bool,
}

impl CombatFlash {
    // 0x607f67 uses one process-wide phase. A qualifying frame that
    // reaches the end resets at now rather than catching up to its boundary.
    fn sample(&mut self, now: u32) -> u8 {
        if now.wrapping_sub(self.last_reset_ms) >= 500 {
            self.rising = !self.rising;
            self.last_reset_ms = now;
        }
        let t = (500 - now.wrapping_sub(self.last_reset_ms)) as f32 / 500.;
        (128. * if self.rising { 1. - t } else { t }) as u8
    }
}

struct Label {
    name: String,
    detail: Option<String>,
    flags: u32,
    rank: Option<RankTitle>,
    glyphs: Vec<Glyph>,
    rock: Option<Vec3>,
}

struct Glyph {
    offsets: [Vec2; 4],
    uv: [[f32; 2]; 4],
}

impl Label {
    fn matches(&self, name: &FloatingName<'_>) -> bool {
        self.name == name.name
            && self.detail.as_deref() == name.detail
            && self.flags == name.flags
            && self.rank == name.rank
    }

    fn new(
        name: &FloatingName<'_>,
        script: &UiScript,
        atlas: &UiFontAtlas,
        rock: Option<Vec3>,
    ) -> Self {
        let mut text = String::new();
        for (bit, key) in PREFIXES {
            if name.flags & bit != 0 {
                text.push_str(&script.global_text(key));
            }
        }
        let ranked = name.rank.and_then(|rank| {
            benilla_ui::script::decorated_name(
                |key| {
                    let text = script.global_text(key);
                    (!text.is_empty()).then_some(text)
                },
                rank,
                name.name,
            )
        });
        text.push_str(ranked.as_deref().unwrap_or(name.name));
        if let Some(detail) = name.detail {
            text.push_str("\n<");
            text.push_str(detail);
            text.push('>');
        }
        let text = benilla_ui::strings::expand_grammar_escapes(&text);
        Self {
            name: name.name.to_owned(),
            detail: name.detail.map(str::to_owned),
            flags: name.flags,
            rank: name.rank,
            glyphs: layout(&text, atlas),
            rock,
        }
    }

    fn seat(&mut self, feet: Vec3, raw: Vec3, mounted: bool, dt: f32) -> Vec3 {
        if !mounted {
            self.rock = None;
            return raw;
        }
        // Pinned Benilla mount deviation: keep 70% of the rider-relative
        // oscillation around a 1.5/s slow mean, snapping a 1-yard stance jump.
        let offset = raw - feet;
        let mean = self.rock.get_or_insert(offset);
        if (offset - *mean).length_squared() > 1. {
            *mean = offset;
        } else {
            *mean += (offset - *mean) * (1. - (-1.5 * dt).exp());
        }
        feet + *mean + (offset - *mean) * 0.7
    }
}

fn layout(text: &str, atlas: &UiFontAtlas) -> Vec<Glyph> {
    let mut engine = atlas.lock();
    let src = engine.drawn_size(BAKE_PX);
    let baseline = ((f64::from(src) * f64::from(engine.ascent_ratio(None)) + 0.5).floor()
        / f64::from(src)) as f32;
    let line_count = text.split('\n').count() as f32;
    let mut glyphs = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        let quads = layout_text_quads(
            &mut engine,
            line,
            Rect::new(0., 0., 0., 0.),
            [1.; 4],
            Justify {
                h: JustifyH::Center,
                v: JustifyV::Middle,
            },
            0,
            FontSpec {
                path: None,
                height: Some(BAKE_PX),
                outline: Outline::None,
                monochrome: false,
                spacing: 0.,
                shadow_x: 0.,
                alpha_gradient: None,
                non_space_wrap: false,
                max_lines: 0,
            },
            TextSeat::Exact,
        );
        let Some(bounds) = quads.iter().map(|quad| quad.rect).reduce(|a, b| Rect {
            min: a.min.min(b.min),
            max: a.max.max(b.max),
        }) else {
            continue;
        };
        let cx = (bounds.min.x + bounds.max.x) * 0.5;
        let top = line_count - index as f32 + baseline;
        glyphs.extend(quads.into_iter().map(|quad| {
            let x0 = (quad.rect.min.x - cx) / src;
            let x1 = (quad.rect.max.x - cx) / src;
            let y0 = top - quad.rect.min.y / src;
            let y1 = top - quad.rect.max.y / src;
            Glyph {
                offsets: [
                    Vec2::new(x0, y0),
                    Vec2::new(x1, y0),
                    Vec2::new(x1, y1),
                    Vec2::new(x0, y1),
                ],
                uv: quad.uv.corners,
            }
        }));
    }
    glyphs
}

fn height_scale(height: f32) -> f32 {
    if height > 4. {
        (height / 4.) * 1.5 * 0.2
    } else {
        0.2
    }
}

impl FloatingNames {
    pub(super) fn prepare(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &mut NativeSession,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
        covered: bool,
        self_faded: bool,
        time: f64,
        bubble_is_live: impl Fn(u64) -> bool,
    ) -> Result<()> {
        self.pass.vertices.clear();
        self.presented.clear();
        let dt = self
            .time
            .replace(time)
            .map_or(0., |old| (time - old).max(0.)) as f32;
        let flash = session.floating_name_flash_target().map(|guid| {
            (
                guid,
                f32::from(self.flash.sample((time * 1000.) as u64 as u32)) / 255.,
            )
        });
        let Some((world, ui)) = world.filter(|_| !covered).zip(session.world_ui.as_ref()) else {
            self.labels.clear();
            return Ok(());
        };
        let Some(projection) = world.client_camera_projection(engine, engine.size()) else {
            return Ok(());
        };
        let font = (
            ui.script.session(),
            ui.font_atlas.generation,
            ui.font_atlas.dpi().to_bits(),
        );
        let scene = world.client_actor_scene_handle();
        if self.font != Some(font) || self.scene != Some(scene) {
            self.labels.clear();
            self.font = Some(font);
            self.scene = Some(scene);
        }
        let flag = |key, default| ui.script.cvar_int(key).map_or(default, |value| value != 0);
        let options = FloatingNameOptions {
            player: flag("UnitNamePlayer", true),
            npc: flag("UnitNameNPC", false),
            own: flag("UnitNameOwn", false),
            guild: flag("UnitNamePlayerGuild", true),
            rank: flag("UnitNamePlayerPVPTitle", true),
        };
        let transform = projection.view_projection;
        let rows = transform.transpose();
        let right = rows.x_axis.truncate().normalize_or_zero();
        let up = rows.y_axis.truncate().normalize_or_zero();
        let frustum = Frustum::from_matrix(transform);
        let policies = BTreeMap::new();
        let mut seen = BTreeSet::new();
        session.for_each_floating_name(
            options,
            self_faded,
            |guid, allocation| {
                !bubble_is_live(guid)
                    && !ui.shows_nameplate(guid)
                    && world
                        .client_nameplate_drawn_body(engine, guid, allocation, &frustum)
                        .is_some()
            },
            |name| {
                let Some(entity) = world.client_actor_entity(name.guid) else {
                    return Ok(());
                };
                let Some(orientation) = world.client_actor_entity_world(engine, entity) else {
                    return Ok(());
                };
                let feet = Vec3::from(orientation.translation);
                let mounted = world.client_actor_has_mount(name.guid);
                let overhead = world
                    .client_spell_actor_frame(
                        engine,
                        name.guid,
                        endpoints,
                        Endpoint::NamePoint { mounted },
                        &policies,
                    )?
                    .map_or_else(
                        || {
                            // Pinned OverheadFallback, read the actual authored body bounds.
                            let frame = world
                                .client_actor_world_frame(engine, name.guid)
                                .unwrap_or(orientation);
                            let (scale, _, body_feet) = frame.to_scale_rotation_translation();
                            let height = world.client_spell_entity_name_height(entity);
                            body_feet + Vec3::Y * (scale.y * height * 1.25)
                        },
                        |frame| frame.attachment.w_axis.truncate(),
                    );
                let key = (name.guid, name.allocation);
                seen.insert(key);
                let label = self
                    .labels
                    .entry(key)
                    .or_insert_with(|| Label::new(&name, &ui.script, &ui.font_atlas, None));
                if !label.matches(&name) {
                    *label = Label::new(&name, &ui.script, &ui.font_atlas, label.rock);
                }
                let anchor = label.seat(feet, overhead, mounted, dt);
                let scale = height_scale(anchor.y - feet.y);
                let color = match flash {
                    Some((guid, g)) if guid == name.guid => [1., g, 0., 1.],
                    _ => [name.color[0], name.color[1], name.color[2], 1.],
                };
                for glyph in &label.glyphs {
                    for i in [0, 2, 1, 0, 3, 2] {
                        let offset = glyph.offsets[i] * scale;
                        let position = anchor + right * offset.x + up * offset.y;
                        self.pass.vertices.push(GlyphVertex {
                            clip: (transform * position.extend(1.)).to_array(),
                            uv: glyph.uv[i],
                            color,
                        });
                    }
                }
                if !label.glyphs.is_empty() {
                    self.presented.insert(name.guid);
                }
                Ok(())
            },
        )?;
        self.labels.retain(|key, _| seen.contains(key));
        if !self.pass.vertices.is_empty() {
            self.pass.atlas = session
                .world_ui
                .as_mut()
                .and_then(|ui| ui.world_font_texture(engine));
        }
        Ok(())
    }

    pub(super) fn shows(&self, guid: u64) -> bool {
        self.presented.contains(&guid)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn melee_flash_samples_the_source_byte_and_resets_on_a_late_flip() {
        let mut flash = super::CombatFlash::default();
        assert_eq!(flash.sample(250), 64);
        assert_eq!(flash.sample(499), 0);
        assert_eq!(flash.sample(510), 0);
        assert_eq!(flash.sample(760), 64);
        assert_eq!(flash.sample(1012), 128);
        assert_eq!(flash.sample(1262), 64);
    }
}
