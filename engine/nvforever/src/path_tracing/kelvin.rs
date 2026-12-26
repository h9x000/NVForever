//! The colours of hot things: a flame, a filament and the sun give the light of a black body, whose colour
//! follows from its temperature alone (Planck's law [documented: any physics textbook]).
//!
//! The game's lamps carry a colour picked by hand. One that lies near the black body's line is taken as a
//! hot lamp of the temperature nearest to it; one that lies away from it is coloured light (neon, a painted
//! or coloured glass, a screen) and stays as it is ([`temperature`]).
//!
//! The eye and a camera take the light they are in for white, more or less. So a lamp's colour is given as
//! it looks to a camera balanced for [`BALANCE`] ([`seen`]): unbalanced, a filament of 2700 K is a deep
//! orange on every wall.
//!
//! The game's white is no temperature by itself: a plain white lamp is one that its author wanted white. It is
//! read as [`WHITE`], and no lamp is given as hotter than the balance ([`COLDEST`]): it would be blue.

use super::lights::luma;
use std::sync::LazyLock;

/// What a light shines from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Source {
    Flame,
    /// A lamp with a bulb. Two of a kind have to look alike, and the game's lights beside them are now white,
    /// now orange [observed: the lamps over the saloon's bar]: all are held to [`FILAMENT`].
    Bulb,
    Tube,
    /// No lamp was found for it.
    Unknown,
}

/// The temperature the camera takes for white under lamps [design, by eye] (tune `balance`).
pub(super) const BALANCE: f32 = 3200.0;
/// A flame: a candle, an oil lamp, a camp fire [documented: 1800 to 2000 K, photographers' tables; a little hotter by
/// eye, as it then has the colour of the game's own barrel fires, and red sand by a torch is still sand].
const FLAME: f32 = 2100.0;
/// A light bulb, dim to bright [documented: 2700 to 3000 K, the usual trade values].
const FILAMENT: (f32, f32) = (2700.0, 2900.0);
/// The coldest lamp, a dim filament.
const DIM: f32 = 2200.0;
/// The temperature that the game's white is read as [design]: with it the usual orange of its lamps
/// (255, 200, 130) is a filament's 2700 to 3000 K.
const WHITE: f32 = 4500.0;
/// How many times the balance's temperature the coldest light has: grey concrete under one a little above it is
/// violet [observed: Camp McCarran's terminal at 1.08].
const COLDEST: f32 = 0.97;
/// How far from the line, in CIE 1976 u'v', a colour is still a hot lamp's [design]. A tube's white lies up
/// to 0.02 off it.
const NEAR: f32 = 0.035;
/// A bulb's light painted yellow or yellow green may lie further off it: what is read as these temperatures, a
/// filament's, up to this far [design]. The light of Dead Money's wall lamps (224, 255, 117) is 0.045 off; the greens
/// of vaults and radiation pits are read as hotter or lie past 0.06 [observed: the lights of the game and its add-ons].
const PAINTED: (f32, f32, f32) = (2700.0, 3200.0, 0.055);

/// A colour read as less than this is a red light, not a lamp: the line itself ends in red. The deep orange
/// of the game's fires (255, 110, 20) is read as 1400 K, a red sign as 1000 to 1200 K.
const EMBER: f32 = 1300.0;
/// One read as less than this, by no flame, is coloured on purpose and stays so [observed: the lights of glowing
/// mushrooms and emergency lamps (255, 128, 0), Vault 21's (237, 121, 16), Zion's caves are read as 1400 to 1700 K; the
/// game's orange lamps, (255, 147, 0) to (255, 200, 130), as 1800 to 2800].
const TINTED: f32 = 1750.0;

const TABLE: (f32, f32, usize) = (1000.0, 12_000.0, 111);

/// The u'v' of those colours as the game's artists saw them, its white being [`WHITE`].
static READ: LazyLock<[[f32; 2]; TABLE.2]> = LazyLock::new(|| std::array::from_fn(|i| chroma(seen(TABLE.0 + 100.0 * i as f32, WHITE))));

/// Colours by temperature in steps of 100 K, linear, with luma 1.
static COLOURS: LazyLock<[[f32; 3]; TABLE.2]> = LazyLock::new(|| std::array::from_fn(|i| planck(TABLE.0 + 100.0 * i as f32)));

