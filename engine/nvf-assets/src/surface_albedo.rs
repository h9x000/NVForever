//! The path tracer's correction of a texture's colour, worked out from what the surface is made of
//! ([`crate::surface_class`]) and from the texture itself, whoever painted it: the files are not
//! touched, and a run without path tracing works none of this out.
//!
//! The game's pictures are darker than the things they show, as its lights and its ambient were
//! added on top: rock, soil and concrete have a mean of 0.05 to 0.14 [observed: the audit's survey
//! of the archives], real ones 0.15 to 0.35. Light that bounces off them dies at once. Their shade is
//! painted in as well, which traced light darkens a second time.
//!
//! The mean goes about half way, in the logarithm, to the nearer end of its material's [`Range`];
//! within it nothing changes, so a texture painted to scale stays as it is. Half, because a class is a
//! guess and a painted difference (a burnt wall, a wet floor) is meant.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use bevy::math::{Vec3, Vec4};

use crate::surface_class::{classify, pack, words, Class, Role};
use crate::texture::TexelStats;

/// The least and the most of each part [design].
const FACTOR: (f32, f32) = (0.6, 1.6);
const LEAST_SATURATION: f32 = 0.7;
const LEAST_CONTRAST: f32 = 0.8;
/// The most a picture's factor may be: 1.6, and up to 2.5 for one so dark that it only shows as a hole
/// where no lamp reaches: from a mean of 0.06 down to 0.03 [design: the owner's crushed shadows].
fn most_factor(mean: f32) -> f32 {
    let dark = ((0.06 - mean) / 0.03).clamp(0.0, 1.0);
    FACTOR.1 + (2.5 - FACTOR.1) * dark
}
/// How far a mean goes to its range.
const PULL: f32 = 0.5;
/// The spread of the luminance, over its mean, above which a picture counts as having its shade
/// painted in [design].
const PAINTED_SHADE: f32 = 0.45;

/// How a real material reflects: the mean luminance's ends (linear), the most saturation ((largest -
/// smallest) / largest channel, linear), a known colour and how much its cracks are deepened.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Range {
    low: f32,
    high: f32,
    saturation: f32,
    hue: Option<Hue>,
    /// The contrast below the picture's mean, 1 as painted. A normal map shades a crack only by its slopes:
    /// no light is lost in its depth, and in full sun it is gone.
    cracks: f32,
}

/// The colour a material has, of a mean of 1, and how far and at most how much a channel goes to it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Hue {
    colour: Vec3,
    pull: f32,
    most: f32,
}

impl Hue {
    /// The factor of each channel that takes `colour`, of a mean of 1, towards this one and leaves its
    /// luminance.
    fn shift(&self, colour: Vec3, share: f32) -> Vec3 {
        let shift = (self.colour / colour.max(Vec3::splat(1e-3))).powf(self.pull * share).clamp(Vec3::splat(1.0 - self.most), Vec3::splat(1.0 + self.most));
        shift / luminance(colour * shift).max(1e-4)
    }
}

/// The daylight colour of dusty concrete and plaster, a little warm [design].
const GREY: Hue = Hue { colour: Vec3::new(1.04, 1.0, 0.90), pull: 0.25, most: 0.06 };
/// The brown of weathered desert rock [design]. The game's pictures of it are nearly grey, as its yellow
/// light did the rest; under a white sun they are pale.
const BROWN: Hue = Hue { colour: Vec3::new(1.17, 0.98, 0.70), pull: 0.60, most: 0.15 };
/// Dry desert soil, a very pale brown (Munsell 10YR 7/3) [design]. The landscape's pictures are nearly
/// grey, as the game's yellow light did the rest; under a white sun they look like ash.
const SOIL: Hue = Hue { colour: Vec3::new(1.28, 0.96, 0.60), pull: 0.60, most: 0.15 };

