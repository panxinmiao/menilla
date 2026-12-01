//! World unit hover publication in fixed ui_tooltip order; see world_hover.PROVENANCE.json.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0
use benilla_ui::script::{UiScript, UnitState};

/// Actual picked unit facts. An unavailable UNIT_FIELD_TARGET is zero, as upstream.
pub struct UnitHover {
    pub unit: UnitState,
    pub target: u64,
}

#[derive(Default)]
pub struct WorldHover {
    published: bool,
}

/// Publish actual health for the tooltip's GUID watcher, including a fading old hover.
pub fn publish_unit(script: &mut UiScript, guid: u64, unit: Option<UnitState>) {
    let health = unit.as_ref().map(|unit| (unit.health, unit.max_health));
    script.set_unit_by_guid(guid, unit);
    if let Some((health, max_health)) = health {
        script.tooltip_unit_health(guid, health, max_health);
    }
}

impl WorldHover {
    /// A held non-unit GUID must not transiently publish None each frame.
    fn sync_object(&mut self, script: &mut UiScript, guid: u64, corpse: bool, floating: bool) {
        if std::mem::take(&mut self.published) {
            script.set_unit("mouseover", None);
        }
        if script.publish_world_mouseover(Some(guid)) {
            if corpse {
                script.world_tooltip_corpse(guid);
            } else {
                script.world_tooltip_object(guid, floating);
            }
        }
    }
    /// Keep the VM's last publish authoritative: a stock hover leave also clears it.
    pub fn sync(&mut self, script: &mut UiScript, hover: Option<UnitHover>) {
        let Some(UnitHover { unit, target }) = hover else {
            if std::mem::take(&mut self.published) {
                script.set_unit("mouseover", None);
            }
            script.publish_world_mouseover(None);
            return;
        };
        let changed = script.publish_world_mouseover(Some(unit.guid));
        if changed {
            script.seat_world_mouseover_unit(unit.guid, target);
        }
        script.set_unit("mouseover", Some(unit));
        self.published = true;
        // Only a new hover runs the default anchor and UPDATE_MOUSEOVER_UNIT (0x492983).
        // An existing unit's name and skinnable callbacks rebuild its tooltip at the packet.
        if changed {
            script.world_tooltip_unit("mouseover");
        }
    }
}

impl<H: super::UiHost> super::StockUi<H> {
    pub fn sync_world_object_hover(&mut self, guid: u64, corpse: bool, floating: bool) {
        self.script.hosted(&mut self.host, |script| {
            self.world_hover.sync_object(script, guid, corpse, floating)
        });
    }
    pub fn publish_world_unit(&mut self, guid: u64, unit: Option<UnitState>) {
        self.script
            .hosted(&mut self.host, |script| publish_unit(script, guid, unit));
    }

