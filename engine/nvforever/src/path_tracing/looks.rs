//! The looks of path-traced light [design]: each a table of numbers under the window's own (settings.rs
//! `lay`), and the picture's values beside them (look.rs). **Neutral** is the design as it is. The others
//! are made here from what the games they are named after are known for: no file, no grading table and no
//! number of theirs is in them.
//!
//! The rules for a new one: the picture's contrast stays at 1 or below, for the film curve already sinks
//! a dark corner to black above it; `shadows.gamma` stays above 1, which keeps detail in the shadows; the
//! game's own Colour grade rests, but in Vanilla-like. Each says how bright the night sky is seen
//! (`lighting.night.sky`; 1 is the game's).

use super::settings::{self, line_of, pairs};
use crate::tone_presets::{ExposurePeriods, SplitTonePreset, TonePreset};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct Look {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    /// By `settings::tuned`'s names, over [`UNDER`].
    pub(super) numbers: &'static [(&'static str, f32)],
    picture: fn(&mut TonePreset),
}

fn hours(day: f32, sunset: f32, night: f32, interior: f32) -> ExposurePeriods {
    ExposurePeriods { day: Some(day), sunset: Some(sunset), night: Some(night), interior: Some(interior) }
}

/// The dye of the dark and of the bright parts, and how much of each.
fn split(shadows: [f32; 3], shadows_strength: f32, highlights: [f32; 3], highlights_strength: f32) -> SplitTonePreset {
    SplitTonePreset { shadows, shadows_strength, highlights, highlights_strength, balance: 0.0 }
}

/// What the looks beside Neutral were made over by eye: the design's numbers before Neutral became the owner's look
/// (2026-12-26), where it changed them. They stay as they were made.
const UNDER: [(&str, f32); 20] = [
    ("sun", 1.0),
    ("sky", 2.8),
    ("night-sky", 0.8),
    ("moonlight", 0.25),
    ("night-eyes", 0.4),
    ("softness", 1.0),
    ("dusk-shadows", 3.0),
    ("dusk-dark", 0.03),
    ("dusk-far", 0.0),
    ("dusk-grey", 0.0),
    ("night-shadows", 0.0),
    ("ao", 1.0),
    ("ao-reach", 70.0),
    ("air", 1.0),
    ("air-indoors", 1.0),
    ("air-window", 45.0),
    ("air-panes", 0.01),
    ("air-begins", 300.0),
    ("rays", 2.0),
    ("dust", 1.0),
];

/// And the picture's.
fn under(p: &mut TonePreset) {
    (p.exposure, p.contrast, p.post_saturation, p.shadows.gamma, p.lighting.night.sky) = (0.0, 1.0, 1.1, 1.2, 0.005);
}

