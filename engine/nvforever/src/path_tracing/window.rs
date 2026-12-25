//! The path tracing window [design]: a developer's panel over the running game, opened with **F11**, to
//! try the light without a restart. **Shift+F11** switches path tracing off and on without it.
//!
//! Only in a run that asked for path tracing at its start, and no row of the settings page. Each row
//! gives a number to the table behind `settings::tuned`, which the tracer asks every frame; what is not
//! given keeps the design's own. So a new number needs a line in [`rows`] and a `tuned` where it is read,
//! asked each time and never kept.
//!
//! - **Off** ([`super::switch`]) is the raster lighting as after a refusal: what the start fixed stays,
//!   Physical lighting first of all.
//! - **My changes** lays all numbers aside and takes them back: the design against one's own.
//! - **Save** writes them to [`FILE`] in NVForever's home, read at the next start; the developer aid
//!   (`settings::TUNE_AID`) goes before it. The line is also logged at each close.
//!
//! It holds the play controls as every live tool does (`nvf_play::live_tool`) and may open in a fight.
//! egui may lay a frame out twice, so the drawing only asks ([`Ask`]) and [`answer`] does it.
//!
//! The developer aid [`AID`] asks at given seconds: `8:open,9:tab=2,10:lamp=0,12:off,14:on`.

use super::look::{self, KEYS, PREFIX};
use super::settings::{give, given_line, pairs, tuned, TUNE_AID};
use super::{fog, frame, lights, materials, rr};
use crate::preset_editor::{draft::field_mut, Screen};
use crate::tone_presets::TonePresets;
use crate::tool_panel::ToolPanel;
use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};
use nvf_play::live_tool::LiveTool;
use nvf_play::tool_kit::{Density, RowInfo, Rows, Surface, Tone, ToolWindow};
use std::path::PathBuf;

const KEY: KeyCode = KeyCode::F11;
const WHO: &str = "path tracing window";
const FILE: &str = "path-tracing-window.txt";
const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_WINDOW";

/// In units, as the visual preset editor's: the picture stays free to judge.
const WIDTH: f32 = 460.0;
const TOP: f32 = 36.0;

const TABS: [&str; 6] = ["Lights", "Shadows", "Air", "Picture", "Rays", "Fakes"];

/// How a row shows its number.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    /// From 0 to this.
    Slider(f32),
    Between(f32, f32),
    /// 0 or 1.
    Switch,
    /// The options' numbers are 0, 1, 2 …
    Choice(&'static [&'static str]),
    /// The options with their numbers.
    Of(&'static [(&'static str, f32)]),
}

#[derive(Clone, Debug)]
struct Row {
    heading: Option<&'static str>,
    /// `tuned`'s name.
    name: String,
    label: &'static str,
    own: f32,
    shown: Shown,
}

const BOUNCES: [&str; 9] = ["0", "1", "2", "3", "4", "5", "6", "7", "8"];
const FAKE_LIGHTS: [&str; 3] = ["Off", "Softened", "As the game has them"];
const CANDIDATES: [(&str, f32); 5] = [("4", 4.0), ("8", 8.0), ("16", 16.0), ("32", 32.0), ("64", 64.0)];
/// `nvf_pathtrace::trace::VIEWS` after the picture.
const VIEWS: [&str; 12] = [
    "Picture", "Diffuse light, noisy", "Reflections, noisy", "Diffuse light", "Reflections", "Normals", "Surface kinds", "Base colour", "Normals to a ray", "Base colour to a ray", "Objects to a ray", "Light cache",
];

