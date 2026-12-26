//! Settings for single places while path tracing acts [design]: a room or a worldspace, or one square of it, that the
//! general rules leave too bright, too clear or in the wrong colour has a line in `places.txt`, which says how.
//!
//! A place is known by the plugin that adds its cell or worldspace and its form id there: a line whose plugin is not
//! loaded does nothing. The factors work on what the general rules give, so a place without a line is as they have it, and so is
//! every place with F11's "Settings for single places" (`places`) off.
//!
//! What a line says holds with the place's first picture. From one square of a worldspace to the next it goes over in
//! [`GOES_OVER`] seconds.

use bevy::prelude::*;
use std::collections::HashMap;
use std::sync::{PoisonError, RwLock};

use super::lights::luma;

/// The developer aid: a file of the same form, whose lines count before the table's; read again whenever it is saved.
pub(crate) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_PLACES";

const TABLE: &str = include_str!("places.txt");
/// Seconds in which the settings go over to the next square's.
const GOES_OVER: f32 = 3.0;

/// What a line sets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Settings {
    /// Factors on the picture's brightness, the amount of fog, of smoke, and the lamps' light.
    pub light: f32,
    pub fog: f32,
    pub smoke: f32,
    pub lamps: f32,
    /// The linear hue the fog goes over to, and how far.
    pub color: [f32; 3],
    pub color_share: f32,
}

impl Settings {
    pub(crate) const NONE: Self = Self { light: 1.0, fog: 1.0, smoke: 1.0, lamps: 1.0, color: [1.0; 3], color_share: 0.0 };

    /// The way from these to `to`, 0 to 1.
    fn toward(self, to: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| if t >= 1.0 { b } else { a + (b - a) * t };
        // A hue nobody sees yet is not come from.
        let from = if self.color_share > 0.0 { self.color } else { to.color };
        let color = if to.color_share > 0.0 { to.color } else { from };
        Self {
            light: mix(self.light, to.light),
            fog: mix(self.fog, to.fog),
            smoke: mix(self.smoke, to.smoke),
            lamps: mix(self.lamps, to.lamps),
            color: std::array::from_fn(|i| mix(from[i], color[i])),
            color_share: mix(self.color_share, to.color_share),
        }
    }

    /// `fog` with the place's hue, as bright as before.
    pub(crate) fn dye(&self, fog: [f32; 3]) -> [f32; 3] {
        if self.color_share <= 0.0 {
            return fog;
        }
        let gain = luma(fog) / luma(self.color).max(1e-4);
        std::array::from_fn(|i| fog[i] + (self.color[i] * gain - fog[i]) * self.color_share)
    }
}

/// A line's place: the plugin's file name in small letters, the form id without the load order's digits, a square outdoors.
type Key = (String, u32, Option<(i32, i32)>);

/// The lines of a table, and what is wrong with the others.
fn read(text: &str) -> (HashMap<Key, Settings>, Vec<String>) {
    let (mut lines, mut wrong) = (HashMap::new(), Vec::new());
    for (n, line) in text.lines().enumerate().map(|(n, l)| (n + 1, l.trim())).filter(|(_, l)| !l.is_empty() && !l.starts_with('#')) {
        match place(line) {
            Ok((key, _)) if lines.contains_key(&key) => wrong.push(format!("line {n}: the place has a line already")),
            Ok((key, settings)) => {
                lines.insert(key, settings);
            }
            Err(why) => wrong.push(format!("line {n}: {why}")),
        }
    }
    (lines, wrong)
}

fn place(line: &str) -> Result<(Key, Settings), String> {
    let parts: Vec<&str> = line.splitn(5, '|').map(str::trim).collect();
    let [plugin, id, square, settings, _note] = parts[..] else { return Err("not plugin | form id | square | settings | note".into()) };
    if plugin.is_empty() {
        return Err("no plugin".into());
    }
    let id = u32::from_str_radix(id.trim_start_matches("0x"), 16).ok().filter(|id| (1..=0x00FF_FFFF).contains(id)).ok_or(format!("form id {id:?}"))?;
    let square = match square {
        "" => None,
        text => Some(text.split_once(',').and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?))).ok_or(format!("square {text:?}"))?),
    };
    Ok(((plugin.to_ascii_lowercase(), id, square), set(settings)?))
}

