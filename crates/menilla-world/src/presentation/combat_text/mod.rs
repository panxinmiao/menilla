//! WORLDTEXTSTRING on Myth. Pinned benilla 03b99f4 combat_text/{mod,law}.rs
//! and smart_rect.rs; Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
//! The host submits confirmed results and a source overhead point. This module
//! owns the source gates, four slots, font, category clocks and glyph placement.

pub mod law;
pub(crate) mod smart_rect;

use benilla_ui::script::{JustifyH, JustifyV, Outline, UiScript};
use law::{CATEGORIES, argb, claimed_box_px, fade_alpha, scale_value, shadow_offset_px, text_px};
pub use law::{DamageSource, DamageTextGates, damage_color, melee_styled};
use menilla_assets::ui::source_text::{
    self, FontSpec, Justify, Rect, TextSeat, UiFontAtlas, UiQuad,
};
use myth::math::{Mat4, Vec2, Vec3};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextBody {
    Literal(String),
    Word(&'static str),
}

/// Source entity identity used by the per-entity slot cap and creation order.
/// Old admitted strings may outlive their original WorldView on a world cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Anchor {
    Legacy(u64),
    Entity {
        scene: myth::assets::SceneHandle,
        node: u64,
    },
}
impl From<u64> for Anchor {
    fn from(value: u64) -> Self {
        Self::Legacy(value)
    }
}
/// A result supplied by the host; no combat, projectile or skill timer lives here.
pub struct Spawn {
    pub anchor: Anchor,
    pub overhead: Vec3,
    pub text: TextBody,
    pub category: u8,
    pub color: Option<u32>,
}

struct WorldText {
    anchor: Anchor,
    pos: Vec3,
    born: f64,
    text: String,
    category: u8,
    color: u32,
    slot: u8,
}

pub const MAX_PER_UNIT: u8 = 4;

#[derive(Default)]
pub struct CombatText {
    texts: Vec<WorldText>,
    now: f64,
    font: Option<String>,
    font_bound: bool,
    gates: DamageTextGates,
    widescreen_off: bool,
    words: BTreeMap<&'static str, String>,
    admitted: u64,
    capped: u64,
    gated: u64,
    projected: usize,
}

impl CombatText {
    /// The login UI-load tail supplies this immutable receipt before its first
    /// PLAYER_LOGIN tick. A bound missing/empty value also stays missing until
    /// the owner is replaced on the next login.
    pub fn bind_source_font(&mut self, font: Option<String>) {
        if !self.font_bound {
            self.font = font.filter(|font| !font.is_empty());
            self.font_bound = true;
        }
    }

    /// Font is read once after the world-entry UI load. Gates remain live CVars;
    /// a later Lua font assignment, including reloadui, does not replace the face.
    pub fn set_source_options(&mut self, script: &UiScript) {
        if !self.font_bound {
            let font = script
                .lua()
                .globals()
                .get::<Option<String>>("DAMAGE_TEXT_FONT")
                .ok()
                .flatten()
                .filter(|s| !s.is_empty());
            self.bind_source_font(font);
        }
        let flag = |name| script.cvar_int(name).is_none_or(|v| v != 0);
        self.gates = DamageTextGates {
            combat_damage: flag("CombatDamage"),
            pet_melee: flag("PetMeleeDamage"),
            pet_spell: flag("PetSpellDamage"),
        };
        self.widescreen_off = !flag("widescreen");
    }

