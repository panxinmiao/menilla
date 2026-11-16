//! H11 hardware VSync by default; opt-in upstream CPU release pacing.
//! This is not display timing.
use myth::{wgpu, Renderer};
use std::time::{Duration, Instant};
use winit::window::Window;

#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
fn precise_period(
    choice: PresentChoice,
    rate: Option<windows::RefreshRate>,
) -> (PresentChoice, Duration) {
    if !choice.paced {
        return (choice, Duration::ZERO);
    }
    if let Some(period) = rate.and_then(windows::RefreshRate::period) {
        (choice, period)
    } else {
        // The original H11 hardware policy is safer than an integer/guessed cap.
        (
            PresentChoice {
                mode: wgpu::PresentMode::AutoVsync,
                paced: false,
            },
            Duration::ZERO,
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PresentChoice {
    mode: wgpu::PresentMode,
    paced: bool,
}

fn present_choice(
    vsync: bool,
    adapter: Option<(u32, wgpu::Backend)>,
    windows: bool,
    present_env: Option<&str>,
) -> PresentChoice {
    let explicit_fifo = present_env.is_some_and(|value| value.trim().eq_ignore_ascii_case("fifo"));
    let software_requested =
        present_env.is_some_and(|value| value.trim().eq_ignore_ascii_case("upstream-paced"));
    let paced =
        vsync && software_requested && windows && adapter == Some((0x10DE, wgpu::Backend::Vulkan));
    PresentChoice {
        mode: if paced || !vsync {
            wgpu::PresentMode::AutoNoVsync
        } else if explicit_fifo {
            wgpu::PresentMode::Fifo
        } else {
            wgpu::PresentMode::AutoVsync
        },
        paced,
    }
}

#[cfg(any(not(target_os = "windows"), test))]
fn refresh_period(rates: impl IntoIterator<Item = Option<u32>>) -> Duration {
    let mhz = rates
        .into_iter()
        .flatten()
        .filter(|&rate| rate > 0)
        .max()
        .unwrap_or(60_000);
    Duration::from_secs_f64(1000.0 / f64::from(mhz))
}

#[derive(Default)]
pub(super) struct PaceSample {
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub requested: Duration,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub waited: Duration,
    #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
    pub overshoot: Duration,
}

#[derive(Default)]
pub(super) struct NativePacing {
    present_env: Option<String>,
    force_no_vsync: bool,
    configuration: Option<(bool, Option<(u32, wgpu::Backend)>)>,
    refresh_dirty: bool,
    #[cfg(feature = "test-support")]
    precise_refresh_diagnostics: Option<serde_json::Value>,
    choice: Option<PresentChoice>,
    period: Duration,
    last_release: Option<Instant>,
    last_frame: Option<u64>,
}

impl NativePacing {
    pub fn from_process() -> Self {
        Self {
            present_env: std::env::var("WOW_PRESENT").ok(),
            force_no_vsync: std::env::var("WOW_NOVSYNC").as_deref() == Ok("1"),
            ..Self::default()
        }
    }

    /// Discard the deadline while preserving the once-per-engine-frame guard.
    pub fn reset(&mut self) {
        self.last_release = None;
    }

    pub fn invalidate(&mut self) {
        self.refresh_dirty = true;
        self.reset();
    }

    pub fn configure(&mut self, renderer: &mut Renderer, _window: &Window) {
        let adapter = renderer
            .wgpu_ctx()
            .and_then(|ctx| ctx.adapter_info().map(|info| (info.vendor, info.backend)));
        let vsync = renderer.settings().vsync && !self.force_no_vsync;
        let configuration = (vsync, adapter);
        if self.configuration == Some(configuration) && !self.refresh_dirty {
            return;
        }
        // Use the renderer's applied logical value. Staged session CVars and
        // RestartGx are owned separately; diagnostic --vsync remains authoritative.
        let choice = present_choice(
            vsync,
            adapter,
            cfg!(target_os = "windows"),
            self.present_env.as_deref(),
        );
        #[cfg(feature = "test-support")]
        {
            self.precise_refresh_diagnostics = None;
        }
        #[cfg(target_os = "windows")]
        let (choice, period) = if choice.paced {
            // Only the Win/NVIDIA/Vulkan software-paced candidate needs CCD.
            // configure's existing key/dirty gate prevents queries on stable frames.
            let refresh = windows::active_refresh_rate();
            #[cfg(feature = "test-support")]
            {
                self.precise_refresh_diagnostics = Some(match refresh {
                    Ok(rate) => serde_json::json!({"source":"QueryDisplayConfig",
                        "numerator":rate.numerator,"denominator":rate.denominator}),
                    Err(error) => {
                        serde_json::json!({"source":"QueryDisplayConfig", "error":error.to_string()})
                    }
                });
            }
            if let Err(error) = refresh {
                log::warn!(
                    "Precise active refresh unavailable: {error}; retaining hardware AutoVsync"
                );
            }
            precise_period(choice, refresh.ok())
        } else {
            (choice, Duration::ZERO)
        };
        #[cfg(not(target_os = "windows"))]
        let period = if self.refresh_dirty || self.choice.is_none() {
            refresh_period(
                _window
                    .available_monitors()
                    .map(|m| m.refresh_rate_millihertz()),
            )
        } else {
            self.period
        };
        if self.choice != Some(choice) || self.period != period {
            self.reset();
            self.choice = Some(choice);
            self.period = period;
        }
        self.configuration = Some(configuration);
        self.refresh_dirty = false;
        // Store the actual mode in the context, so resize/recovery cannot restore
        // AutoVsync while CPU pacing is active. Repeated equal calls do not configure.
        renderer.set_surface_present_mode_override(Some(choice.mode));
    }

    #[cfg(feature = "test-support")]
    pub fn diagnostics(&self) -> serde_json::Value {
        serde_json::json!({
            "configured_mode":self.choice.map(|choice| format!("{:?}", choice.mode)),
            "cpu_paced":self.choice.is_some_and(|choice| choice.paced),
            "period_ns":self.period.as_nanos(),
            "precise_active_refresh":self.precise_refresh_diagnostics,
            "semantics":"CPU release period; Present happens before the tail wait; not physical display timing"
        })
    }

    fn frame_wait(&mut self, frame: u64, now: Instant) -> Option<Duration> {
        if self.last_frame == Some(frame) {
            return None;
        }
        self.last_frame = Some(frame);
        if !self.choice.is_some_and(|choice| choice.paced) {
            self.reset();
            return None;
        }
        Some(self.last_release.map_or(Duration::ZERO, |last| {
            self.period
                .saturating_sub(now.saturating_duration_since(last))
        }))
    }

    pub fn pace(&mut self, frame: u64) -> PaceSample {
        let now = Instant::now();
        let Some(wait) = self.frame_wait(frame, now) else {
            return PaceSample::default();
        };
        // Match upstream: initial frame does not wait; overruns do not catch up.
        let deadline = Instant::now() + wait;
        if !wait.is_zero() {
            const SPIN: Duration = Duration::from_millis(1);
            if wait > SPIN {
                std::thread::sleep(wait - SPIN);
            }
            while Instant::now() < deadline {
                std::hint::spin_loop();
            }
        }
        let release = Instant::now();
        self.last_release = Some(release);
        PaceSample {
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            requested: wait,
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            waited: if wait.is_zero() {
                Duration::ZERO
            } else {
                release.duration_since(now)
            },
            #[cfg(any(feature = "test-support", feature = "rdg-profile"))]
            overshoot: if wait.is_zero() {
                Duration::ZERO
            } else {
                release.saturating_duration_since(deadline)
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_vsync_is_default_and_fifo_is_explicit() {
        let nv_vk = Some((0x10DE, wgpu::Backend::Vulkan));
        for env in [
            None,
            Some(""),
            Some("unknown"),
            Some("upstream"),
            Some("paced"),
        ] {
            assert_eq!(
                present_choice(true, nv_vk, true, env),
                PresentChoice {
                    mode: wgpu::PresentMode::AutoVsync,
                    paced: false,
                }
            );
        }
        assert_eq!(
            present_choice(true, nv_vk, true, Some(" FiFo ")),
            PresentChoice {
                mode: wgpu::PresentMode::Fifo,
                paced: false,
            }
        );
        assert_eq!(
            present_choice(true, None, false, Some("fifo")),
            PresentChoice {
                mode: wgpu::PresentMode::Fifo,
                paced: false,
            }
        );
    }

    #[test]
    fn upstream_pacing_requires_explicit_policy_and_the_exact_adapter() {
        let nv_vk = Some((0x10DE, wgpu::Backend::Vulkan));
        assert_eq!(
            present_choice(true, nv_vk, true, Some(" Upstream-Paced ")),
            PresentChoice {
                mode: wgpu::PresentMode::AutoNoVsync,
                paced: true,
            }
        );
        for (adapter, windows) in [
            (Some((0x10DE, wgpu::Backend::Dx12)), true),
            (Some((0x1002, wgpu::Backend::Vulkan)), true),
            (nv_vk, false),
            (None, true),
        ] {
            assert_eq!(
                present_choice(true, adapter, windows, Some("upstream-paced")),
                PresentChoice {
                    mode: wgpu::PresentMode::AutoVsync,
                    paced: false,
                }
            );
        }
        // WOW_NOVSYNC is folded into this effective logical flag by configure;
        // it and logical off take precedence over every explicit present policy.
        for env in [None, Some("fifo"), Some("upstream-paced"), Some("unknown")] {
            assert_eq!(
                present_choice(false, nv_vk, true, env),
                PresentChoice {
                    mode: wgpu::PresentMode::AutoNoVsync,
                    paced: false,
                }
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn unknown_precise_rate_uses_hardware_vsync_without_overriding_off_or_fifo() {
        let paced = present_choice(
            true,
            Some((0x10DE, wgpu::Backend::Vulkan)),
            true,
            Some("upstream-paced"),
        );
        assert!(
            paced.paced,
            "this fixture must exercise the software-paced fallback"
        );
        assert_eq!(
            precise_period(paced, None),
            (
                PresentChoice {
                    mode: wgpu::PresentMode::AutoVsync,
                    paced: false
                },
                Duration::ZERO
            )
        );
        assert_eq!(
            precise_period(
                paced,
                Some(windows::RefreshRate {
                    numerator: 59_951,
                    denominator: 1000
                })
            ),
            (paced, Duration::from_nanos(16_680_289))
        );
        assert_eq!(
            precise_period(
                paced,
                Some(windows::RefreshRate {
                    numerator: u32::MAX,
                    denominator: 1
                })
            ),
            (
                PresentChoice {
                    mode: wgpu::PresentMode::AutoVsync,
                    paced: false
                },
                Duration::ZERO
            )
        );
        for (vsync, env) in [(false, None), (true, Some("fifo"))] {
            let unpaced = present_choice(vsync, Some((0x10DE, wgpu::Backend::Vulkan)), true, env);
            assert_eq!(precise_period(unpaced, None), (unpaced, Duration::ZERO));
        }
    }

    #[test]
    fn refresh_uses_the_fastest_reported_monitor_and_sixty_hz_fallback() {
        assert_eq!(
            refresh_period([None, Some(0)]),
            Duration::from_secs_f64(1.0 / 60.0)
        );
        assert_eq!(
            refresh_period([Some(60_000), Some(144_000), None]),
            Duration::from_secs_f64(1.0 / 144.0)
        );
    }

    #[test]
    fn initial_duplicate_late_and_reset_frames_do_not_wait_for_stale_deadlines() {
        let period = Duration::from_millis(10);
        let now = Instant::now();
        let mut pacing = NativePacing {
            choice: Some(PresentChoice {
                mode: wgpu::PresentMode::AutoNoVsync,
                paced: true,
            }),
            period,
            ..NativePacing::default()
        };
        assert_eq!(pacing.frame_wait(1, now), Some(Duration::ZERO));
        pacing.last_release = Some(now);
        assert_eq!(
            pacing.frame_wait(1, now),
            None,
            "same surface frame cannot pace twice"
        );
        assert_eq!(
            pacing.frame_wait(2, now + Duration::from_millis(3)),
            Some(Duration::from_millis(7))
        );
        let actual_late_release = now + Duration::from_millis(28);
        assert_eq!(
            pacing.frame_wait(3, actual_late_release),
            Some(Duration::ZERO)
        );
        pacing.last_release = Some(actual_late_release);
        assert_eq!(
            pacing.frame_wait(4, actual_late_release + Duration::from_millis(3)),
            Some(Duration::from_millis(7))
        );
        pacing.reset();
        assert_eq!(
            pacing.frame_wait(4, actual_late_release),
            None,
            "reset preserves the frame guard"
        );
        assert_eq!(
            pacing.frame_wait(5, actual_late_release),
            Some(Duration::ZERO)
        );
        pacing.choice.as_mut().unwrap().paced = false;
        assert_eq!(pacing.frame_wait(6, actual_late_release), None);
        assert_eq!(pacing.last_release, None);
    }
}