fn rows(tab: usize) -> Vec<Row> {
    let row = |heading: &'static str, name: &str, label, own, shown| Row { heading: (!heading.is_empty()).then_some(heading), name: name.into(), label, own, shown };
    let to = Shown::Slider;
    match tab {
        0 => vec![
            row("Lamps", "lamp", "Lamps indoors", lights::LAMP_GAIN, to(8.0)),
            row("", "outdoor-lamp", "Lamps outdoors", lights::OUTDOOR_LAMP_GAIN, to(16.0)),
            row("", "lamp-white", "Take out lamp colour", lights::LAMP_WHITE, to(1.0)),
            row("", "lamp-shine", "Bulbs and shades shine", 1.0, to(4.0)),
            row("", "lamp-snap", "Light sits in the bulb", 1.0, Shown::Switch),
            row("Sun and sky", "sun", "Sun and moon", 1.0, to(4.0)),
            row("", "low-sun-gain", "Low sun", lights::LOW_SUN_GAIN, to(8.0)),
            row("", "sky", "Sky by day", lights::SKY_GAIN, to(12.0)),
            row("", "night-sky", "Sky at night", lights::NIGHT_SKY_GAIN, to(8.0)),
            Row { heading: None, name: format!("{PREFIX}{}", look::DOME), label: "Night sky you see", own: look::NIGHT_DOME, shown: to(1.0) },
            row("", "stars", "Stars", lights::STARS, to(3.0 * lights::STARS)),
            row("Glowing things", "glow", "Signs, screens, fire", materials::GLOW, to(64.0)),
            row("", "night-glow", "More at night", lights::NIGHT_GLOW, to(8.0)),
        ],
        1 => vec![
            row("Shadows", "shadow", "Shadow strength", 1.0, to(1.0)),
            row("", "softness", "Shadow softness", 1.0, to(8.0)),
            row("", "ambient", "Fill light in rooms", lights::AMBIENT_SHARE, to(3.0)),
            row("", "room-floor", "Least fill light", 1.0, to(4.0)),
            row("", "dark-eyes", "Eyes open in the dark", lights::DARK_EYES, to(6.0)),
            row("Bounced light", "bounces", "Bounces", frame::BOUNCES as f32, Shown::Choice(&BOUNCES)),
            row("", "bounce", "Bounce strength", frame::BOUNCE_GAIN, to(4.0)),
            row("People", "skin", "Light through skin", 1.0, to(2.0)),
        ],
        2 => vec![
            row("Volumetric light", "air", "All fog and dust", 1.0, to(6.0)),
            row("", "air-indoors", "In rooms", 1.0, to(8.0)),
            row("", "air-window", "Window shafts", fog::WINDOW, to(4.0 * fog::WINDOW)),
            row("", "air-room", "Room light in the air", fog::ROOM_LIGHT, to(4.0 * fog::ROOM_LIGHT)),
            row("", "air-sky", "Sky light in the air", fog::SKY_LIGHT, to(4.0 * fog::SKY_LIGHT)),
            row("Dust", "dust", "Dust", 1.0, to(6.0)),
            row("", "dust-patches", "Patchiness", fog::DUST_PATCHES, to(1.0)),
            row("", "dust-storm", "In a dust storm", fog::DUST_STORM, to(4.0 * fog::DUST_STORM)),
            row("", "air-wisps", "Wisps", 0.6, to(1.0)),
        ],
        3 => {
            let labels = ["Exposure", "Contrast", "Open the shadows", "Highlight roll-off", "Saturation", "Warmth", "Bloom", "Halation", "Vignette"];
            let mut own = look::look();
            let made = KEYS.iter().zip(labels).filter_map(|(key, label)| {
                let (value, (least, most)) = field_mut(&mut own, key)?;
                Some(Row { heading: None, name: format!("{PREFIX}{key}"), label, own: *value, shown: Shown::Between(least, most) })
            });
            made.collect()
        }
        4 => vec![
            row("Denoiser", "reconstruct", "Ray Reconstruction", 1.0, Shown::Switch),
            row("", "reference", "Reference (stand still)", 0.0, Shown::Switch),
            row("Cost and quality", "cache", "Light cache", 1.0, Shown::Switch),
            row("", "glow-list", "Aim at glowing things", 1.0, Shown::Switch),
            row("", "candidates", "Lamps tried a point", frame::CANDIDATES as f32, Shown::Of(&CANDIDATES)),
            row("Look inside", "view", "Show", 0.0, Shown::Choice(&VIEWS)),
        ],
        // What the game paints or places to stand for light: 0 without it, 1 as the game has it.
        _ => vec![
            row("Lights without a lamp", "fake-lights", "Fake lights", 1.0, Shown::Choice(&FAKE_LIGHTS)),
            row("", "stage-lamp", "Softened to", 0.3, to(1.0)),
            row("Painted light", "air-cards", "Window beams", fog::PAINTED, to(1.0)),
            row("", "air-halos", "Halos and glow sheets", 0.0, to(1.0)),
            row("Painted shade", "shade-cards", "Shadow cards", 0.0, to(1.0)),
            row("", "baked-shade", "Shade in the surfaces", 0.4, to(1.0)),
        ],
    }
}