pub(super) static LOOKS: [Look; 6] = [
    Look { id: "neutral", label: "Neutral", numbers: &[], picture: |_| {} },
    // The original's colours and brightness: its Colour grade, its lamps' colours, its fake lights.
    Look {
        id: "vanilla",
        label: "Vanilla-like",
        numbers: &[
            ("grade", 1.0),
            ("black-body", 0.0),
            ("lone-bulbs", 0.0),
            ("lone-fires", 0.0),
            ("fake-lights", 2.0),
            ("lamp-white", 0.1),
            ("indoor-grey", 0.2),
            ("day-grey", 0.0),
            ("night-grey", 0.2),
            ("low-sun", 0.3),
            ("low-sun-gain", 1.6),
            ("sunset", 0.0),
            ("sky", 5.0),
            ("night-sky", 4.0),
            ("moonlight", 1.0),
            ("night-eyes", 2.6),
            ("glow", 8.0),
            ("night-glow", 1.5),
            // The windows glow by day as they did, and nothing falls in from them.
            ("day-glow", 1.0),
            ("day-lamps", 1.0),
            ("window-light", 0.0),
            ("day-white", 0.0),
            ("room-bounce", 1.0),
            ("dark-rooms", 0.0),
            ("green-fog", 0.0),
            ("places", 0.0),
            // Much light from nowhere, and no corner darker for it.
            ("ambient", 3.0),
            ("ao", 0.0),
            ("shadow-contrast", 1.0),
            ("room-shadows", 0.0),
            ("dusk-shadows", 0.0),
            ("air", 0.4),
            ("dust", 0.0),
        ],
        picture: |p| {
            p.exposure_periods = hours(-1.3, 0.25, -0.65, -1.3);
            p.shadows.gamma = 1.3;
            p.post_saturation = 1.0;
            (p.bloom.intensity, p.bloom.halation) = (1.0, 0.0);
            p.atmosphere.night.sky_saturation = None;
            p.lighting.night.sky = 1.0;
        },
    },
    // Lamps keep their colour, signs flood the street, thick air in dark rooms, a wide glow.
    Look {
        id: "cyberpunk",
        label: "Inspired by Cyberpunk",
        numbers: &[
            ("lamp", 1.9),
            ("lamp-white", 0.4),
            ("glow", 22.0),
            ("night-glow", 3.5),
            ("ambient", 0.25),
            ("day-grey", 0.85),
            ("fog", 2.2),
        ],
        picture: |p| {
            p.exposure_periods = hours(-0.5, 0.05, -0.2, -0.65);
            p.lighting.night.sky = 0.2;
            p.shadows.gamma = 1.15;
            p.post_saturation = 1.18;
            (p.bloom.intensity, p.bloom.halation) = (1.9, 0.3);
            p.split_tone = split([0.8, 1.0, 0.92], 0.3, [1.0, 0.92, 0.78], 0.25);
        },
    },
    // A warm low sun, haze in the distance, rich colours.
    Look {
        id: "witcher",
        label: "Inspired by The Witcher 3",
        numbers: &[
            ("lamp-white", 0.5),
            ("sun", 1.15),
            ("low-sun-gain", 3.4),
            ("day-grey", 0.75),
            ("night-sky", 0.95),
            ("fog", 2.0),
            ("air-noon", 1.6e-5),
            ("air-sky", 0.8),
        ],
        picture: |p| {
            p.exposure_periods = hours(-0.35, 0.2, 0.0, -0.35);
            p.lighting.night.sky = 0.3;
            p.post_saturation = 1.25;
            p.bloom.intensity = 1.6;
            p.post.vignette = 0.12;
            p.split_tone = split([1.0, 0.94, 0.84], 0.15, [1.0, 0.86, 0.6], 0.4);
        },
    },
    // Pale colours, little light that has no source, thick air, wide soft shadows.
    Look {
        id: "resident-evil",
        label: "Inspired by Resident Evil",
        numbers: &[
            ("lamp-white", 0.8),
            ("softness", 1.5),
            ("ambient", 0.2),
            ("stage-lamp", 0.2),
            ("day-glow", 0.3),
            ("day-lamps", 0.8),
            ("sky", 2.6),
            ("air", 1.0),
            ("fog", 3.0),
            ("air-room", 0.25),
            ("dust", 1.4),
        ],
        picture: |p| {
            p.exposure_periods = hours(-0.85, -0.3, -0.15, -0.85);
            p.lighting.night.sky = 0.08;
            p.shadows.gamma = 1.15;
            p.post_saturation = 0.78;
            p.bloom.halation = 0.1;
            p.post.vignette = 0.3;
            p.split_tone = split([0.96, 1.0, 0.92], 0.2, [1.0; 3], 0.0);
        },
    },
    // A strong sun under a blue sky, golden evenings, neon nights, the richest colours.
    Look {
        id: "gta6",
        label: "Inspired by GTA 6",
        numbers: &[
            ("sun", 1.25),
            ("sky", 3.2),
            ("day-grey", 0.6),
            ("low-sun", 0.85),
            ("low-sun-gain", 3.4),
            ("lamp-white", 0.6),
            ("night-glow", 3.2),
            ("night-sky", 0.85),
            ("air-low-sun", 6e-5),
        ],
        picture: |p| {
            p.exposure_periods = hours(-0.2, 0.1, 0.0, -0.2);
            p.lighting.night.sky = 0.25;
            p.highlights = 0.1;
            p.shadows.gamma = 1.15;
            p.post_saturation = 1.35;
            (p.bloom.intensity, p.bloom.halation) = (1.7, 0.2);
            p.split_tone = split([1.0; 3], 0.0, [1.0, 0.84, 0.66], 0.35);
        },
    },
];