/// Words of a mineral's path and their range, the first that fits. [documented] figures: "Materials -
/// Light Reflecting Factors", engineeringtoolbox.com (rough concrete 20 to 30 %, light plaster 40 to
/// 45, dark 15 to 25, red brick 10 to 15, dry sand 38 to 42, dry soil 22 to 34, dark wet soil 7 to 14,
/// sandstone 20 to 40, granite 20 to 25), PVsyst's albedo table as Sandia's PV Performance Modeling
/// Collaborative gives it (dry asphalt 9 to 15 %, concrete 25 to 35) and Wikipedia, "Albedo" (fresh
/// asphalt 4 %, worn 12, desert sand 40). The ends are widened for dirt and mixed pictures [design].
const MINERALS: &[(&[&str], Range)] = &[
    (&["asphalt", "road", "tarmac", "rooftop", "rooftile"], Range { low: 0.06, high: 0.15, saturation: 0.20, hue: Some(GREY), cracks: 1.0 }),
    (&["concrete", "cement", "sidewalk", "pavement", "cinder"], Range { low: 0.20, high: 0.35, saturation: 0.25, hue: Some(GREY), cracks: 1.0 }),
    (&["brick", "adobe"], Range { low: 0.10, high: 0.30, saturation: 0.80, hue: None, cracks: 1.0 }),
    (&["plaster", "stucco", "drywall", "wall", "ceiling"], Range { low: 0.20, high: 0.60, saturation: 0.45, hue: None, cracks: 1.0 }),
    (&["sand"], Range { low: 0.30, high: 0.45, saturation: 0.60, hue: None, cracks: 1.0 }),
    (&["mud", "muck", "cave"], Range { low: 0.08, high: 0.30, saturation: 0.60, hue: None, cracks: 1.0 }),
    (&["dirt", "ground"], Range { low: 0.17, high: 0.34, saturation: 0.60, hue: None, cracks: 1.0 }),
    (&["snow", "frost"], Range { low: 0.0, high: 1.0, saturation: 1.0, hue: None, cracks: 1.0 }),
    // Rock under the dark skin that deserts give it, lighter where it is broken, red in Zion [design].
    (&["rock", "cliff", "boulder", "canyon"], Range { low: 0.07, high: 0.40, saturation: 0.90, hue: Some(BROWN), cracks: 1.6 }),
];
/// Stone and what is not told apart.
const STONE: Range = Range { low: 0.15, high: 0.40, saturation: 0.65, hue: None, cracks: 1.0 };

/// Pictures of something, not surfaces: their colours are what they say.
const PICTURES: &[&str] = &[
    "sign", "poster", "billboard", "label", "logo", "painting", "picture", "photo", "graffiti", "neon", "screen", "banner", "flag", "letter", "number", "text", "menu", "map",
    "magazine", "book", "decal", "blood", "stain", "light", "lamp", "bulb", "sky", "water",
];

/// Whether the texture at `path` shows something rather than being a surface.
pub(crate) fn is_picture(path: &str) -> bool {
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let file = path.rsplit('\\').next().unwrap_or(&path);
    PICTURES.iter().any(|word| file.contains(word) && !(*word == "sign" && file.contains("design")) && !(*word == "light" && file.contains("lightwood")))
}

fn range(path: &str, class: Class) -> Option<Range> {
    if is_picture(path) {
        return None;
    }
    let path = path.to_ascii_lowercase().replace('/', "\\");
    let file = path.rsplit('\\').next().unwrap_or(&path);
    // A road sign for falling rock is no rock; the boards the signs hang on are wood.
    if path.split('\\').rev().skip(1).any(|folder| folder.starts_with("sign")) && !file.contains("wood") {
        return None;
    }
    let own = |low, high, saturation| Some(Range { low, high, saturation, hue: None, cracks: 1.0 });
    match class {
        Class::Mineral => {
            let file = words(file);
            Some(MINERALS.iter().find(|(words, _)| words.iter().any(|word| file.contains(word))).map_or(STONE, |(_, range)| *range))
        }
        // The same page: oak 25 to 35 %, rough plywood 25 to 40, marble 30 to 70, forest 7 to 14,
        // crops 15 to 24; weathered and stained wood is darker [design].
        Class::Wood => own(0.10, 0.35, 0.70),
        Class::VarnishedWood => own(0.08, 0.35, 0.80),
        Class::Tile => own(0.15, 0.65, 0.60),
        Class::Foliage | Class::Brush => own(0.06, 0.24, 0.80),
        // Cloth, hide and rubber come in every shade: only what is darker than any goes up [design].
        Class::Cloth => own(0.04, 0.60, 1.0),
        Class::Leather => own(0.03, 0.40, 1.0),
        Class::Rubber => own(0.025, 0.12, 1.0),
        // Dirty paint, or a sheet with wood and plaster on it.
        Class::Coated => own(0.08, 0.60, 1.0),
        // Metals have their own gain; glass, plastic, paint, paper, people and the unknown keep theirs.
        _ => None,
    }
}