    /// Compatibility for producers that submit through `spawn` without the
    /// VM. The native source consumer resolves only an actual word at spawn.
    pub fn set_source_ui(&mut self, script: &UiScript) {
        self.set_source_options(script);
        for key in [
            "MISS", "RESIST", "DODGE", "PARRY", "BLOCK", "EVADE", "IMMUNE", "DEFLECT", "ABSORB",
            "REFLECT",
        ] {
            match script
                .lua()
                .globals()
                .get::<Option<String>>(key)
                .ok()
                .flatten()
                .filter(|s| !s.is_empty())
            {
                Some(value) => {
                    self.words.insert(key, value);
                }
                None => {
                    self.words.remove(key);
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.texts.clear();
        self.now = 0.;
        self.admitted = 0;
        self.capped = 0;
        self.gated = 0;
        self.projected = 0;
    }

    pub fn advance(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0. {
            self.now += f64::from(dt);
        }
    }

    /// Source admits the batch before expiring old slots (`float_combat_text`).
    pub fn finish_batch(&mut self) {
        self.texts.retain(|t| {
            (self.now - t.born) * 1000. < f64::from(CATEGORIES[t.category as usize].dur_ms)
        });
    }

    /// Numeric result entry point. Classification comes from actual ownership and
    /// Spell.dbc, never from a school palette or the critical flag.
    pub fn damage(
        &mut self,
        anchor: u64,
        overhead: Vec3,
        source: DamageSource,
        melee: bool,
        damage: u32,
        critical: bool,
    ) {
        let Some(color) = damage_color(self.gates, source, melee) else {
            self.gated += 1;
            return;
        };
        if let Some((category, text)) = law::spell_text(damage, 0, 0, 0, critical) {
            self.spawn(Spawn {
                anchor: anchor.into(),
                overhead,
                text,
                category,
                color,
            });
        }
    }

    /// `FrameScript_GetText` runs for this word when it is admitted, even when
    /// all four slots are occupied. A missing/empty word draws nothing.
    pub fn spawn_from_ui(&mut self, mut spawn: Spawn, script: &UiScript) {
        if let TextBody::Word(key) = &spawn.text {
            let Some(text) = script
                .lua()
                .globals()
                .get::<Option<String>>(*key)
                .ok()
                .flatten()
                .filter(|text| !text.is_empty())
            else {
                return;
            };
            spawn.text = TextBody::Literal(text);
        }
        self.spawn(spawn);
    }

    pub fn spawn(&mut self, spawn: Spawn) {
        let Some(category) = CATEGORIES.get(usize::from(spawn.category)) else {
            return;
        };
        let text = match spawn.text {
            TextBody::Literal(text) => text,
            TextBody::Word(key) => match self.words.get(key) {
                Some(text) => text.clone(),
                None => return,
            },
        };
        let Some(slot) = (0..MAX_PER_UNIT).find(|slot| {
            !self
                .texts
                .iter()
                .any(|t| t.anchor == spawn.anchor && t.slot == *slot)
        }) else {
            self.capped += 1;
            return;
        };
        self.texts.push(WorldText {
            anchor: spawn.anchor,
            pos: spawn.overhead - Vec3::Y / 3.,
            born: self.now,
            text,
            category: spawn.category,
            color: spawn.color.unwrap_or(category.color),
            slot,
        });
        self.admitted += 1;
    }

    /// Produces the same source glyph records as the stock UI. A compositor may
    /// place these in its world-text band before all FrameXML, on the shared atlas.
    pub fn quads(
        &mut self,
        atlas: &mut UiFontAtlas,
        view_projection: &Mat4,
        size: Vec2,
        dpi: f32,
    ) -> Vec<UiQuad> {
        self.projected = 0;
        self.finish_batch();
        if size.x <= 0. || size.y <= 0. {
            return Vec::new();
        }
        atlas.begin_frame(dpi);
        let viewport = if self.widescreen_off {
            Vec2::new(size.y * (4. / 3.), size.y)
        } else {
            size
        };
        let stretch = size.x / viewport.x;
        let mut bucket = smart_rect::SmartBucket::default();
        bucket.clear();
        let mut order = (0..self.texts.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| (self.texts[i].anchor, std::cmp::Reverse(self.texts[i].slot)));
        let mut culled = Vec::new();
        let mut out = Vec::new();
        for i in order {
            let t = &self.texts[i];
            let cat = &CATEGORIES[t.category as usize];
            let elapsed_ms = ((self.now - t.born) * 1000.) as f32;
            let life = elapsed_ms / cat.dur_ms;
            let Some(mut screen) =
                project(view_projection, size, t.pos + Vec3::Y * (cat.rise * life))
            else {
                culled.push(i);
                continue;
            };
            screen.x /= stretch;
            if self.font.is_none() {
                continue;
            }
            let value = scale_value(t.category, life);
            let mut engine = atlas.lock();
            let mut glyphs = source_text::layout_text_quads(
                &mut engine,
                &t.text,
                Rect {
                    min: screen,
                    max: screen,
                },
                argb(t.color),
                Justify {
                    h: JustifyH::Center,
                    v: JustifyV::Middle,
                },
                0,
                FontSpec {
                    path: self.font.as_deref(),
                    height: Some(text_px(value, viewport)),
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
            drop(engine);
            let (alpha, shadow_alpha) = fade_alpha(cat, elapsed_ms);
            let mut bounds: Option<Rect> = None;
            for q in &mut glyphs {
                q.color[3] = f32::from(alpha) / 255.;
                bounds = Some(bounds.map_or(q.rect, |b| Rect {
                    min: b.min.min(q.rect.min),
                    max: b.max.max(q.rect.max),
                }));
            }
            if let Some(b) = bounds {
                let claim = claimed_box_px(b.width(), value, viewport);
                let (hw, hh) = (claim.x * 0.5, claim.y * 0.5);
                let cx = screen
                    .x
                    .clamp(hw.min(viewport.x - hw), (viewport.x - hw).max(hw));
                let cy = screen
                    .y
                    .clamp(hh.min(viewport.y - hh), (viewport.y - hh).max(hh));
                let solved =
                    bucket.resolve(Rect::new(cx - hw, cy - hh, cx + hw, cy + hh), viewport);
                bucket.claim(solved);
                let target = (solved.min + solved.max) * 0.5;
                let shift = target - Vec2::new((b.min.x + b.max.x) * 0.5, b.max.y);
                for q in &mut glyphs {
                    q.rect.min += shift;
                    q.rect.max += shift;
                }
                self.projected += 1;
            }
            if shadow_alpha > 0 {
                let offset = shadow_offset_px(viewport);
                out.extend(glyphs.iter().map(|q| {
                    let mut q = q.clone();
                    q.rect.min += offset;
                    q.rect.max += offset;
                    q.color = [0., 0., 0., f32::from(shadow_alpha) / 255.];
                    q
                }));
            }
            out.append(&mut glyphs);
        }
        culled.sort_unstable();
        let mut i = 0;
        self.texts.retain(|_| {
            let keep = culled.binary_search(&i).is_err();
            i += 1;
            keep
        });
        // UiScreen::window_point: stretch only after the source-space seat and raster.
        for q in &mut out {
            q.rect.min.x *= stretch;
            q.rect.max.x *= stretch;
        }
        out
    }

    pub fn stats(&self) -> Value {
        json!({"source":"benilla 03b99f4 WORLDTEXTSTRING + SmartScreenRect", "font":self.font,
            "active":self.texts.len(), "projected":self.projected,"admitted":self.admitted,"capped":self.capped,"gated":self.gated,
            "max_per_unit":MAX_PER_UNIT,
            "gates":{"CombatDamage":self.gates.combat_damage,"PetMeleeDamage":self.gates.pet_melee,"PetSpellDamage":self.gates.pet_spell},
            "colors":{"player_melee":"FFFFFFFF","player_spell":"FFFFDE00","pet_melee":"FFFF8400","pet_spell":"FFFFDE00"}})
    }
}

/// Backend projection uses the actual Myth camera, including its near plane.
/// The source rejects both failed projection and off-viewport anchors, freeing slots.
fn project(view_projection: &Mat4, size: Vec2, point: Vec3) -> Option<Vec2> {
    let clip = *view_projection * point.extend(1.);
    if !clip.is_finite() || clip.w <= 0. || clip.z < 0. || clip.z > clip.w {
        return None;
    }
    let ndc = clip.truncate() / clip.w;
    if ndc.x.abs() > 1. || ndc.y.abs() > 1. {
        return None;
    }
    Some(Vec2::new(
        (ndc.x + 1.) * 0.5 * size.x,
        (1. - ndc.y) * 0.5 * size.y,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_old_world_strings_do_not_cap_reused_node_bits_in_the_next_scene() {
        use myth::prelude::*;
        let mut engine = Engine::new(RendererInitConfig::default(), RendererSettings::default());
        let old_scene = engine.scene_manager.create_scene();
        let old = engine
            .scene_manager
            .get_scene_mut(old_scene)
            .unwrap()
            .create_node();
        let new_scene = engine.scene_manager.create_scene();
        let new = engine
            .scene_manager
            .get_scene_mut(new_scene)
            .unwrap()
            .create_node();
        assert_eq!(
            old.to_bits(),
            new.to_bits(),
            "each Scene owns its own node storage"
        );
        let mut text = CombatText::default();
        for (scene, node) in [(old_scene, old), (new_scene, new)] {
            for _ in 0..MAX_PER_UNIT {
                text.spawn(Spawn {
                    anchor: Anchor::Entity {
                        scene,
                        node: node.to_bits(),
                    },
                    overhead: Vec3::ZERO,
                    text: TextBody::Literal("1".into()),
                    category: 0,
                    color: None,
                });
            }
        }
        assert_eq!(text.texts.len(), usize::from(MAX_PER_UNIT) * 2);
        assert_eq!(text.capped, 0);
    }
    #[test]
    fn login_font_receipt_is_bound_before_login_tick_and_survives_later_vm_assignments() {
        let script = UiScript::new().unwrap();
        script
            .run("DAMAGE_TEXT_FONT = 'Fonts\\\\Late.ttf'")
            .unwrap();
        let mut text = CombatText::default();
        text.bind_source_font(Some("Fonts\\Login.ttf".into()));
        text.set_source_ui(&script);
        assert_eq!(text.font.as_deref(), Some("Fonts\\Login.ttf"));
        text.clear(); // retained-VM scene reset, not a new login
        text.set_source_ui(&script);
        assert_eq!(text.font.as_deref(), Some("Fonts\\Login.ttf"));
        let mut absent = CombatText::default();
        absent.bind_source_font(None);
        absent.set_source_ui(&script);
        assert_eq!(
            absent.font, None,
            "a missing login font cannot be replaced at the first float"
        );
        let mut next_login = CombatText::default();
        next_login.set_source_ui(&script); // compatibility API
        assert_eq!(next_login.font.as_deref(), Some("Fonts\\Late.ttf"));
    }

    #[test]
    fn native_word_lookup_occurs_only_for_actual_spawns_and_keeps_each_localized_snapshot() {
        let script = UiScript::new().unwrap();
        // A minimal VM has not loaded GlobalStrings/world bootstrap, which
        // publishes _G. Expose its actual globals table, not a substitute map.
        let globals = script.lua().globals();
        globals.set("_G", globals.clone()).unwrap();
        script
            .run(
                r#"
            fct_word_reads=0 fct_locale='Résiste'
            RESIST=nil
            local words={MISS=true,RESIST=true,DODGE=true,PARRY=true,BLOCK=true,EVADE=true,
                IMMUNE=true,DEFLECT=true,ABSORB=true,REFLECT=true}
            setmetatable(_G,{__index=function(_,key)
                if words[key] then
                    fct_word_reads=fct_word_reads+1
                    if key=='RESIST' then return fct_locale end
                end
            end})
        "#,
            )
            .unwrap();
        let mut text = CombatText::default();
        text.bind_source_font(None);
        let spawn = |body| Spawn {
            anchor: 7.into(),
            overhead: Vec3::Y,
            text: body,
            category: 3,
            color: None,
        };
        text.set_source_options(&script);
        text.spawn_from_ui(spawn(TextBody::Literal("53".into())), &script);
        assert_eq!(
            script.eval::<u32>("return fct_word_reads").unwrap(),
            0,
            "options and numeric text do not prefetch outcome words"
        );
        text.spawn_from_ui(spawn(TextBody::Word("RESIST")), &script);
        script.run("fct_locale='Résistance suivante'").unwrap();
        text.set_source_options(&script);
        text.spawn_from_ui(spawn(TextBody::Word("RESIST")), &script);
        assert_eq!(script.eval::<u32>("return fct_word_reads").unwrap(), 2);
        assert_eq!(
            text.texts
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["53", "Résiste", "Résistance suivante"]
        );
        script.run("fct_locale=''").unwrap();
        text.spawn_from_ui(spawn(TextBody::Word("RESIST")), &script);
        script.run("fct_locale=nil").unwrap();
        text.spawn_from_ui(spawn(TextBody::Word("RESIST")), &script);
        assert_eq!(script.eval::<u32>("return fct_word_reads").unwrap(), 4);
        assert_eq!(
            text.texts.len(),
            3,
            "empty and missing actual localized words admit nothing"
        );
    }

    #[test]
    fn result_gates_four_slots_and_lifetime_keep_spawn_snapshot() {
        let mut text = CombatText::default();
        text.damage(9, Vec3::Y * 3., DamageSource::Player, true, 53, true);
        for _ in 0..4 {
            text.damage(9, Vec3::Y * 3., DamageSource::Pet, false, 11, false);
        }
        assert_eq!((text.texts.len(), text.capped), (4, 1));
        assert_eq!(
            (text.texts[0].color, text.texts[1].color),
            (0xffff_ffff, 0xffff_de00)
        );
        let anchor = text.texts[0].pos;
        text.advance(0.2);
        assert_eq!(text.texts[0].pos, anchor);
        text.gates.combat_damage = false;
        text.damage(10, Vec3::ZERO, DamageSource::Player, false, 1, false);
        assert_eq!((text.texts.len(), text.gated), (4, 1));
        text.advance(1.31);
        text.finish_batch();
        assert!(text.texts.is_empty());
    }
}