/// The colour of a black body of `kelvin` in CIE XYZ, its Y 1: Planck's law under the fits of the CIE 1931
/// observer by Wyman, Sloan and Shirley (JCGT 2013) [documented].
fn planck_xyz(kelvin: f32) -> [f64; 3] {
    let lobe = |l: f64, middle: f64, below: f64, above: f64| {
        let t = (l - middle) * if l < middle { below } else { above };
        (-0.5 * t * t).exp()
    };
    let mut xyz = [0.0f64; 3];
    for l in (380..=780).step_by(5).map(f64::from) {
        let power = (1e15 / l.powi(5)) / ((1.4388e7 / (l * f64::from(kelvin))).exp() - 1.0);
        xyz[0] += power * (1.056 * lobe(l, 599.8, 0.0264, 0.0323) + 0.362 * lobe(l, 442.0, 0.0624, 0.0374) - 0.065 * lobe(l, 501.1, 0.0490, 0.0382));
        xyz[1] += power * (0.821 * lobe(l, 568.8, 0.0213, 0.0247) + 0.286 * lobe(l, 530.9, 0.0613, 0.0322));
        xyz[2] += power * (1.217 * lobe(l, 437.0, 0.0845, 0.0278) + 0.681 * lobe(l, 459.0, 0.0385, 0.0725));
    }
    xyz.map(|v| v / xyz[1])
}

/// A colour of CIE XYZ in linear Rec. 709 with luma 1. One redder than the screen can show loses its negative blue.
fn on_screen([x, y, z]: [f64; 3]) -> [f32; 3] {
    whole([3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z].map(|v| v.max(0.0) as f32))
}

/// [`planck_xyz`] on the screen.
fn planck(kelvin: f32) -> [f32; 3] {
    on_screen(planck_xyz(kelvin))
}

/// The light of a flame, linear, luma 1: a black body's of [`FLAME`], seen by the game's own white ([`WHITE`]), under
/// which the game's barrel fires (255, 159, 64) have a flame's temperature. By the lamps' balance it was lemon yellow
/// [observed: the barrel fires]: that lifts the green against the red, and the blue, which the screen's colours
/// had lost before, stayed at nothing. So the white is changed as the eye's cones do it, before the colour is one of
/// the screen's: von Kries' rule with Bradford's matrix [documented: Lindbloom, "Chromatic Adaptation"].
static FIRE: LazyLock<[f32; 3]> = LazyLock::new(|| {
    let by = |m: [[f64; 3]; 3], v: [f64; 3]| m.map(|row| row[0] * v[0] + row[1] * v[1] + row[2] * v[2]);
    let cones = |xyz| by([[0.8951, 0.2664, -0.1614], [-0.7502, 1.7135, 0.0367], [0.0389, -0.0685, 1.0296]], xyz);
    let (light, white, screen) = (cones(planck_xyz(FLAME)), cones(planck_xyz(WHITE)), cones([0.9505, 1.0, 1.089]));
    let seen = std::array::from_fn(|i| light[i] * screen[i] / white[i]);
    on_screen(by([[0.9869929, -0.1470543, 0.1599627], [0.4323053, 0.5183603, 0.0492912], [-0.0085287, 0.0400428, 0.9684867]], seen))
});

/// `light` with luma 1.
fn whole(light: [f32; 3]) -> [f32; 3] {
    let l = luma(light).max(1e-9);
    light.map(|v| v / l)
}

/// The colour of a black body of `kelvin`, linear, with luma 1.
pub(super) fn black_body(kelvin: f32) -> [f32; 3] {
    let at = ((kelvin - TABLE.0) / 100.0).clamp(0.0, (TABLE.2 - 1) as f32);
    let (low, share) = (at as usize, at.fract());
    let (a, b) = (COLOURS[low], COLOURS[(low + 1).min(TABLE.2 - 1)]);
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * share)
}

/// The CIE 1976 u'v' of a linear colour.
fn chroma([r, g, b]: [f32; 3]) -> [f32; 2] {
    let (x, y, z) = (0.4124 * r + 0.3576 * g + 0.1805 * b, 0.2126 * r + 0.7152 * g + 0.0722 * b, 0.0193 * r + 0.1192 * g + 0.9505 * b);
    let d = (x + 15.0 * y + 3.0 * z).max(1e-9);
    [4.0 * x / d, 9.0 * y / d]
}