/// What the panel, the keys or the aid ask.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Open,
    Close,
    Switch(bool),
    Tab(usize),
    /// Another number, or its own again.
    Give(String, Option<f32>),
    /// Lay one's own numbers aside, or take them back.
    Aside(bool),
    Reset,
    Save,
}

#[derive(Resource, Default)]
pub(crate) struct Window {
    open: bool,
    tab: usize,
    asks: Vec<Ask>,
    /// One's own numbers while they are laid aside.
    aside: Option<Vec<(String, f32)>>,
    status: Option<String>,
    /// The look's numbers changed, or are the file's: the picture's look is made anew.
    look: bool,
    /// A frame's time, evened out, in milliseconds.
    frame_ms: f32,
    /// The aid's asks by their second.
    later: Vec<(f32, Ask)>,
}

fn file() -> Option<PathBuf> {
    Some(fnv_install::EngineHome::default_root()?.join(FILE))
}

/// The aid's `8:open,10:lamp=0`.
fn asked_later(text: &str) -> Vec<(f32, Ask)> {
    let one = |item: &str| {
        let (at, what) = item.split_once(':')?;
        let ask = match what.trim() {
            "open" => Ask::Open,
            "close" => Ask::Close,
            "off" => Ask::Switch(false),
            "on" => Ask::Switch(true),
            "aside" => Ask::Aside(true),
            "back" => Ask::Aside(false),
            "reset" => Ask::Reset,
            "save" => Ask::Save,
            what => match what.split_once('=')? {
                ("tab", n) => Ask::Tab(n.parse().ok()?),
                _ => pairs(what).pop().map(|(name, v)| Ask::Give(name, Some(v)))?,
            },
        };
        Some((at.trim().parse().ok()?, ask))
    };
    let (mut found, mut bad) = (Vec::new(), Vec::new());
    for item in text.split(',') {
        match one(item) {
            Some(ask) => found.push(ask),
            None => bad.push(item),
        }
    }
    if !bad.is_empty() {
        warn!("{AID}: not understood: {}", bad.join(", "));
    }
    found
}

pub(super) fn build(app: &mut App) {
    let mut window = Window { look: true, ..default() };
    if let Some(text) = crate::dev_aids::var(AID) {
        window.later = asked_later(&text);
    }
    if crate::dev_aids::var(TUNE_AID).is_none() {
        if let Some((path, text)) = file().and_then(|p| std::fs::read_to_string(&p).ok().map(|text| (p, text))) {
            for (name, value) in pairs(text.trim()) {
                give(&name, Some(value));
            }
            info!("{WHO}: {} from {}", given_line(), path.display());
        }
    }
    app.insert_resource(window)
        .add_systems(Update, (keys, answer).chain().before(crate::tool_panel::attach).before(crate::imagespace::update_grade).before(crate::sky::update_sky))
        .add_systems(EguiPrimaryContextPass, draw.after(crate::tool_panel::draw).run_if(|w: Res<Window>| w.open));
}

