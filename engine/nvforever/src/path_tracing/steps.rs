//! When the light changes at once: a lamp switched, the sun gone behind an hour skipped, a number of the
//! look moved. The light cache's cells then start over (`PT_FRAME_HURRY`, cache_resolve.wgsl), instead of
//! each finding out by its few samples [design].

use nvf_pathtrace::layout::{Info, Lamp};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

/// Frames a brightness keeps before it counts: a flicker never does, the cells follow that themselves.
const HOLDS: u32 = 8;
/// What a brightness may do in that time and still keep, and what it takes to be another one.
const SAME: f32 = 0.1;
const OTHER: f32 = 0.25;
/// Frames it must keep to be steady: what changes more often than twice before that blinks, as signs do, and
/// is left to the cells as a flicker is.
const STEADY: u32 = 600;

/// Changes [`tell`] was told of.
static TOLD: AtomicU32 = AtomicU32::new(0);

/// The light changed in a way the tables of lamps and sun do not show.
pub(crate) fn tell() {
    TOLD.fetch_add(1, Ordering::Relaxed);
}

pub(super) fn told() -> u32 {
    TOLD.load(Ordering::Relaxed)
}

/// One source's brightness.
struct Level {
    /// The one the cells know, and the one it goes to.
    known: f32,
    now: f32,
    /// Frames it has been that.
    held: u32,
    seen: u32,
    near: bool,
    /// How often it counted since it was last steady.
    counted: u32,
}

/// The sources' brightnesses from frame to frame, by the lamps' ids and [`REST`].
#[derive(Default)]
pub(super) struct Steps {
    levels: HashMap<u32, Level>,
    frame: u32,
}

/// The keys of what is no lamp, eight at most: no entity has them.
const REST: u32 = u32::MAX - 8;

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn differ(a: f32, b: f32, share: f32) -> bool {
    (a - b).abs() > share * a.max(b)
}

impl Steps {
    /// Whether the light is another one since the last time it was. `clouds`: how much of them there is, over 1.
    pub(super) fn step(&mut self, info: &Info, lamps: &[Lamp], glow_gain: f32, clouds: f32, eye: [f32; 3]) -> bool {
        self.frame = self.frame.wrapping_add(1);
        let (frame, first) = (self.frame, self.levels.is_empty());
        let rest = [luma(info.sun_light), luma(info.ambient) + luma(info.shelter), info.sky_scale, glow_gain, 1.0 + info.sun_to[0], 1.0 + info.sun_to[1], 1.0 + info.sun_to[2], clouds];
        let rest = rest.into_iter().zip(REST..).map(|(now, key)| (key, now, true));
        let lamps = lamps.iter().map(|l| {
            let away: f32 = l.position.iter().zip(eye).map(|(a, b)| (a - b).powi(2)).sum();
            // One that comes into the list far off is a place that loads, not a switch.
            (l.id, luma(l.light), away < (1.5 * l.range + 256.0).powi(2))
        });
        for (key, now, near) in rest.chain(lamps) {
            let level = self.levels.entry(key).or_insert(Level { known: if first { now } else { 0.0 }, now, held: 0, seen: frame, near, counted: 0 });
            if !near {
                (level.known, level.now, level.held) = (now, now, 0);
            } else if differ(level.now, now, SAME) {
                (level.now, level.held) = (now, 0);
            } else {
                level.held += 1;
            }
            (level.seen, level.near) = (frame, near);
        }
        let mut stepped = false;
        self.levels.retain(|_, level| {
            if level.seen != frame {
                if level.now != 0.0 {
                    (level.now, level.held) = (0.0, 0);
                }
                level.held += 1;
            }
            if level.held >= STEADY {
                level.counted = 0;
            }
            // Of a far one that is gone from the list nobody knows whether it went out.
            if level.near && level.held >= HOLDS && differ(level.known, level.now, OTHER) {
                level.known = level.now;
                stepped |= level.counted < 2;
                level.counted += 1;
            }
            level.seen == frame || (level.near && level.held < STEADY)
        });
        stepped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lamp(id: u32, x: f32, light: f32) -> Lamp {
        Lamp { position: [x, 0.0, 0.0], range: 500.0, light: [light; 3], radius: 1.0, direction: [0.0, -1.0, 0.0], cos_outer: -2.0, cos_inner: 0.0, flags: 0, id }
    }

    /// The frames of `frames` at which the light stepped.
    fn stepped(steps: &mut Steps, info: &Info, frames: u32, lamps: impl Fn(u32) -> Vec<Lamp>) -> Vec<u32> {
        (0..frames).filter(|i| steps.step(info, &lamps(*i), 1.0, 1.0, [0.0; 3])).collect()
    }

    #[test]
    fn a_switch_counts_once_and_soon() {
        let (mut steps, info) = (Steps::default(), Info::default());
        assert!(stepped(&mut steps, &info, 50, |_| vec![lamp(1, 0.0, 1.0), lamp(2, 9.0, 1.0)]).is_empty());
        let off = stepped(&mut steps, &info, 50, |_| vec![lamp(1, 0.0, 1.0)]);
        assert!(off.len() == 1 && off[0] <= HOLDS, "gone: {off:?}");
        let on = stepped(&mut steps, &info, 50, |_| vec![lamp(1, 0.0, 1.0), lamp(2, 9.0, 1.0)]);
        assert!(on.len() == 1 && on[0] <= HOLDS, "back: {on:?}");
    }

    #[test]
    fn a_flicker_a_flash_and_a_far_lamp_do_not_count() {
        let (mut steps, info) = (Steps::default(), Info::default());
        let flicker = |i: u32| lamp(1, 0.0, if (i / 3).is_multiple_of(2) { 1.0 } else { 0.3 });
        assert!(stepped(&mut steps, &info, 200, |i| vec![flicker(i)]).is_empty());
        assert!(stepped(&mut steps, &info, 4, |i| vec![flicker(i), lamp(5, 0.0, 9.0)]).is_empty());
        assert!(stepped(&mut steps, &info, 100, |i| vec![flicker(i), lamp(7, 5000.0, 9.0)]).is_empty());
        assert!(stepped(&mut steps, &info, 100, |i| vec![flicker(i)]).is_empty(), "the far one left the list");
    }

    #[test]
    fn a_sign_that_blinks_counts_twice_and_a_switch_after_a_rest_again() {
        let (mut steps, info) = (Steps::default(), Info::default());
        // Out of the list half of the time, or dark in it.
        for id in [1, 2] {
            let sign = |i: u32| if (i / 40).is_multiple_of(2) { vec![lamp(id, 0.0, 1.0)] } else if id == 1 { vec![] } else { vec![lamp(id, 0.0, 0.0)] };
            stepped(&mut steps, &info, 1, sign);
            assert!(stepped(&mut steps, &info, 4000, sign).len() <= 3, "sign {id}");
        }
        stepped(&mut steps, &info, 700, |_| vec![lamp(1, 0.0, 1.0)]);
        assert_eq!(stepped(&mut steps, &info, 50, |_| vec![]).len(), 1);
    }

    #[test]
    fn the_sun_and_the_ambient_count() {
        let (mut steps, day) = (Steps::default(), Info { sun_light: [5.0; 3], ambient: [0.1; 3], ..Info::default() });
        let evening = Info { sun_light: [2.0; 3], ..day };
        assert!(stepped(&mut steps, &day, 30, |_| vec![]).is_empty());
        assert_eq!(stepped(&mut steps, &evening, 30, |_| vec![]).len(), 1);
    }
}
