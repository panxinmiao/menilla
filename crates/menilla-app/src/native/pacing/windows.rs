//! Safe bounded CCD query. ABI/structs come from the locked windows-sys crate.
use std::{fmt, time::Duration};
use windows_sys::Win32::{
    Devices::Display::{
        GetDisplayConfigBufferSizes, QueryDisplayConfig, DISPLAYCONFIG_MODE_INFO,
        DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
        DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_RATIONAL,
        DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE, QDC_ONLY_ACTIVE_PATHS,
    },
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LUID},
};

// Official windows-sys 0.61.2 Graphics/Gdi DISPLAYCONFIG_PATH_ACTIVE = 1.
// Keep this private value rather than enabling the otherwise unused Gdi feature.
const PLAIN_ACTIVE: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RefreshRate {
    pub numerator: u32,
    pub denominator: u32,
}

impl RefreshRate {
    fn from_raw(raw: DISPLAYCONFIG_RATIONAL) -> Result<Self, RefreshError> {
        let value = Self {
            numerator: raw.Numerator,
            denominator: raw.Denominator,
        };
        value.period().ok_or(RefreshError::Topology(
            "zero or unrepresentable refresh rational",
        ))?;
        Ok(value)
    }

    pub fn period(self) -> Option<Duration> {
        if self.numerator == 0 || self.denominator == 0 {
            return None;
        }
        let numerator = u128::from(self.numerator);
        let ns = (1_000_000_000_u128 * u128::from(self.denominator) + numerator / 2) / numerator;
        let period = Duration::from_nanos(u64::try_from(ns).ok()?);
        (!period.is_zero()).then_some(period)
    }

    fn faster_than(self, other: Self) -> bool {
        u64::from(self.numerator) * u64::from(other.denominator)
            > u64::from(other.numerator) * u64::from(self.denominator)
    }

    fn equivalent(self, other: Self) -> bool {
        u64::from(self.numerator) * u64::from(other.denominator)
            == u64::from(other.numerator) * u64::from(self.denominator)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum RefreshError {
    Api(u32),
    Topology(&'static str),
    ChangingTopology,
}

impl fmt::Display for RefreshError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(code) => write!(f, "QueryDisplayConfig Win32 error {code}"),
            Self::Topology(reason) => f.write_str(reason),
            Self::ChangingTopology => {
                f.write_str("display topology changed during all query attempts")
            }
        }
    }
}

fn same_adapter(a: LUID, b: LUID) -> bool {
    a.LowPart == b.LowPart && a.HighPart == b.HighPart
}

fn fastest_active_rate(
    paths: &[DISPLAYCONFIG_PATH_INFO],
    modes: &[DISPLAYCONFIG_MODE_INFO],
) -> Result<RefreshRate, RefreshError> {
    let mut fastest: Option<RefreshRate> = None;
    for (index, path) in paths.iter().enumerate() {
        let source = path.sourceInfo;
        let target = path.targetInfo;
        if path.flags != PLAIN_ACTIVE || target.targetAvailable == 0 {
            return Err(RefreshError::Topology(
                "path is unavailable or has additional active flags",
            ));
        }
        // Only this bounded query snapshot is scanned. Clone/shared identities
        // are ambiguous even when each path's own rational/tag is valid.
        if paths[..index].iter().any(|previous| {
            (previous.sourceInfo.id == source.id
                && same_adapter(previous.sourceInfo.adapterId, source.adapterId))
                || (previous.targetInfo.id == target.id
                    && same_adapter(previous.targetInfo.adapterId, target.adapterId))
        }) {
            return Err(RefreshError::Topology(
                "duplicate source or target identity in active topology",
            ));
        }
        // SAFETY: flags are QDC_ONLY_ACTIVE_PATHS without VIRTUAL_MODE_AWARE;
        // these anonymous unions contain the full u32 modeInfoIdx, not bitfields.
        let source_index = unsafe { source.Anonymous.modeInfoIdx };
        let target_index = unsafe { target.Anonymous.modeInfoIdx };
        let source_mode = modes
            .get(source_index as usize)
            .ok_or(RefreshError::Topology("missing active source mode"))?;
        let target_mode = modes
            .get(target_index as usize)
            .ok_or(RefreshError::Topology("missing active target mode"))?;
        if source_mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
            || source_mode.id != source.id
            || !same_adapter(source_mode.adapterId, source.adapterId)
            || target_mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_TARGET
            || target_mode.id != target.id
            || !same_adapter(target_mode.adapterId, target.adapterId)
        {
            return Err(RefreshError::Topology(
                "source/target mode index identity mismatch",
            ));
        }
        // SAFETY: both tags/identities were checked before selecting union fields.
        let source_mode = unsafe { source_mode.Anonymous.sourceMode };
        let signal = unsafe { target_mode.Anonymous.targetMode.targetVideoSignalInfo };
        if source_mode.width == 0
            || source_mode.height == 0
            || signal.activeSize.cx == 0
            || signal.activeSize.cy == 0
            || signal.totalSize.cx < signal.activeSize.cx
            || signal.totalSize.cy < signal.activeSize.cy
        {
            return Err(RefreshError::Topology("invalid active mode extent"));
        }
        // Do not guess field/frame conversion for interlaced or unknown scanout,
        // or reinterpret divergent DRR/virtual refresh values as one safe cadence.
        if target.scanLineOrdering != DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
            || signal.scanLineOrdering != DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
        {
            return Err(RefreshError::Topology("non-progressive or unknown scanout"));
        }
        let rate = RefreshRate::from_raw(target.refreshRate)?;
        let signal_rate = RefreshRate::from_raw(signal.vSyncFreq)?;
        if !rate.equivalent(signal_rate) {
            return Err(RefreshError::Topology(
                "path and target-mode refresh rationals disagree",
            ));
        }
        if fastest.is_none_or(|previous| rate.faster_than(previous)) {
            fastest = Some(rate);
        }
    }
    fastest.ok_or(RefreshError::Topology("no active display path"))
}