    pub fn sync_world_hover(&mut self, hover: Option<UnitHover>) {
        self.script.hosted(&mut self.host, |script| {
            self.world_hover.sync(script, hover)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script() -> UiScript {
        let script = UiScript::new().unwrap();
        let doc = benilla_ui::framexml::parse(
            r#"<Ui><Font name="HoverText" font="Fonts\FRIZQT__.TTF" virtual="true"><FontHeight><AbsValue val="12"/></FontHeight></Font><GameTooltip name="GameTooltip"><Layers><Layer level="ARTWORK"><FontString name="$parentTextLeft1" inherits="HoverText"/><FontString name="$parentTextRight1" inherits="HoverText"/><FontString name="$parentTextLeft2" inherits="HoverText"/><FontString name="$parentTextRight2" inherits="HoverText"/></Layer></Layers></GameTooltip></Ui>"#,
        ).unwrap();
        let report = benilla_ui::loader::load(&script, &doc, &|_| None);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        script.run("CreateFrame('Frame','UIParent'):SetAllPoints(); CreateFrame('StatusBar','GameTooltipStatusBar',GameTooltip); GameTooltip:Hide(); builds=0; events=0; observer=CreateFrame('Frame'); observer:RegisterEvent('UPDATE_MOUSEOVER_UNIT'); observer:SetScript('OnEvent',function() events=events+1; seen_name=UnitName('mouseover') end); GameTooltip:SetScript('OnTooltipSetDefaultAnchor',function() builds=builds+1; GameTooltip:SetOwner(UIParent,'ANCHOR_NONE') end)").unwrap();
        script
    }

    fn unit() -> UnitState {
        UnitState {
            exists: true,
            has_object: true,
            guid: 107,
            name: Some("Wolf".into()),
            health: 60,
            max_health: 100,
            level: 10,
            ..Default::default()
        }
    }

    #[test]
    fn held_nonunit_guid_does_not_cycle_null_or_keep_the_previous_unit_token() {
        let (mut script, mut hover) = (script(), WorldHover::default());
        hover.sync(
            &mut script,
            Some(UnitHover {
                unit: unit(),
                target: 0,
            }),
        );
        assert_eq!(script.eval::<u32>("return events").unwrap(), 1);
        hover.sync_object(&mut script, 200, false, false);
        assert_eq!(script.world_mouseover(), Some(200));
        assert!(script.unit_view("mouseover").is_none());
        assert!(
            !script.publish_world_mouseover(Some(200)),
            "held GO GUID remains the VM's last publish"
        );
        hover.sync_object(&mut script, 200, false, false);
        assert!(!script.publish_world_mouseover(Some(200)));
        hover.sync_object(&mut script, 201, true, false);
        assert_eq!(script.world_mouseover(), Some(201));
        assert_eq!(
            script.eval::<u32>("return events").unwrap(),
            1,
            "nonunit arms never invent UPDATE_MOUSEOVER_UNIT"
        );
        hover.sync(&mut script, None);
        assert_eq!(script.world_mouseover(), None);
        assert!(script.unit_view("mouseover").is_none());
    }

    #[test]
    fn held_hover_keeps_its_anchor_and_event_while_the_unit_callbacks_update_it() {
        let (mut script, mut hover) = (script(), WorldHover::default());
        let mut state = unit();
        publish_unit(&mut script, state.guid, Some(state.clone()));
        hover.sync(
            &mut script,
            Some(UnitHover {
                unit: state.clone(),
                target: 0,
            }),
        );
        assert_eq!(script.world_mouseover(), Some(107));
        assert_eq!(
            script
                .eval::<(u32, u32, String)>("return builds, events, seen_name")
                .unwrap(),
            (1, 1, "Wolf".into())
        );
        assert_eq!(script.unit_guids_view().mouseover, 107);

        state.health = 30;
        publish_unit(&mut script, state.guid, Some(state.clone()));
        hover.sync(
            &mut script,
            Some(UnitHover {
                unit: state.clone(),
                target: 0,
            }),
        );
        assert_eq!(
            script
                .eval::<(u32, u32, u32)>("return builds, events, GameTooltipStatusBar:GetValue()")
                .unwrap(),
            (1, 1, 30)
        );
        state.name = Some("Timber Wolf".into());
        publish_unit(&mut script, state.guid, Some(state.clone()));
        assert!(script.tooltip_unit_refresh(state.guid));
        hover.sync(
            &mut script,
            Some(UnitHover {
                unit: state,
                target: 0,
            }),
        );
        assert_eq!(
            script
                .eval::<(u32, u32, String, String)>(
                    "return builds, events, GameTooltipTextLeft1:GetText(), UnitName('mouseover')"
                )
                .unwrap(),
            (1, 1, "Timber Wolf".into(), "Timber Wolf".into())
        );
        assert!(script.take_errors().is_empty());
    }

    #[test]
    fn leaving_clears_the_unit_without_faking_an_event_and_fading_health_follows_guid() {
        let (mut script, mut hover) = (script(), WorldHover::default());
        let mut state = unit();
        publish_unit(&mut script, state.guid, Some(state.clone()));
        hover.sync(
            &mut script,
            Some(UnitHover {
                unit: state.clone(),
                target: 0,
            }),
        );
        hover.sync(&mut script, None);
        assert_eq!(script.world_mouseover(), None);
        assert!(script.unit_view("mouseover").is_none());
        assert!(
            script
                .eval::<bool>("return UnitExists('mouseover') == nil and events == 1")
                .unwrap()
        );
        state.health = 20;
        publish_unit(&mut script, state.guid, Some(state));
        assert_eq!(
            script
                .eval::<u32>("return GameTooltipStatusBar:GetValue()")
                .unwrap(),
            20
        );
        assert!(script.take_errors().is_empty());
    }
}