/// The look whose picture and numbers act.
static ACTS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn acting() -> usize {
    ACTS.load(Ordering::Relaxed)
}

/// Let the look `k` act, with `over` in place of its own numbers where it has them.
pub(super) fn act(k: usize, over: &[(String, f32)]) {
    let under = if k == 0 { &[][..] } else { &UNDER[..] };
    let mut numbers = over.to_vec();
    for (name, v) in LOOKS[k].numbers.iter().chain(under) {
        if !numbers.iter().any(|(other, _)| other == name) {
            numbers.push(((*name).to_string(), *v));
        }
    }
    ACTS.store(k, Ordering::Relaxed);
    settings::lay(numbers);
}

/// The picture of the look that acts, over the design's.
pub(super) fn paint(preset: &mut TonePreset) {
    paint_as(acting(), preset);
}

fn paint_as(k: usize, preset: &mut TonePreset) {
    if k != 0 {
        under(preset);
    }
    (LOOKS[k].picture)(preset);
}

/// What the window's switcher chooses: a look, or a place with one's own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Chosen {
    Look(usize),
    Mine(usize),
}

impl Default for Chosen {
    fn default() -> Self {
        Chosen::Look(0)
    }
}

pub(super) const MINE: [&str; 3] = ["My look 1", "My look 2", "My look 3"];

impl Chosen {
    pub(super) fn label(self) -> &'static str {
        match self {
            Chosen::Look(k) => LOOKS[k].label,
            Chosen::Mine(n) => MINE[n],
        }
    }

    pub(super) fn id(self) -> String {
        match self {
            Chosen::Look(k) => LOOKS[k].id.into(),
            Chosen::Mine(n) => format!("my-{}", n + 1),
        }
    }

    pub(super) fn by_id(id: &str) -> Option<Chosen> {
        let id = id.trim();
        let mine = || id.strip_prefix("my-")?.parse::<usize>().ok()?.checked_sub(1).filter(|n| *n < MINE.len()).map(Chosen::Mine);
        LOOKS.iter().position(|l| l.id == id).map(Chosen::Look).or_else(mine)
    }
}

/// One's own look: another with numbers over it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mine {
    pub(super) look: usize,
    pub(super) numbers: Vec<(String, f32)>,
}

/// What the window's file keeps. Its first line is all it was before there were looks.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Kept {
    /// One's own numbers over the look.
    pub(super) given: Vec<(String, f32)>,
    pub(super) chosen: Chosen,
    /// What the held key shows; none: path tracing off.
    pub(super) other: Option<Chosen>,
    pub(super) mine: [Option<Mine>; MINE.len()],
}

impl Kept {
    pub(super) fn text(&self) -> String {
        let mut lines = vec![line_of(&self.given), format!("look: {}", self.chosen.id()), format!("compare: {}", self.other.map_or("off".into(), Chosen::id))];
        for (n, mine) in self.mine.iter().enumerate() {
            if let Some(mine) = mine {
                lines.push(format!("{}: {},{}", Chosen::Mine(n).id(), LOOKS[mine.look].id, line_of(&mine.numbers)));
            }
        }
        lines.join("\n")
    }