/// F11, Shift+F11 and Esc; the aid; and what takes the screen.
#[allow(clippy::too_many_arguments)]
fn keys(
    keys: Res<ButtonInput<KeyCode>>,
    bindings: Option<Res<nvf_play::bindings::Bindings>>,
    capture: Option<Res<nvf_play::bindings::KeyboardCapture>>,
    time: Res<Time<Real>>,
    aid: nvf_play::pause::AidTime,
    screen: Screen,
    live: Res<LiveTool>,
    mut window: ResMut<Window>,
) {
    let window = &mut *window;
    window.frame_ms += (time.delta_secs() * 1000.0 - window.frame_ms) * 0.05;
    if let Some(now) = aid.world_secs().filter(|_| !window.later.is_empty()) {
        let (due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut window.later).into_iter().partition(|(at, _)| *at <= now);
        window.later = later;
        window.asks.extend(due.into_iter().map(|(_, ask)| ask));
    }
    // A game control on the same key wins; a text field has all keys.
    let free = !capture.is_some_and(|c| c.0) && !bindings.is_some_and(|b| b.all().any(|(_, bound)| bound.key == Some(KEY)));
    if free && keys.just_pressed(KEY) {
        let quick = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        window.asks.push(if quick { Ask::Switch(!super::on()) } else if window.open { Ask::Close } else { Ask::Open });
    } else if window.open && keys.just_pressed(KeyCode::Escape) {
        window.asks.push(Ask::Close);
    }
    if let Some(taken) = screen.taken_by(&live, WHO, true) {
        if window.asks.contains(&Ask::Open) {
            info!("{WHO}: not now ({})", taken.why);
            window.asks.retain(|a| *a != Ask::Open);
        }
        if window.open {
            window.asks.push(Ask::Close);
        }
    }
}

fn answer(mut window: ResMut<Window>, mut live: ResMut<LiveTool>, mut panel: ResMut<ToolPanel>, mut presets: Option<ResMut<TonePresets>>) {
    for ask in std::mem::take(&mut window.asks) {
        window.answer(ask, &mut live, &mut panel);
    }
    if let Some(presets) = presets.as_mut().filter(|_| window.look) {
        window.look = false;
        // None: the look's own.
        presets.traced = given_line().contains(PREFIX).then(look::given);
    }
}

impl Window {
    fn answer(&mut self, ask: Ask, live: &mut LiveTool, panel: &mut ToolPanel) {
        match ask {
            Ask::Open if !self.open => {
                (self.open, self.status, panel.path_tracing_open) = (true, None, true);
                live.open(WHO);
                info!("{WHO}: open");
            }
            Ask::Close if self.open => {
                (self.open, panel.path_tracing_open) = (false, false);
                live.close();
                info!("{WHO}: closed; path tracing {}, {}", if super::on() { "on" } else { "off" }, self.said());
            }
            Ask::Open | Ask::Close => {}
            Ask::Switch(on) => {
                super::switch(on);
                // The look is the traced picture's alone.
                self.look = true;
                info!("{WHO}: path tracing {}", if super::on() { "on" } else { "off" });
            }
            Ask::Tab(tab) => self.tab = tab.min(TABS.len() - 1),
            Ask::Give(name, value) => {
                self.back();
                self.look |= name.starts_with(PREFIX);
                give(&name, value);
            }
            Ask::Aside(true) => {
                let mine = pairs(&given_line());
                for (name, _) in &mine {
                    give(name, None);
                }
                (self.aside, self.look) = (Some(mine), true);
            }
            Ask::Aside(false) => self.back(),
            Ask::Reset => {
                self.aside = None;
                for (name, _) in pairs(&given_line()) {
                    give(&name, None);
                }
                (self.look, self.status) = (true, Some("Everything as designed.".into()));
            }
            Ask::Save => {
                self.back();
                self.status = Some(match self.save() {
                    Ok(()) => "Saved: also used at the next start.".into(),
                    Err(why) => format!("Not saved: {why}"),
                });
                info!("{WHO}: {} ({})", self.status.as_deref().unwrap_or_default(), self.said());
            }
        }
    }

    fn back(&mut self) {
        if let Some(mine) = self.aside.take() {
            for (name, value) in mine {
                give(&name, Some(value));
            }
            self.look = true;
        }
    }