fn set(text: &str) -> Result<Settings, String> {
    let mut out = Settings::NONE;
    let (mut share, mut color) = (None, false);
    for pair in text.split_whitespace() {
        let (name, value) = pair.split_once('=').ok_or(format!("{pair:?} is no name=number"))?;
        let number = |least: f32, most: f32| value.parse::<f32>().ok().filter(|v| (least..=most).contains(v)).ok_or(format!("{name}={value}: not a number of {least} to {most}"));
        match name {
            "light" => out.light = number(0.25, 4.0)?,
            "fog" => out.fog = number(0.0, 8.0)?,
            "smoke" => out.smoke = number(0.0, 4.0)?,
            "lamps" => out.lamps = number(0.0, 8.0)?,
            "color-share" => share = Some(number(0.0, 1.0)?),
            "color" => {
                let hex = u32::from_str_radix(value, 16).ok().filter(|v| value.len() == 6 && *v > 0).ok_or(format!("color={value}: not six hex digits, or black"))?;
                out.color = [hex >> 16, hex >> 8, hex].map(|v| fnv_world::sky::srgb_to_linear(v as u8));
                color = true;
            }
            _ => return Err(format!("unknown setting {name:?}")),
        }
    }
    if share.is_some() && !color {
        return Err("color-share without a color".into());
    }
    out.color_share = if color { share.unwrap_or(1.0) } else { 0.0 };
    Ok(out)
}

/// What the present place's line sets, as far as it has gone over.
static NOW: RwLock<Settings> = RwLock::new(Settings::NONE);
/// The present place and its line's settings in words, for F11.
static SAID: RwLock<String> = RwLock::new(String::new());

/// The present place's settings; none unless path tracing acts and the switch is on.
pub(crate) fn now() -> Settings {
    if super::on() && super::settings::tuned("places", 1.0) > 0.0 { *NOW.read().unwrap_or_else(PoisonError::into_inner) } else { Settings::NONE }
}

/// The stops the picture is brighter by for the present place's line.
pub(crate) fn stops() -> f32 {
    now().light.log2()
}

pub(super) fn said() -> String {
    SAID.read().unwrap_or_else(PoisonError::into_inner).clone()
}

fn words(name: &str, id: u32, square: Option<(i32, i32)>, line: Option<&Settings>) -> String {
    let at = square.map(|(x, y)| format!("{x},{y}")).unwrap_or_default();
    let Some(s) = line else { return format!("Place: {name} | {id:06x} | {at}: no settings of its own") };
    let mut out: Vec<String> = [("light", s.light), ("fog", s.fog), ("smoke", s.smoke), ("lamps", s.lamps)].iter().filter(|(_, v)| *v != 1.0).map(|(n, v)| format!("{n}={v}")).collect();
    if s.color_share > 0.0 {
        let [r, g, b] = s.color.map(|v| (crate::lights::linear_to_display(v) * 255.0).round() as u8);
        out.push(format!("color={r:02x}{g:02x}{b:02x} color-share={}", s.color_share));
    }
    format!("Place: {name} | {id:06x} | {at} | {}", out.join(" "))
}

/// The table with the aid's lines over it.
#[derive(Default)]
struct Lines {
    own: HashMap<Key, Settings>,
    laid: HashMap<Key, Settings>,
    saved: Option<std::time::SystemTime>,
    /// Seconds till the aid's file is looked at again.
    looks: f32,
}