    pub(super) fn read(text: &str) -> Kept {
        let mut kept = Kept::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once(':') else {
                kept.given.extend(pairs(line));
                continue;
            };
            match (key.trim(), Chosen::by_id(key)) {
                ("look", _) => kept.chosen = Chosen::by_id(value).unwrap_or_default(),
                ("compare", _) => kept.other = Chosen::by_id(value),
                (_, Some(Chosen::Mine(n))) => {
                    let (look, numbers) = value.split_once(',').unwrap_or((value, ""));
                    if let Some(Chosen::Look(look)) = Chosen::by_id(look) {
                        kept.mine[n] = Some(Mine { look, numbers: pairs(numbers) });
                    }
                }
                _ => {}
            }
        }
        // A place with nothing in it can be neither.
        if !kept.has(kept.chosen) {
            kept.chosen = Chosen::default();
        }
        kept.other = kept.other.filter(|c| kept.has(*c));
        kept
    }

    fn has(&self, chosen: Chosen) -> bool {
        match chosen {
            Chosen::Look(_) => true,
            Chosen::Mine(n) => self.mine[n].is_some(),
        }
    }

    /// All there is to choose from, in the switcher's order.
    pub(super) fn choices(&self) -> Vec<Chosen> {
        (0..LOOKS.len()).map(Chosen::Look).chain((0..MINE.len()).map(Chosen::Mine)).filter(|c| self.has(*c)).collect()
    }

    /// Let what is chosen act.
    pub(super) fn act(&self) {
        match self.chosen {
            Chosen::Look(k) => act(k, &[]),
            Chosen::Mine(n) => match &self.mine[n] {
                Some(mine) => act(mine.look, &mine.numbers),
                None => act(0, &[]),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_is_the_design_as_it_is() {
        let (look, own) = (&LOOKS[0], super::super::look::neutral());
        let mut painted = own.clone();
        (look.picture)(&mut painted);
        assert_eq!((look.id, look.numbers.len(), painted), ("neutral", 0, own));
        assert_eq!(Chosen::default(), Chosen::Look(0));
    }

    /// A name nobody asks for would do nothing, and say nothing.
    #[test]
    fn a_looks_numbers_are_asked_for() {
        let readers = [include_str!("lights.rs"), include_str!("fog.rs"), include_str!("materials.rs"), include_str!("settings.rs"), include_str!("frame.rs"), include_str!("window.rs"), include_str!("places.rs")].concat();
        for look in &LOOKS {
            for (name, value) in look.numbers.iter().chain(&UNDER) {
                assert!(readers.contains(&format!("\"{name}\"")), "{}: {name}", look.id);
                assert!(value.is_finite() && *value >= 0.0, "{}: {name}", look.id);
            }
        }
    }

    #[test]
    fn no_look_crushes_the_shadows_and_only_vanilla_has_the_games_grade() {
        for (k, look) in LOOKS.iter().enumerate() {
            let mut p = super::super::look::neutral();
            paint_as(k, &mut p);
            assert!(p.shadows.gamma > 1.0 && p.contrast <= 1.0, "{}", look.id);
            assert_eq!(look.numbers.iter().any(|(n, v)| *n == "grade" && *v > 0.0), look.id == "vanilla");
            // What a file cannot hold is out of the picture's range.
            let again = TonePreset::from_toml(&p.to_toml(), look.id).expect("a preset");
            assert_eq!((again.exposure_periods, again.post_saturation, again.temperature, again.highlights), (p.exposure_periods, p.post_saturation, p.temperature, p.highlights));
        }
    }

    #[test]
    fn the_file_keeps_everything_and_reads_the_old_one() {
        let mine = Mine { look: 2, numbers: pairs("lamp=3,look-exposure=-0.5") };
        let kept = Kept { given: pairs("sky=1"), chosen: Chosen::Mine(1), other: Some(Chosen::Look(3)), mine: [None, Some(mine), None] };
        assert_eq!(Kept::read(&kept.text()), kept);
        assert_eq!(kept.text(), "sky=1\nlook: my-2\ncompare: witcher\nmy-2: cyberpunk,lamp=3,look-exposure=-0.5");
        assert_eq!(Kept::read("lamp=3,look-exposure=-0.5"), Kept { given: pairs("lamp=3,look-exposure=-0.5"), ..Default::default() });
        assert_eq!(Kept::read("\nlook: my-3\ncompare: my-9\nmy-1: none,lamp=1"), Kept::default(), "what is not there is not chosen");
        assert_eq!(kept.choices().len(), LOOKS.len() + 1);
    }
}