    fn said(&self) -> String {
        let line = given_line();
        if line.is_empty() { "everything as designed".into() } else { line }
    }

    fn save(&self) -> Result<(), String> {
        let path = file().ok_or("NVForever has no home folder")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, given_line()).map_err(|e| e.to_string())
    }
}

fn draw(mut contexts: EguiContexts, tool: Res<ToolPanel>, mut window: ResMut<Window>) -> Result {
    if tool.ready() {
        ui(contexts.ctx_mut()?, &mut window);
    }
    Ok(())
}

/// The rows drawn, for the tests.
fn ui(ctx: &egui::Context, window: &mut Window) -> Vec<RowInfo> {
    let mut asks = Vec::new();
    let on = super::on();
    let drawn = ToolWindow::new("nvf-path-tracing", "Path tracing").surface(Surface::Framed).width(WIDTH).top(TOP).density(Density::Compact).show(ctx, |s| {
        s.rows(|r| {
            let mut now = on;
            if r.toggle("Path tracing", &mut now) {
                asks.push(Ask::Switch(now));
            }
            let mut mine = window.aside.is_none();
            if r.toggle("My changes", &mut mine) {
                asks.push(Ask::Aside(!mine));
            }
        });
        if let Some(tab) = s.tabs(&TABS, window.tab) {
            asks.push(Ask::Tab(tab));
        }
        s.rows(|r| {
            r.enabled(on, Some("Path tracing is off."), |r| {
                for row in rows(window.tab) {
                    if let Some(heading) = row.heading {
                        r.heading(heading);
                    }
                    if let Some(value) = line(r, &row) {
                        asks.push(Ask::Give(row.name, value));
                    }
                }
            });
        });
        s.rule();
        s.rows(|r| match r.buttons(&[("Save", true), ("Reset all", true), ("Close", true)]) {
            Some(0) => asks.push(Ask::Save),
            Some(1) => asks.push(Ask::Reset),
            Some(2) => asks.push(Ask::Close),
            _ => {}
        });
        let denoiser = match rr::denoiser().filter(|_| on) {
            Some(rr::Denoiser::RayReconstruction) => ", Ray Reconstruction",
            Some(rr::Denoiser::BuiltIn(_)) => ", built-in denoiser",
            None => "",
        };
        let ms = window.frame_ms.max(0.01);
        s.status(&format!("{:.0} fps, {ms:.1} ms{denoiser}", 1000.0 / ms), Tone::Normal);
        s.status("Shift+F11: path tracing on or off", Tone::Dim);
        if let Some(status) = &window.status {
            s.status(status, Tone::Bright);
        }
    });
    window.asks.extend(asks);
    drawn.rows
}

/// One number's row; what it is given now, none for its own.
fn line(r: &mut Rows, row: &Row) -> Option<Option<f32>> {
    let now = tuned(&row.name, row.own);
    let new = match row.shown {
        Shown::Slider(most) => slid(r, row, now, 0.0, most),
        Shown::Between(least, most) => slid(r, row, now, least, most),
        Shown::Switch => {
            let mut on = now > 0.0;
            r.toggle(row.label, &mut on).then_some(f32::from(u8::from(on)))
        }
        Shown::Choice(options) => r.choice(row.label, options, now as usize).map(|k| k as f32),
        Shown::Of(options) => {
            let names: Vec<&str> = options.iter().map(|(name, _)| *name).collect();
            let at = options.iter().position(|(_, v)| *v == now).unwrap_or(usize::MAX);
            r.choice(row.label, &names, at).map(|k| options[k].1)
        }
    }?;
    Some((new != row.own).then_some(new))
}

/// In steps a line of numbers can be read in.
fn slid(r: &mut Rows, row: &Row, now: f32, least: f32, most: f32) -> Option<f32> {
    let mut value = now.clamp(least, most);
    let step = if most - least > 20.0 { 10.0 } else { 100.0 };
    r.slider(row.label, &mut value, least..=most).then(|| (value * step).round() / step)
}

#[cfg(test)]
mod tests;