/// The temperature on the black body's line nearest to the game's `light`, and how far off the line that lies.
fn read(light: [f32; 3]) -> (f32, f32) {
    let [u, v] = chroma(light);
    let off = |i: usize| (READ[i][0] - u).hypot(READ[i][1] - v);
    let (nearest, off) = (0..TABLE.2).map(|i| (i, off(i))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or((0, f32::MAX));
    (TABLE.0 + 100.0 * nearest as f32, off)
}

/// How far the game's `light` lies off the black body's line, in u'v'.
pub(super) fn off_line(light: [f32; 3]) -> f32 {
    read(light).1
}

/// The temperature of the hot lamp whose light is nearest to the game's `light`, for a camera balanced for
/// `balance`; none for a coloured light.
fn temperature(light: [f32; 3], balance: f32) -> Option<f32> {
    let (read, off) = read(light);
    (read >= EMBER && off <= NEAR).then(|| read.min(COLDEST * balance).max(DIM))
}

/// Whether a bulb's `light` is a filament's, painted ([`PAINTED`]).
fn painted(light: [f32; 3]) -> bool {
    let (read, off) = read(light);
    (PAINTED.0..=PAINTED.1).contains(&read) && off <= PAINTED.2
}

/// The temperature of the game's `light` by what it shines from; none for a coloured light.
fn of(light: [f32; 3], source: Source, balance: f32) -> Option<f32> {
    match source {
        Source::Flame => Some(FLAME),
        _ if read(light).0 < TINTED => None,
        Source::Bulb => temperature(light, balance).or(painted(light).then_some(FILAMENT.0)).map(|k| k.clamp(FILAMENT.0, FILAMENT.1)),
        Source::Tube | Source::Unknown => temperature(light, balance),
    }
}

/// The colour of the lamp that shines from `source` with the game's `light`, to a camera balanced for `balance`,
/// linear, with luma 1; none for a coloured light.
pub(super) fn colour(light: [f32; 3], source: Source, balance: f32) -> Option<[f32; 3]> {
    if source == Source::Flame {
        return Some(*FIRE);
    }
    of(light, source, balance).map(|kelvin| seen(kelvin, balance))
}

/// The light of a black body of `kelvin` to a camera that takes one of `balance` for white, linear, luma 1.
pub(super) fn seen(kelvin: f32, balance: f32) -> [f32; 3] {
    let (light, white) = (black_body(kelvin), black_body(balance.max(2000.0)));
    whole(std::array::from_fn(|i| light[i] / white[i].max(1e-3)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn by_red(kelvin: f32) -> [f32; 2] {
        let [r, g, b] = black_body(kelvin);
        [g / r, b / r]
    }

    #[test]
    fn a_black_body_is_red_then_white_then_blue() {
        // The colours of an independent sum over the same law, rounded.
        for (kelvin, [g, b]) in [(1900.0, [0.243, 0.0]), (2700.0, [0.424, 0.1]), (4000.0, [0.661, 0.379]), (6500.0, [0.947, 0.994])] {
            let is = by_red(kelvin);
            assert!((is[0] - g).abs() < 0.01 && (is[1] - b).abs() < 0.01, "{kelvin}: {is:?}");
        }
        assert!(by_red(10_000.0)[1] > 1.2);
        for kelvin in [500.0, 1950.0, 6540.0, 40_000.0] {
            assert!((luma(black_body(kelvin)) - 1.0).abs() < 1e-3, "{kelvin}");
        }
    }

    #[test]
    fn a_hot_lamp_has_its_temperature_and_a_neon_sign_none() {
        for kelvin in [2300.0, 2700.0, 4000.0, 6000.0] {
            assert_eq!(temperature(seen(kelvin, WHITE).map(|v| v * 7.0), 6500.0), Some(kelvin));
        }
        assert_eq!(temperature(seen(1500.0, WHITE), 3200.0), Some(DIM), "a lamp is no ember");
        // (251, 149, 36) and (255, 110, 20) of the game's.
        for orange in [[0.965, 0.301, 0.018], [1.0, 0.156, 0.007]] {
            assert_eq!(temperature(orange, 3200.0), Some(DIM), "{orange:?}");
        }
        // (255, 200, 130) of the game's.
        let bulb = temperature([1.0, 0.578, 0.223], 3200.0).unwrap();
        assert!((2700.0..=3000.0).contains(&bulb), "{bulb}");
        for (neon, name) in [([1.0, 0.02, 0.05], "red"), ([0.05, 1.0, 0.1], "green"), ([0.1, 0.2, 1.0], "blue"), ([1.0, 0.1, 0.8], "pink")] {
            assert_eq!(temperature(neon, 3200.0), None, "{name}");
        }
    }

    #[test]
    fn bulbs_look_alike_whatever_light_stands_by_them() {
        let (white, orange, neon) = ([1.0; 3], [1.0, 0.45, 0.12], [0.05, 1.0, 0.1]);
        let [a, b] = [white, orange].map(|l| of(l, Source::Bulb, 3200.0).unwrap());
        assert!(a - b <= 200.0 && b >= 2700.0, "{a} {b}");
        assert!(of(white, Source::Tube, 3200.0).unwrap() > a);
        assert_eq!(of(neon, Source::Bulb, 3200.0), None, "a green bulb is green");
        // Of the game's: a wall lamp (224, 255, 117), then the greens of vaults and pits.
        let sconce = [0.745, 1.0, 0.178];
        assert!(of(sconce, Source::Bulb, 3200.0).is_some() && of(sconce, Source::Unknown, 3200.0).is_none());
        for green in [[0.262, 0.631, 0.27], [0.565, 0.965, 0.205], [0.619, 0.947, 0.019], [0.147, 0.413, 0.058]] {
            assert_eq!(of(green, Source::Bulb, 3200.0), None, "{green:?}");
        }
        assert_eq!(of(white, Source::Flame, 3200.0), Some(FLAME));
    }

    /// The light of glowing mushrooms in the Divide's caves was a lamp's pale yellow.
    #[test]
    fn a_deep_orange_light_keeps_its_colour_unless_a_flames() {
        let linear = |c: [u8; 3]| c.map(|v| ((v as f32 / 255.0 + 0.055) / 1.055).powf(2.4));
        for source in [Source::Bulb, Source::Tube, Source::Unknown] {
            for c in [[255, 128, 0], [237, 121, 16], [232, 99, 0], [255, 130, 36]] {
                assert_eq!(colour(linear(c), source, BALANCE), None, "{c:?} {source:?}");
            }
            for c in [[255, 147, 0], [251, 149, 36], [255, 200, 130], [215, 190, 115]] {
                assert!(colour(linear(c), source, BALANCE).is_some(), "{c:?} {source:?}");
            }
        }
        assert!(colour(linear([255, 128, 0]), Source::Flame, BALANCE).is_some());
    }

    #[test]
    fn the_camera_takes_its_own_balance_for_white() {
        // A white or bluish lamp of the game's is never a blue one.
        for lamp in [[1.0; 3], [0.7, 0.8, 1.0]] {
            let [r, _, b] = seen(temperature(lamp, 3200.0).unwrap(), 3200.0);
            assert!(b <= r && b > 0.85 * r, "{lamp:?}");
        }
        assert!(seen(3200.0, 3200.0).iter().all(|v| (v - 1.0).abs() < 1e-3));
        let (filament, flame) = (seen(2700.0, 3200.0), seen(FLAME, 3200.0));
        assert!(filament[0] > filament[1] && filament[1] > filament[2] && filament[2] > 0.3, "{filament:?}");
        assert!(flame[1] / flame[0] < filament[1] / filament[0]);
    }

    /// Barrel fires and torches lit their surroundings lemon yellow.
    #[test]
    fn a_fire_is_orange_whatever_the_camera_is_balanced_for() {
        // Near the game's own barrel fire (255, 159, 64), and not without any blue.
        for balance in [2000.0, BALANCE, 6500.0] {
            let [r, g, b] = colour([1.0; 3], Source::Flame, balance).unwrap();
            assert!((0.33..=0.40).contains(&(g / r)) && (0.03..=0.08).contains(&(b / r)), "{balance}: {} {}", g / r, b / r);
        }
        assert!((luma(*FIRE) - 1.0).abs() < 1e-3);
        assert_eq!(colour([1.0; 3], Source::Bulb, BALANCE), Some(seen(FILAMENT.1, BALANCE)), "bulbs as before");
        assert_eq!(colour([0.05, 1.0, 0.1], Source::Bulb, BALANCE), None);
    }
}