/// How much of the correction acts (0 to 1), of the run. Held as the bits of what is left out, so that
/// it is whole until told otherwise.
static LEFT_OUT: AtomicU32 = AtomicU32::new(0);

/// Sets the share of the correction that acts (0: none, 1: as designed), before materials are made.
pub fn set_share(share: f32) {
    LEFT_OUT.store((1.0 - share.clamp(0.0, 1.0)).to_bits(), Ordering::Relaxed);
}

fn share() -> f32 {
    1.0 - f32::from_bits(LEFT_OUT.load(Ordering::Relaxed))
}

/// The factor of all of the landscape's colours, near and far, of the run ([`set_ground`]).
static GROUND: OnceLock<Vec3> = OnceLock::new();

/// Works the landscape's factor out from its textures (`paths`, `stats` their texels): the middle one of
/// what each would have as a surface of its own (a mean follows the few black heaps of rubble and makes
/// the pale soils paler), and the way of their middle colour to [`SOIL`]. One for all, as up to seven of them are
/// mixed at a point and other mixes lie across every cell's edge and in the distance: a factor each
/// would draw those edges. Once in a run, before anything is drawn.
pub fn set_ground(paths: &[String], stats: impl Fn(&str) -> Option<TexelStats>) -> Vec3 {
    *GROUND.get_or_init(|| ground_of(paths, stats, share()))
}

fn ground_of(paths: &[String], stats: impl Fn(&str) -> Option<TexelStats>, share: f32) -> Vec3 {
    let (factors, colours): (Vec<f32>, Vec<Vec3>) = paths
        .iter()
        .filter_map(|path| {
            let texels = stats(path).filter(|texels| texels.luminance > 0.002)?;
            let range = range(path, classify(path, Role::Thing, Some(Class::Mineral)))?;
            Some((factor(texels.luminance, range, share), texels.colour / texels.luminance))
        })
        .unzip();
    if factors.is_empty() {
        return Vec3::ONE;
    }
    let colour = Vec3::from_array([0, 1, 2].map(|i| middle(colours.iter().map(|c| c[i]).collect())));
    SOIL.shift(colour, share) * middle(factors)
}

fn middle(mut of: Vec<f32>) -> f32 {
    of.sort_by(f32::total_cmp);
    (of[(of.len() - 1) / 2] + of[of.len() / 2]) / 2.0
}

/// The landscape's factor: 1 in a run without path tracing.
pub fn ground() -> Vec3 {
    GROUND.get().copied().unwrap_or(Vec3::ONE)
}

fn factor(mean: f32, range: Range, share: f32) -> f32 {
    if mean <= 0.002 {
        return 1.0;
    }
    (mean.clamp(range.low, range.high) / mean).powf(PULL * share).clamp(FACTOR.0, most_factor(mean))
}

/// The run's correction of the texture at `path` for a surface of `class`, as the shaders read it
/// (`pt_albedo`): the factor of each channel, then the mean's square root, the saturation and half the
/// contrast in three bytes; a contrast over 1 is for what is darker than the mean. All zero for none.
pub fn correction(path: &str, class: Class, texels: &TexelStats) -> Vec4 {
    // The game's own pictures of the distant ground.
    if path.to_ascii_lowercase().replace('/', "\\").contains("landscape\\lod\\") {
        let factor = ground();
        return if factor == Vec3::ONE { Vec4::ZERO } else { factor.extend(pack([0.5, 1.0, 0.5])) };
    }
    correction_of(path, class, texels, share())
}

