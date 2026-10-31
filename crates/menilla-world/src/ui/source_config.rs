//! Read-only source CVar facts and UiScreen coordinates, pinned benilla 03b99f4
//! ui_script/{mod,extract/input}.rs. Copyright (c) 2026 Sam.
//! SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_ui::script::UiScript;
use myth::math::Vec2;

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct SourceUiConfig {
    pub scale: f32,
    pub widescreen: bool,
}
impl SourceUiConfig {
    /// Snapshot only: other source consumers retain their CVar write queues.
    pub fn read(script: &UiScript) -> Self {
        Self {
            scale: script
                .cvar("uiScale")
                .map(|v| benilla_ui::script::record_float(&v))
                .unwrap_or(1.)
                .clamp(0.5, 1.5),
            widescreen: script.cvar_int("widescreen").is_none_or(|v| v != 0),
        }
    }
}

/// Source UI space before the final horizontal stretch across the physical window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScreen {
    pub size: Vec2,
    pub stretch: f32,
    pub aspect: f32,
}
impl UiScreen {
    pub fn of(window: Vec2, widescreen: bool) -> Self {
        if window.x <= 0. || window.y <= 0. {
            return Self {
                size: window,
                stretch: 1.,
                aspect: 4. / 3.,
            };
        }
        if widescreen {
            Self {
                size: window,
                stretch: 1.,
                aspect: window.x / window.y,
            }
        } else {
            let size = Vec2::new(window.y * (4. / 3.), window.y);
            Self {
                size,
                stretch: window.x / size.x,
                aspect: 4. / 3.,
            }
        }
    }
    pub fn point(self, pixel: Vec2) -> Vec2 {
        Vec2::new(pixel.x / self.stretch, pixel.y)
    }
    pub fn window_point(self, point: Vec2) -> Vec2 {
        Vec2::new(point.x * self.stretch, point.y)
    }
}

/// Fixed source manifest::on_screen_resized: preserve stock OnLoad arithmetic
/// when the backend relayouts a resizable window instead of reloading the VM.
pub(super) fn on_screen_resized(script: &UiScript) -> anyhow::Result<()> {
    script
        .run(
            r#"
if UIParent_ManageFramePositions then UIParent_ManageFramePositions() end
local rootScale = UIParent and UIParent:GetEffectiveScale() or 1
if BlackoutWorld then
    local width = GetScreenWidth() * rootScale
    local height = GetScreenHeight() * rootScale
    if ( width / height < 4 / 3 ) then
        width = width * 1.25
        height = height * 1.25
    end
    BlackoutWorld:SetWidth( width )
    BlackoutWorld:SetHeight( height )
end
if UpperBlackBar and LowerBlackBar then
    local width = GetScreenWidth() * rootScale
    local height = GetScreenHeight() * rootScale
    local barWidth, blackBarHeight = 1024, 128
    if ( width / height > 4 / 3 ) then
        local desiredHeight = width / 2
        if ( desiredHeight > height ) then desiredHeight = height end
        barWidth = width
        blackBarHeight = ( height - desiredHeight ) / 2
    end
    UpperBlackBar:SetHeight( blackBarHeight )
    UpperBlackBar:SetWidth( barWidth )
    LowerBlackBar:SetHeight( blackBarHeight )
    LowerBlackBar:SetWidth( barWidth )
end
"#,
        )
        .map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wide_window_uses_source_four_thirds_before_draw_and_input_stretch() {
        let source = UiScreen::of(Vec2::new(1920., 1080.), false);
        assert_eq!(source.size, Vec2::new(1440., 1080.));
        let at = Vec2::new(1440., 540.);
        assert_eq!(source.window_point(at), Vec2::new(1920., 540.));
        assert_eq!(source.point(Vec2::new(1920., 540.)), at);
        assert_eq!(
            UiScreen::of(Vec2::new(1920., 1080.), true).size,
            Vec2::new(1920., 1080.)
        );
    }
    #[test]
    fn lua_scale_and_aspect_writes_remain_available_to_other_consumers() {
        let mut script = UiScript::new().unwrap();
        script.register_cvars([("uiScale", "1"), ("widescreen", "1")]);
        script
            .run("SetCVar('uiScale', 0.8); SetCVar('widescreen', 0)")
            .unwrap();
        let config = SourceUiConfig::read(&script);
        assert_eq!(config.scale, 0.8);
        assert!(!config.widescreen);
        let writes = script.take_cvar_changes();
        assert_eq!(
            writes,
            vec![
                ("uiScale".into(), "0.8".into()),
                ("widescreen".into(), "0".into())
            ]
        );
    }
}
