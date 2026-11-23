//! Pinned Benilla raid_marks.rs: the world marker leg of the unit-name pass.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use super::{floating, overhead_anchor};
use crate::client::NativeSession;
use anyhow::Result;
use menilla_assets::{
    source_attachments::SourceEndpoints,
    world_text::{GlyphVertex, RaidMarkAtlas, WorldTextVertices},
};
use menilla_world::WorldView;
use myth::prelude::*;
use std::{collections::BTreeMap, sync::Arc};

const ATLAS: &str = r"Interface\TargetingFrame\UI-RaidTargetingIcons.blp";

#[derive(Default)]
pub(super) struct RaidMarks {
    pub(super) vertices: WorldTextVertices,
    pub(super) atlas: Option<Arc<RaidMarkAtlas>>,
    atlas_missing: bool,
}

impl RaidMarks {
    pub(super) fn prepare(
        &mut self,
        engine: &Engine,
        world: Option<&WorldView>,
        session: &NativeSession,
        endpoints: &mut BTreeMap<String, SourceEndpoints>,
        names: &floating::FloatingNames,
        covered: bool,
    ) -> Result<()> {
        let vertices = self.vertices.begin_frame();
        let board = session.raid_mark_board();
        if self.atlas_missing || board == [0; 8] || covered {
            return Ok(());
        }
        let Some((world, ui)) = world.zip(session.world_ui.as_ref()) else {
            return Ok(());
        };
        let Some(projection) = world.client_camera_projection(engine, engine.size()) else {
            return Ok(());
        };
        let transform = projection.view_projection;
        let rows = transform.transpose();
        let right = rows.x_axis.truncate().normalize_or_zero();
        let up = rows.y_axis.truncate().normalize_or_zero();
        let objects = session.objects();
        for (slot, guid) in board.into_iter().enumerate() {
            if guid == 0 || ui.shows_nameplate(guid) {
                continue;
            }
            let Some(record) = objects.object(guid).filter(|record| record.is_unit()) else {
                continue;
            };
            let Some(actor) = world.client_actor_live_entity(guid).filter(|a| {
                a.owner
                    .is_some_and(|owner| owner.allocation == record.allocation)
            }) else {
                continue;
            };
            let Some((feet, mut anchor)) = overhead_anchor(
                world,
                engine,
                guid,
                actor.entity,
                world.client_actor_has_mount(guid),
                endpoints,
            )?
            else {
                continue;
            };
            // A live name raises the mark by one pitch above the whole line stack.
            // The mark seats at the raw attachment even if a mount's name is smoothed.
            if let Some(lines) = names.line_count(guid, record.allocation) {
                anchor.y += (lines as f32 + 1.) * floating::height_scale(anchor.y - feet.y);
            }

            // 0x6c709a: one-yard unit quad, a quarter-atlas cell per wire slot.
            let positions = [
                anchor - right * 0.5 + up,
                anchor + right * 0.5 + up,
                anchor + right * 0.5,
                anchor - right * 0.5,
            ];
            let u = (slot & 3) as f32 * 0.25;
            let v = (slot >> 2) as f32 * 0.25;
            let uv = [[u, v], [u + 0.25, v], [u + 0.25, v + 0.25], [u, v + 0.25]];
            for i in [0, 1, 3, 3, 1, 2] {
                vertices.push(GlyphVertex {
                    clip: (transform * positions[i].extend(1.)).to_array(),
                    uv: uv[i],
                    color: [1.; 4],
                });
            }
        }
        if vertices.is_empty() || self.atlas.is_some() {
            return Ok(());
        }
        match load_atlas(&session.chain()) {
            Ok(atlas) => self.atlas = Some(Arc::new(atlas)),
            Err(error) => {
                log::warn!("raid marker atlas {ATLAS}: {error:#}");
                self.atlas_missing = true;
                vertices.clear();
            }
        }
        Ok(())
    }
}

fn load_atlas(chain: &benilla_formats::Chain) -> Result<RaidMarkAtlas> {
    let decoded = benilla_blp::decode(&chain.read(ATLAS)?)?;
    Ok(RaidMarkAtlas {
        width: decoded.width,
        height: decoded.height,
        levels: decoded.mips.len() as u32,
        rgba: decoded.mips.into_iter().flat_map(|mip| mip.rgba).collect(),
    })
}