fn correction_of(path: &str, class: Class, texels: &TexelStats, share: f32) -> Vec4 {
    let mean = texels.luminance;
    // A picture all but black says nothing.
    let Some(range) = range(path, class).filter(|_| mean > 0.002 && share > 0.0) else {
        return Vec4::ZERO;
    };
    let pull = PULL * share;
    let factor = factor(mean, range, share);
    let colour = texels.colour;
    let most = colour.max_element().max(1e-4);
    let strength = (most - colour.min_element()) / most;
    let saturation = if strength > range.saturation { (1.0 - pull * (1.0 - range.saturation / strength)).clamp(LEAST_SATURATION, 1.0) } else { 1.0 };
    let shade = texels.spread / mean;
    let contrast = if range.cracks > 1.0 { 1.0 + (range.cracks - 1.0) * share } else if shade > PAINTED_SHADE { (PAINTED_SHADE / shade).powf(pull).clamp(LEAST_CONTRAST, 1.0) } else { 1.0 };
    // A picture warmer than brown rock (Zion's) keeps its red.
    let white = match range.hue.filter(|hue| *hue == GREY || colour.x * hue.colour.z < colour.z * hue.colour.x) {
        Some(hue) => hue.shift(colour / mean, share),
        None => Vec3::ONE,
    };
    if factor == 1.0 && saturation == 1.0 && contrast == 1.0 && white.abs_diff_eq(Vec3::ONE, 0.004) {
        return Vec4::ZERO;
    }
    (white * factor).extend(pack([mean.sqrt(), saturation, contrast / 2.0]))
}

pub(crate) fn luminance(c: Vec3) -> f32 {
    c.dot(Vec3::new(0.2126, 0.7152, 0.0722))
}

