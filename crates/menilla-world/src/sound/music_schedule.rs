//! Pinned sound/zone.rs day/night bands and zone music restart/deadline law.
//! Copyright (c) 2026 Sam. SPDX-License-Identifier: MIT OR Apache-2.0.
use benilla_formats::ZoneMusicEntry;

pub fn phase(minute: u16) -> usize {
    usize::from(!(330..1260).contains(&minute))
}

// Original reseeded SRandom multiply-high draw, not a new random interval.
pub fn music_delay_ms(lo: u32, hi: u32) -> u32 {
    if hi <= lo {
        hi
    } else {
        lo + ((u64::from(hi - lo) * 0x16be_8aa9) >> 32) as u32
    }
}

#[derive(Default)]
pub struct Schedule {
    pub row: u32,
    pub next_at: Option<f64>,
}
impl Schedule {
    pub fn enter(&mut self, row: u32, now: f64) -> bool {
        if row == self.row {
            return false;
        }
        self.row = row;
        self.next_at = (row != 0).then_some(now);
        true
    }
    pub fn natural_end(
        &mut self,
        row: Option<&ZoneMusicEntry>,
        phase: usize,
        now: f64,
        no_delay: bool,
    ) {
        self.next_at = if self.row == 0 {
            None
        } else if no_delay {
            Some(now)
        } else {
            Some(
                now + row.map_or(6.0, |r| {
                    f64::from(music_delay_ms(r.silence_min[phase], r.silence_max[phase])) / 1000.0
                }),
            )
        };
    }
    pub fn lua_verb(&mut self, now: f64) {
        self.next_at = Some(now + 6.0);
    }
    pub fn due(&self, now: f64, slot_busy: bool) -> bool {
        !slot_busy && self.next_at.is_some_and(|t| now >= t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::AreaSoundCatalog;
    #[test]
    fn day_night_edges_and_original_reseeded_gap_are_exact() {
        assert_eq!(
            [
                phase(329),
                phase(330),
                phase(1259),
                phase(1260),
                phase(1770)
            ],
            [1, 0, 0, 1, 1]
        );
        assert_eq!(music_delay_ms(30_000, 60_000), 32_665);
        assert_eq!(music_delay_ms(180_000, 300_000), 190_661);
        assert_eq!(music_delay_ms(9000, 4000), 4000);
    }
    #[test]
    fn cold_entry_is_immediate_same_row_does_not_restart_and_eof_uses_current_phase() {
        let rows = AreaSoundCatalog::zone_music_for_tests(7, [180_000, 10_000], [300_000, 10_000]);
        let mut s = Schedule::default();
        assert!(s.enter(7, 2.0));
        assert!(s.due(2.0, false));
        s.next_at = None; // successful open consumes deadline
        assert!(!s.enter(7, 3.0)); // parent-inherited same zone does not cut music
        s.natural_end(rows.zone_music(7), 1, 42.0, false);
        assert_eq!(s.next_at, Some(52.0));
        assert!(!s.due(51.999, false));
        assert!(s.due(52.0, false));
        assert!(!s.due(52.0, true));
        s.natural_end(rows.zone_music(7), 1, 60., true);
        assert!(
            s.due(60., false),
            "Loop Music removes only the authored EOF gap"
        );
        s.lua_verb(60.);
        assert!(
            !s.due(60., false),
            "Loop Music does not remove the Lua six-second deadline"
        );
    }
    #[test]
    fn lua_rearms_even_cold_and_failed_or_held_open_does_not_spend_deadline() {
        let mut s = Schedule::default();
        s.lua_verb(10.0);
        assert_eq!(s.next_at, Some(16.0));
        assert!(!s.due(16.0, true));
        assert!(s.due(16.0, false));
        assert!(s.due(16.001, false)); // failed file leaves retry armed
        s.enter(7, 20.0);
        assert_eq!(s.next_at, Some(20.0));
        s.enter(0, 21.0);
        assert_eq!(s.next_at, None);
    }
}