/// Highest validated current active refresh, not supported/max monitor modes.
/// No display writes, timers, worker/cache, or periodic polling are performed.
pub(super) fn active_refresh_rate() -> Result<RefreshRate, RefreshError> {
    for _ in 0..3 {
        let (mut path_count, mut mode_count) = (0_u32, 0_u32);
        // SAFETY: valid initialized out-pointers; this API only reads topology.
        let status = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
        };
        if status != ERROR_SUCCESS {
            return Err(RefreshError::Api(status));
        }
        if path_count == 0 || path_count > 256 || mode_count == 0 || mode_count > 1024 {
            return Err(RefreshError::Topology("empty or excessive active topology"));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: initialized typed buffers have the capacities passed in counts;
        // active-only queries require a null currentTopologyId. No set API is used.
        let status = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        };
        if status == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if status != ERROR_SUCCESS {
            return Err(RefreshError::Api(status));
        }
        if path_count as usize > paths.len() || mode_count as usize > modes.len() {
            return Err(RefreshError::Topology(
                "query returned counts beyond supplied buffers",
            ));
        }
        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        return fastest_active_rate(&paths, &modes);
    }
    Err(RefreshError::ChangingTopology)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_fixture(
        n: u32,
        d: u32,
    ) -> (Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>) {
        let mut path = DISPLAYCONFIG_PATH_INFO::default();
        path.flags = PLAIN_ACTIVE;
        path.sourceInfo.id = 1;
        path.sourceInfo.adapterId.LowPart = 7;
        path.sourceInfo.Anonymous.modeInfoIdx = 1;
        path.targetInfo.id = 2;
        path.targetInfo.adapterId.LowPart = 7;
        path.targetInfo.Anonymous.modeInfoIdx = 0;
        path.targetInfo.targetAvailable = 1;
        path.targetInfo.refreshRate = DISPLAYCONFIG_RATIONAL {
            Numerator: n,
            Denominator: d,
        };
        path.targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        let mut target = DISPLAYCONFIG_MODE_INFO::default();
        target.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_TARGET;
        target.id = path.targetInfo.id;
        target.adapterId = path.targetInfo.adapterId;
        let mut signal =
            windows_sys::Win32::Devices::Display::DISPLAYCONFIG_VIDEO_SIGNAL_INFO::default();
        signal.vSyncFreq = path.targetInfo.refreshRate;
        signal.activeSize.cx = 2560;
        signal.activeSize.cy = 1440;
        signal.totalSize.cx = 2720;
        signal.totalSize.cy = 1481;
        signal.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        target.Anonymous.targetMode =
            windows_sys::Win32::Devices::Display::DISPLAYCONFIG_TARGET_MODE {
                targetVideoSignalInfo: signal,
            };
        let mut source = DISPLAYCONFIG_MODE_INFO::default();
        source.infoType = DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE;
        source.id = path.sourceInfo.id;
        source.adapterId = path.sourceInfo.adapterId;
        source.Anonymous.sourceMode =
            windows_sys::Win32::Devices::Display::DISPLAYCONFIG_SOURCE_MODE {
                width: 2560,
                height: 1440,
                ..Default::default()
            };
        (vec![path], vec![target, source])
    }

    #[test]
    fn exact_fraction_survives_and_the_fastest_active_path_wins() {
        let (mut paths, mut modes) = active_fixture(59_951, 1000);
        let rate = fastest_active_rate(&paths, &modes).unwrap();
        assert_eq!(
            rate,
            RefreshRate {
                numerator: 59_951,
                denominator: 1000
            }
        );
        assert_eq!(rate.period(), Some(Duration::from_nanos(16_680_289)));
        let (mut faster_paths, mut faster_modes) = active_fixture(144_000, 1000);
        faster_paths[0].sourceInfo.id = 3;
        faster_paths[0].sourceInfo.Anonymous.modeInfoIdx = 3;
        faster_paths[0].targetInfo.id = 4;
        faster_paths[0].targetInfo.Anonymous.modeInfoIdx = 2;
        faster_modes[0].id = 4;
        faster_modes[1].id = 3;
        paths.extend(faster_paths);
        modes.extend(faster_modes);
        assert_eq!(
            fastest_active_rate(&paths, &modes).unwrap(),
            RefreshRate {
                numerator: 144_000,
                denominator: 1000
            }
        );
    }

    #[test]
    fn every_active_path_requires_matching_source_and_target_identity() {
        let (mut paths, modes) = active_fixture(59_951, 1000);
        paths[0].sourceInfo.Anonymous.modeInfoIdx = 0;
        assert!(fastest_active_rate(&paths, &modes).is_err());
        paths[0].sourceInfo.Anonymous.modeInfoIdx = 1;
        paths[0].targetInfo.adapterId.LowPart = 8;
        assert!(fastest_active_rate(&paths, &modes).is_err());
        paths[0].targetInfo.adapterId.LowPart = 7;
        assert!(fastest_active_rate(&paths, &modes).is_ok());
    }

    #[test]
    fn extra_flags_and_repeated_active_identities_are_not_unambiguous_topologies() {
        let (paths, mut modes) = active_fixture(59_951, 1000);
        let first = paths[0];
        assert!(fastest_active_rate(&[first], &modes).is_ok());
        for extra_flag in [8, 16] {
            let mut flagged = first;
            flagged.flags |= extra_flag;
            assert!(fastest_active_rate(&[flagged], &modes).is_err());
        }

        // The second target has a valid independent target mode and rate, but
        // shares the source identity: each path alone is valid, combined is clone.
        let mut clone = first;
        clone.targetInfo.id = 4;
        clone.targetInfo.Anonymous.modeInfoIdx = 2;
        let mut second_target = modes[0];
        second_target.id = 4;
        modes.push(second_target);
        assert!(fastest_active_rate(&[clone], &modes).is_ok());
        assert!(fastest_active_rate(&[first, clone], &modes).is_err());

        // The inverse ambiguity also fails: distinct valid sources refer to the
        // same target identity. This is not a mismatched per-path mode fixture.
        let mut shared_target = first;
        shared_target.sourceInfo.id = 3;
        shared_target.sourceInfo.Anonymous.modeInfoIdx = 3;
        let mut second_source = modes[1];
        second_source.id = 3;
        modes.push(second_source);
        assert!(fastest_active_rate(&[shared_target], &modes).is_ok());
        assert!(fastest_active_rate(&[first, shared_target], &modes).is_err());
    }

    #[test]
    fn period_rejects_zero_after_nanosecond_rounding() {
        let sub_nanosecond = RefreshRate {
            numerator: u32::MAX,
            denominator: 1,
        };
        assert_eq!(sub_nanosecond.period(), None);
        assert!(RefreshRate::from_raw(DISPLAYCONFIG_RATIONAL {
            Numerator: sub_nanosecond.numerator,
            Denominator: sub_nanosecond.denominator,
        })
        .is_err());
        assert_eq!(
            RefreshRate {
                numerator: 1_000_000_000,
                denominator: 1
            }
            .period(),
            Some(Duration::from_nanos(1))
        );
    }

    #[test]
    fn zero_denominator_ambiguous_rates_and_interlace_do_not_guess_a_period() {
        let (mut paths, mut modes) = active_fixture(59_951, 1000);
        paths[0].targetInfo.refreshRate.Denominator = 0;
        assert!(fastest_active_rate(&paths, &modes).is_err());
        paths[0].targetInfo.refreshRate.Denominator = 1000;
        paths[0].targetInfo.refreshRate.Numerator = 60_000;
        assert!(fastest_active_rate(&paths, &modes).is_err());
        paths[0].targetInfo.refreshRate.Numerator = 59_951;
        paths[0].targetInfo.scanLineOrdering = 2;
        assert!(fastest_active_rate(&paths, &modes).is_err());
        paths[0].targetInfo.scanLineOrdering = DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE;
        // Invalid extent is checked only after matching the typed target tag.
        let mut target = unsafe { modes[0].Anonymous.targetMode };
        target.targetVideoSignalInfo.activeSize.cy = 0;
        modes[0].Anonymous.targetMode = target;
        assert!(fastest_active_rate(&paths, &modes).is_err());
    }
}