impl Lines {
    /// Read the aid's file if it was saved since; whether it was.
    fn look(&mut self, passed: f32) -> bool {
        self.looks -= passed;
        if self.looks > 0.0 {
            return false;
        }
        self.looks = 1.0;
        let Some(path) = crate::dev_aids::var(AID) else { return false };
        let saved = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if saved.is_none() || saved == self.saved {
            return false;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { return false };
        self.saved = saved;
        let (lines, wrong) = read(&text);
        info!("path tracing: {} places read from {path}", lines.len());
        for wrong in wrong {
            warn!("path tracing: {path}, {wrong}");
        }
        self.laid = lines;
        true
    }

    /// The line of a place: a square's before its world's, and of each the aid's before the table's.
    fn of(&self, plugin: &str, id: u32, square: Option<(i32, i32)>) -> Option<&Settings> {
        let line = |square| {
            let key = (plugin.to_ascii_lowercase(), id, square);
            self.laid.get(&key).or_else(|| self.own.get(&key))
        };
        square.and_then(|_| line(square)).or_else(|| line(None))
    }
}

/// Where the camera is: the room, or the worldspace and the square.
type Here = (u32, Option<(i32, i32)>);

#[derive(Default)]
pub(crate) struct Followed {
    lines: Option<Lines>,
    was: Option<Here>,
    goal: Option<Settings>,
    acted: Option<Settings>,
}

/// After the travels, before the sky: a new place has its settings with its first picture.
pub(crate) fn follow(
    streamer: Option<Res<crate::world::Streamer>>,
    world: Option<Res<crate::world::WorldData>>,
    sky: Option<ResMut<crate::sky::SkyState>>,
    time: Res<Time>,
    mut followed: Local<Followed>,
) {
    let (true, Some(streamer), Some(world)) = (super::kept(), streamer, world) else { return };
    let Followed { lines, was, goal, acted } = &mut *followed;
    let lines = lines.get_or_insert_with(|| Lines { own: read(TABLE).0, ..default() });
    let here: Here = streamer.interior.map_or_else(|| (world.world, streamer.centre), |room| (room, None));
    let (other, read) = (*was != Some(here), lines.look(time.delta_secs()));
    if other || read {
        // The same worldspace's next square.
        let near = matches!((*was, here), (Some((a, Some(_))), (b, Some(_))) if a == b);
        *was = Some(here);
        let id = here.0 & 0x00FF_FFFF;
        let plugin = world.lo.plugins.get((here.0 >> 24) as usize).map(|p| p.name.as_str());
        let line = plugin.and_then(|p| lines.of(p, id, here.1));
        *SAID.write().unwrap_or_else(PoisonError::into_inner) = words(plugin.unwrap_or("-"), id, here.1, line);
        *goal = Some(line.copied().unwrap_or(Settings::NONE));
        if !near {
            *NOW.write().unwrap_or_else(PoisonError::into_inner) = goal.unwrap_or(Settings::NONE);
        }
    }
    let to = goal.unwrap_or(Settings::NONE);
    let at = *NOW.read().unwrap_or_else(PoisonError::into_inner);
    if at != to {
        *NOW.write().unwrap_or_else(PoisonError::into_inner) = step(at, to, time.delta_secs());
    }
    // Also when the switch or path tracing itself turns: the sky sets its fog again.
    let now = now();
    if acted.replace(now).unwrap_or(Settings::NONE) != now {
        if let Some(mut sky) = sky {
            sky.refresh();
        }
    }
}

/// A frame's part of the way to the next square's settings; there once it is hardly seen.
fn step(at: Settings, to: Settings, passed: f32) -> Settings {
    let next = at.toward(to, 1.0 - (-4.0 * passed / GOES_OVER).exp());
    let far = |a: f32, b: f32| (a - b).abs() > 2e-3;
    let on_the_way = far(next.light, to.light) || far(next.fog, to.fog) || far(next.smoke, to.smoke) || far(next.lamps, to.lamps) || far(next.color_share, to.color_share);
    if on_the_way { next } else { to }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_line_of_the_table_is_read() {
        let (_, wrong) = read(TABLE);
        assert!(wrong.is_empty(), "{wrong:?}");
        assert!(TABLE.is_ascii());
    }

    #[test]
    fn a_line_says_what_it_sets_and_a_wrong_one_is_refused() {
        let line = "FalloutNV.esm | 0a1B2c | -3,14 | light=0.8 fog=1.5 color=80ff00 color-share=0.5 smoke=0 lamps=2 | a note | with a bar";
        let ((plugin, id, square), s) = place(line).expect("a line");
        assert_eq!((plugin.as_str(), id, square), ("falloutnv.esm", 0x0A1B2C, Some((-3, 14))));
        assert_eq!((s.light, s.fog, s.smoke, s.lamps, s.color_share), (0.8, 1.5, 0.0, 2.0, 0.5));
        assert_eq!((s.color[1], s.color[2]), (1.0, 0.0));
        assert_eq!(place("a.esp | 1 | | |").expect("empty").1, Settings::NONE);
        assert_eq!(place("a.esp | 1 | | color=ffffff | ").expect("a color").1.color_share, 1.0);
        for wrong in ["a.esp | 1 | |", " | 1 | | | ", "a.esp | 0 | | | ", "a.esp | 01000001 | | | ", "a.esp | x | | | ", "a.esp | 1 | 3 | | ", "a.esp | 1 | | brightness=1 | ", "a.esp | 1 | | light=9 | ", "a.esp | 1 | | fog=-1 | ", "a.esp | 1 | | lamps=NaN | ", "a.esp | 1 | | light | ", "a.esp | 1 | | color=fff | ", "a.esp | 1 | | color=000000 | ", "a.esp | 1 | | color-share=1 | "] {
            assert!(place(wrong).is_err(), "{wrong}");
        }
        let (lines, wrong) = read("# words\n\na.esp | 1 | | fog=2 | \nA.ESP | 000001 | | fog=3 | \n");
        assert_eq!((lines.len(), wrong.len()), (1, 1), "a place has one line: {wrong:?}");
    }

    #[test]
    fn a_square_counts_before_its_world_and_the_aid_before_the_table() {
        let table = |text| read(text).0;
        let lines = Lines { own: table("a.esm | 1 | | fog=2 | \na.esm | 1 | 0,0 | fog=3 | \na.esm | 2 | | fog=4 | "), laid: table("a.esm | 1 | | fog=5 | "), ..default() };
        let fog = |id, square| lines.of("A.esm", id, square).map(|s| s.fog);
        assert_eq!(fog(1, Some((0, 0))), Some(3.0));
        assert_eq!(fog(1, Some((0, 1))), Some(5.0));
        assert_eq!(fog(2, None), Some(4.0));
        assert_eq!(fog(3, None), None);
        assert!(lines.of("another.esm", 1, None).is_none(), "a plugin that is not there");
    }

    #[test]
    fn a_hue_keeps_the_fog_as_bright_and_nothing_set_changes_nothing() {
        let fog = [0.2, 0.1, 0.05];
        assert_eq!(Settings::NONE.dye(fog), fog);
        let green = Settings { color: [0.1, 0.5, 0.1], color_share: 1.0, ..Settings::NONE };
        let dyed = green.dye(fog);
        assert!((luma(dyed) - luma(fog)).abs() < 1e-5 && dyed[1] > dyed[0], "{dyed:?}");
        assert_eq!(green.dye([0.0; 3]), [0.0; 3]);
        assert_eq!(now(), Settings::NONE, "off");
        assert_eq!(stops(), 0.0);
    }

    #[test]
    fn the_way_to_the_next_square_ends_and_goes_through_no_other_hue() {
        let to = Settings { light: 0.5, color: [0.1, 0.5, 0.1], color_share: 0.6, ..Settings::NONE };
        let mut at = Settings::NONE;
        let mut frames = 0;
        while at != to {
            let next = step(at, to, 1.0 / 60.0);
            assert!(next.light <= at.light && next.color == to.color && next.color_share >= at.color_share);
            at = next;
            frames += 1;
            assert!(frames < 600);
        }
        assert!(frames > 60, "{frames}");
    }
}