/// The CPU mirror of the shaders' rule (`pt_albedo`).
pub fn corrected(colour: Vec3, fix: Vec4) -> Vec3 {
    if fix.w <= 0.0 {
        return colour;
    }
    let [root, saturation, contrast] = crate::surface_class::unpack(fix.w);
    let l = luminance(colour);
    let contrast = contrast * 2.0;
    let from_mean = l.max(1e-4) / (root * root).max(1e-4);
    let lift = if contrast > 1.004 { from_mean.min(1.0) } else { from_mean }.powf(contrast - 1.0).clamp(0.4, 1.6);
    (Vec3::splat(l).lerp(colour, saturation) * lift * fix.truncate()).min(colour.max(Vec3::splat(0.9)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::surface_class::Mask;

    /// A picture of the brightness `mean`, grey but for `tint`, its luminance spread by `spread`.
    fn picture(mean: f32, tint: Vec3, spread: f32) -> TexelStats {
        TexelStats { luminance: mean, colour: tint * (mean / luminance(tint)), spread, alpha: Mask::default(), red: Mask::default(), slopes: 0.0, lens: false }
    }

    fn mean_after(path: &str, class: Class, mean: f32) -> f32 {
        let texels = picture(mean, Vec3::ONE, 0.0);
        luminance(corrected(texels.colour, correction_of(path, class, &texels, 1.0)))
    }

    #[test]
    fn a_mean_goes_half_way_to_its_materials_range() {
        let concrete = r"textures\architecture\urban\concretequad01.dds";
        for (before, after) in [(0.10, 0.1414), (0.14, 0.1673), (0.20, 0.20), (0.30, 0.30), (0.35, 0.35), (0.50, 0.418), (0.02, 0.05), (0.03, 0.075), (0.045, 0.092), (0.95, 0.577)] {
            let got = mean_after(concrete, Class::Mineral, before);
            assert!((got - after).abs() < 0.005, "{before}: {got}, not {after}");
        }
        // Roads stay dark, and wood keeps its own range.
        assert!((mean_after(r"textures\landscape\roads\roadwasteland01.dds", Class::Mineral, 0.10) - 0.10).abs() < 1e-3);
        assert!(mean_after(r"textures\clutter\crate01.dds", Class::Wood, 0.05) > 0.069);
    }

    /// A replacer's darker and brighter picture of the same thing end nearer to one another, in the
    /// same order; a good one is not touched.
    #[test]
    fn a_replacers_picture_is_measured_as_the_games_is() {
        let path = r"textures\dungeons\utility\concretebasequad01.dds";
        let (dark, own, bright) = (mean_after(path, Class::Mineral, 0.06), mean_after(path, Class::Mineral, 0.135), mean_after(path, Class::Mineral, 0.60));
        assert!(dark < own && own < bright);
        assert!(bright / dark < 0.60 / 0.06 * 0.55, "{dark} {own} {bright}");
        assert_eq!(correction_of(path, Class::Mineral, &picture(0.27, GREY.colour, 0.08), 1.0), Vec4::ZERO);
    }

    #[test]
    fn a_sign_named_for_rock_is_no_rock() {
        assert_eq!(range(r"textures\clutter\signnv\fallingrock.dds", Class::Mineral), None);
        assert!(range(r"textures\clutter\signnv\vavbbwood.dds", Class::Wood).is_some(), "the board is wood");
        assert!(range(r"textures\landscape\rockcanyon01.dds", Class::Mineral).is_some());
    }

    #[test]
    fn what_is_a_picture_a_person_or_unknown_stays() {
        let odd = picture(0.03, Vec3::new(1.0, 0.2, 0.1), 0.06);
        for class in [Class::Plain, Class::Paper, Class::Plastic, Class::Glass, Class::Metal, Class::PaintedMetal, Class::RustyMetal, Class::Chrome, Class::Brass, Class::Organic, Class::Weapon, Class::Armour, Class::Window] {
            assert_eq!(correction_of(r"textures\clutter\thing01.dds", class, &odd, 1.0), Vec4::ZERO, "{class:?}");
        }
        for name in ["roadsign01", "novacbillboard", "posterwall02", "neonwood", "officelight01", "bloodconcrete"] {
            assert_eq!(correction_of(&format!(r"textures\x\{name}.dds"), Class::Mineral, &odd, 1.0), Vec4::ZERO, "{name}");
        }
        assert_ne!(correction_of(r"textures\x\concrete01.dds", Class::Mineral, &odd, 1.0), Vec4::ZERO);
        assert_eq!(correction_of(r"textures\x\concrete01.dds", Class::Mineral, &odd, 0.0), Vec4::ZERO, "switched off");
        assert_eq!(corrected(Vec3::new(0.3, 0.2, 0.1), Vec4::ZERO), Vec3::new(0.3, 0.2, 0.1));
    }

    /// Goodsprings' boulder was pale and its cracks gone.
    #[test]
    fn desert_rock_is_brown_with_dark_cracks() {
        let boulder = TexelStats { colour: Vec3::new(0.068, 0.057, 0.049), ..picture(0.059, Vec3::ONE, 0.021) };
        let fix = correction_of(r"textures\landscape\nv_rocks\nv_rockformations_01_d.dds", Class::Mineral, &boulder, 1.0);
        let after = corrected(boulder.colour, fix);
        assert!((0.060..0.070).contains(&luminance(after)), "{after}");
        assert!(after.x / after.z > 1.1 * 0.068 / 0.049, "browner than the picture: {after}");
        let at = |l: f32| luminance(corrected(Vec3::splat(l), fix)) / l;
        assert!(at(0.02) < 0.6 * at(0.059) && (at(0.12) / at(0.06) - 1.0).abs() < 0.01, "only what is darker");
        // Zion's red is its own, and snow is not brown.
        let red = TexelStats { colour: Vec3::new(0.256, 0.076, 0.049), ..picture(0.112, Vec3::ONE, 0.026) };
        let zion = correction_of(r"textures\nvdlc02\landscape\cliffs\nvdlc02canyoncliffrock.dds", Class::Mineral, &red, 1.0);
        assert!((corrected(red.colour, zion) / red.colour - 1.0).abs().max_element() < 0.01, "{zion}");
        assert_eq!(correction_of(r"textures\landscape\snow_rock01.dds", Class::Mineral, &picture(0.3, Vec3::ONE, 0.02), 1.0), Vec4::ZERO);
    }

    #[test]
    fn the_ground_has_one_factor() {
        let paths = [r"landscape\dirt01.dds".to_string(), r"landscape\asphalt02.dds".to_string(), "missing".to_string()];
        let stats = |path: &str| match path {
            "missing" => None,
            path if path.contains("dirt") => Some(picture(0.085, Vec3::ONE, 0.0)),
            _ => Some(picture(0.10, Vec3::ONE, 0.0)),
        };
        // Soil at half its range's end goes up by the root of 2, a road within its own not at all.
        let ground_now = ground_of(&paths, stats, 1.0);
        assert!((luminance(ground_now) - (1.0 + 2f32.sqrt()) / 2.0).abs() < 1e-3, "{ground_now}");
        // Grey ground turns to the brown of dry soil, a little.
        assert!(ground_now.x > ground_now.y && ground_now.y > ground_now.z && ground_now.z > 0.8 * ground_now.y, "{ground_now}");
        assert!(ground_of(&paths, stats, 0.0).abs_diff_eq(Vec3::ONE, 1e-5));
        assert_eq!(ground_of(&[], stats, 1.0), Vec3::ONE);
        assert_eq!(ground(), Vec3::ONE, "a run that did not ask");
        // One black heap of rubble does not lift the soils.
        let heap = [r"landscape\dirt01.dds", r"landscape\dirt02.dds", r"landscape\rubblepile03.dds"].map(String::from);
        let stats = |path: &str| Some(picture(if path.contains("rubble") { 0.02 } else { 0.25 }, SOIL.colour, 0.0));
        assert!(ground_of(&heap, stats, 1.0).abs_diff_eq(Vec3::ONE, 1e-2), "{}", ground_of(&heap, stats, 1.0));
    }

    #[test]
    fn every_part_keeps_to_its_bounds() {
        for mean in [0.003, 0.05, 0.2, 0.9] {
            for tint in [Vec3::ONE, Vec3::new(1.0, 0.1, 0.02), Vec3::new(0.05, 0.2, 1.0)] {
                for spread in [0.0, 0.1, 1.0] {
                    let fix = correction_of(r"textures\x\concrete01.dds", Class::Mineral, &picture(mean, tint, spread), 1.0);
                    if fix == Vec4::ZERO {
                        continue;
                    }
                    let factor = fix.truncate();
                    assert!(factor.min_element() >= 0.6 * 0.85 && factor.max_element() <= 2.5 * 1.15, "{fix}");
                    let [_, saturation, contrast] = crate::surface_class::unpack(fix.w);
                    assert!((0.695..=1.0).contains(&saturation) && (0.795..=1.61).contains(&(contrast * 2.0)), "{fix}");
                    assert!(corrected(Vec3::ONE, fix).max_element() <= 1.0 && corrected(Vec3::ZERO, fix) == Vec3::ZERO);
                }
            }
        }
    }

    /// Painted shade is lifted and its detail kept: darker stays darker.
    #[test]
    fn painted_shade_is_lifted_without_flattening() {
        let texels = picture(0.10, Vec3::ONE, 0.09);
        let fix = correction_of(r"textures\x\concrete01.dds", Class::Mineral, &texels, 1.0);
        let at = |l: f32| luminance(corrected(Vec3::splat(l), fix));
        assert!(at(0.02) / 0.02 > at(0.10) / 0.10 && at(0.10) / 0.10 > at(0.30) / 0.30);
        let steps: Vec<f32> = [0.005, 0.02, 0.05, 0.1, 0.2, 0.4].map(at).into();
        assert!(steps.windows(2).all(|w| w[1] > w[0] * 1.5), "{steps:?}");
    }
}
