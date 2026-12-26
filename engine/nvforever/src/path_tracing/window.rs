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
//! - **Look** chooses what lies under one's own numbers ([`looks`]); a row's own number is then the look's.
//! - **F4** held shows what **Compare with** names, and goes back when let go ([`Window::hold`]).
//! - **My changes** lays all numbers aside and takes them back: the look against one's own.
//! - **Save** writes them to [`FILE`] in NVForever's home, read at the next start; the developer aid
//!   (`settings::TUNE_AID`) goes before it. The line is also logged at each close.
//! - The tab **Scene** ([`scene`]): one's own looks, the hour and the weather, a picture, the GPU's times.
//!
//! It holds the play controls as every live tool does (`nvf_play::live_tool`) and may open in a fight.
//! egui may lay a frame out twice, so the drawing only asks ([`Ask`]) and [`answer`] does it.
//!
//! The developer aid [`AID`] asks at given seconds: `8:open,9:tab=2,10:lamp=0,12:off,14:on`; also
//! `look=cyberpunk`, `against=off`, `compare=1`, `keep=1`, `hour=18.5` or `hour=game`, `weather=<Editor ID>`
//! or `weather=game`, `hud=0`, `picture`, `cost=1`.

use super::look::{self, KEYS, PREFIX};
use super::looks::{self, Chosen, Kept, Mine, MINE};
use super::settings::{give, given_line, laid, merged, pairs, tuned, TUNE_AID};
use super::{clouds, fog, frame, lights, materials, rr, sky, stars};
use crate::preset_editor::{draft::field_mut, Screen};
use crate::tone_presets::TonePresets;
use crate::tool_panel::ToolPanel;
use bevy::prelude::*;
use bevy_egui::{egui, EguiContexts, EguiPrimaryContextPass};
use nvf_play::live_tool::LiveTool;
use nvf_play::tool_kit::{Density, RowInfo, Rows, Surface, Tone, ToolWindow};
use std::path::PathBuf;

mod scene;

const KEY: KeyCode = KeyCode::F11;
/// Held: the other look. No control and no other tool has it.
const COMPARE: KeyCode = KeyCode::F4;
const WHO: &str = "path tracing window";
const FILE: &str = "path-tracing-window.txt";
const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_WINDOW";

/// In units, as the visual preset editor's: the picture stays free to judge.
const WIDTH: f32 = 460.0;
const TOP: f32 = 36.0;

const TABS: [&str; 7] = ["Lights", "Shadows", "Air", "Picture", "Rays", "Fakes", "Scene"];
/// Its rows are no numbers (scene.rs).
const SCENE: usize = 6;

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
const VIEWS: [&str; 13] = [
    "Picture", "Diffuse light, noisy", "Reflections, noisy", "Diffuse light", "Reflections", "Normals", "Surface kinds", "Base colour", "Normals to a ray", "Base colour to a ray", "Objects to a ray", "Light cache", "Shadow contrast",
];

/// The rows of a tab, their own numbers those of the look chosen.
fn rows(tab: usize) -> Vec<Row> {
    let mut rows = designed(tab);
    for row in &mut rows {
        row.own = laid(&row.name, row.own);
    }
    rows
}

fn designed(tab: usize) -> Vec<Row> {
    let row = |heading: &'static str, name: &str, label, own, shown| Row { heading: (!heading.is_empty()).then_some(heading), name: name.into(), label, own, shown };
    let to = Shown::Slider;
    match tab {
        0 => vec![
            row("Lamps", "lamp", "Lamps indoors", lights::LAMP_GAIN, to(8.0)),
            row("", "day-lamps", "Lamps in rooms by day", lights::DAY_LAMPS, to(2.0)),
            row("", "day-lamps-off", "Lamps off by day", 0.0, Shown::Switch),
            row("", "window-light", "Daylight through windows", lights::WINDOW_LIGHT, to(4.0 * lights::WINDOW_LIGHT)),
            row("", "window-spread", "Its edges soften with the way", fog::FLOOR_SPREAD, to(0.2)),
            row("", "day-white", "Its colour toward white", lights::DAY_WHITE, to(1.0)),
            row("", "outdoor-lamp", "Lamps outdoors", lights::OUTDOOR_LAMP_GAIN, to(16.0)),
            row("", "outdoor-fire", "Fires outdoors", lights::OUTDOOR_FIRE, to(2.0)),
            row("", "black-body", "Real light temperatures", 1.0, Shown::Switch),
            row("", "balance", "White balance (kelvin)", super::kelvin::BALANCE, Shown::Between(2000.0, 6500.0)),
            row("", "lamp-white", "Take out lamp colour", lights::LAMP_WHITE, to(1.0)),
            row("", "lamp-shine", "Bulbs and shades shine", 1.0, to(4.0)),
            row("", "lone-bulbs", "Light for lit bulbs without one", 1.0, Shown::Switch),
            row("", "lone-fires", "Light for fires without one", 1.0, Shown::Switch),
            row("", "glare", "Glow round lamps", lights::GLARE, to(12.0)),
            row("", "lamp-snap", "Light sits in the bulb", 1.0, Shown::Switch),
            row("", "lamp-off", "Light stands off its glass", super::shine::STANDS_OFF, to(64.0)),
            row("", "lamp-hood", "Lamps open on one side", super::shine::HOOD, to(4.0)),
            row("Sun and sky", "sun", "Sun and moon", lights::SUN, to(4.0)),
            row("", "low-sun-gain", "Low sun", lights::LOW_SUN_GAIN, to(8.0)),
            row("", "sunset", "Sunset intensity (0 grey, 1 deep red)", lights::SUNSET, to(1.0)),
            row("", "sky", "Sky by day", lights::SKY_GAIN, to(12.0)),
            row("", "moonlight", "Moonlight on the land", lights::MOONLIGHT, to(2.0)),
            row("", "night-sky", "Sky at night", lights::NIGHT_SKY_GAIN, to(8.0)),
            Row { heading: None, name: format!("{PREFIX}{}", look::DOME), label: "Night sky you see", own: look::look().lighting.night.sky, shown: to(1.0) },
            row("", "night-eyes", "Eyes open at night (lower is darker)", lights::NIGHT_EYES, to(4.0)),
            row("Night sky", "generated-sky", "Generated (off: the game's stars)", 1.0, Shown::Switch),
            row("", "stars", "Stars", lights::STARS, to(3.0 * lights::STARS)),
            row("", "star-size", "Star size", 1.0, Shown::Between(0.5, 12.0)),
            row("", "star-density", "Star density", stars::DENSITY, to(1.0)),
            row("", "galaxies", "Galaxies", stars::GALAXIES, to(4.0)),
            row("", "galaxy-size", "Galaxy size", 1.0, Shown::Between(0.25, 4.0)),
            row("", "nebulae", "Nebulae", stars::NEBULAE, to(4.0)),
            row("", "star-dust", "Dust", stars::DUST, to(4.0)),
            row("Clouds", "cloud-shade", "Cloud shadows", clouds::SHADE, to(1.25)),
            row("", "cloud-sky", "Fair clouds light the land", sky::CLOUDS, to(1.0)),
            row("", "deck-light", "Overcast light", sky::DECK_LIGHT, to(1.5)),
            row("", "night-clouds", "Moonlit clouds you see", lights::MOONLIT_CLOUDS, to(1.0)),
            row("Glowing things", "glow", "Signs, screens, fire", materials::GLOW, to(64.0)),
            row("", "day-glow", "Windows' soft light by day", lights::DAY_GLOW, to(2.0)),
            row("", "night-glow", "More at night", lights::NIGHT_GLOW, to(8.0)),
            row("Places", "places", "Settings for single places", 1.0, Shown::Switch),
        ],
        1 => vec![
            row("Shadows", "shadow", "Shadow strength", 1.0, to(1.0)),
            row("", "shadow-contrast", "Shadow contrast", frame::SHADOW_CONTRAST, Shown::Between(0.2, 1.0)),
            row("", "room-shadows", "Lift dark places in rooms", frame::ROOM_SHADOWS, to(5.0)),
            row("", "dusk-shadows", "Lift shade at sunrise and sunset", frame::DUSK_SHADOWS, to(5.0)),
            row("", "night-shadows", "Lift shade at night", frame::NIGHT_SHADOWS, to(5.0)),
            row("", "dusk-far", "Blue shade at sunrise and sunset", lights::DUSK_FAR, to(1.0)),
            row("", "dusk-grey", "Less colour in that shade", frame::DUSK_GREY, to(1.0)),
            row("", "softness", "Shadow softness", lights::SOFTNESS, to(8.0)),
            row("", "ambient", "Fill light in rooms", lights::AMBIENT_SHARE, to(3.0)),
            row("", "dark-rooms", "Dark rooms darker, stops", lights::DARK_ROOMS, to(1.5)),
            row("", "room-floor", "Least fill light", 1.0, to(4.0)),
            row("", "shelter", "Fill light under cover outdoors", 1.0, to(4.0)),
            row("", "dark-eyes", "Eyes open in the dark", lights::DARK_EYES, to(6.0)),
            row("", "ao", "Contact shade (AO)", frame::CONTACT, to(3.0)),
            row("", "ao-reach", "Contact shade reach", frame::CONTACT_REACH, Shown::Between(10.0, 500.0)),
            row("Bounced light", "bounces", "Bounces", frame::BOUNCES as f32, Shown::Choice(&BOUNCES)),
            row("", "bounce", "Bounce strength", frame::BOUNCE_GAIN, to(4.0)),
            row("", "room-bounce", "Of that in rooms by day", lights::ROOM_BOUNCE, to(2.0)),
            row("People", "skin", "Light through skin", 1.0, to(2.0)),
        ],
        2 => vec![
            row("Volumetric light", "air", "All fog and dust", fog::AIR, to(6.0)),
            row("", "fog", "The game's own fog in rooms", fog::FOG, to(6.0)),
            row("", "indoor-air", "Its own light", lights::INDOOR_AIR, to(4.0)),
            row("", "green-fog", "Greener where it is green", lights::GREEN_FOG, to(4.0)),
            row("", "air-indoors", "Dust in it", fog::AIR_INDOORS, to(8.0)),
            row("", "air-window", "Window shafts", fog::WINDOW, to(180.0)),
            row("", "air-panes", "Window shafts melt together", fog::PANE_SPREAD, to(0.2)),
            row("", "air-begins", "Clear air before the eye", fog::BEGINS, to(1500.0)),
            row("", "air-room", "Room light in the air", fog::ROOM_LIGHT, to(4.0 * fog::ROOM_LIGHT)),
            row("", "air-sky", "Sky light in the air", fog::SKY_LIGHT, to(4.0 * fog::SKY_LIGHT)),
            row("", "rays", "Sun rays at sunset", fog::RAYS, to(8.0)),
            row("", "shafts", "Shafts of sun and moon", fog::SHAFTS, to(3.0 * fog::SHAFTS)),
            row("", "fog-bank", "Dense fog of the weather", fog::BANK_DEPTH, to(4.0 * fog::BANK_DEPTH)),
            row("Dust", "dust", "Dust", fog::DUSTY, to(6.0)),
            row("", "dust-patches", "Patchiness", fog::DUST_PATCHES, to(1.0)),
            row("", "dust-storm", "In a dust storm", fog::DUST_STORM, to(4.0 * fog::DUST_STORM)),
            row("", "air-wisps", "Wisps", 0.6, to(1.0)),
            row("Smoke", "smoke", "Smoke and mist", fog::SMOKE, to(6.0)),
            row("", "smoke-room", "Smoke and mist in rooms", fog::SMOKE_ROOM, to(1.0)),
        ],
        3 => {
            let labels = ["Exposure", "Contrast", "Open the shadows", "Highlight roll-off", "Saturation", "Warmth", "Bloom", "Halation", "Vignette"];
            let mut own = look::look();
            let made = KEYS.iter().zip(labels).filter_map(|(key, label)| {
                let (value, (least, most)) = field_mut(&mut own, key)?;
                Some(Row { heading: None, name: format!("{PREFIX}{key}"), label, own: *value, shown: Shown::Between(least, most) })
            });
            made.chain([row("The game's own", "grade", "The game's colour grade", 0.0, Shown::Switch)]).collect()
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
        5 => vec![
            row("Lights without a lamp", "fake-lights", "Fake lights", 1.0, Shown::Choice(&FAKE_LIGHTS)),
            row("", "stage-lamp", "Softened to", 0.3, to(1.0)),
            row("Painted light", "air-cards", "Window beams", fog::PAINTED, to(1.0)),
            row("", "air-halos", "Halos and glow sheets", 0.0, to(1.0)),
            row("Painted shade", "shade-cards", "Shadow cards", 0.0, to(1.0)),
            row("", "baked-shade", "Shade in the surfaces", 0.4, to(1.0)),
        ],
        _ => Vec::new(),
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
    /// One's own numbers go; the look stays.
    Reset,
    Save,
    Look(Chosen),
    /// What the held key shows; none: path tracing off.
    Against(Option<Chosen>),
    /// The key is held, or let go.
    Hold(bool),
    /// Keep what is seen as one's own look.
    Keep(usize),
    /// Another hour in the sky, or the game's.
    Hour(Option<f32>),
    /// Another weather by its name, or the game's.
    Weather(Option<String>),
    /// Whether a picture has the HUD in it.
    Hud(bool),
    Picture,
    Cost(bool),
}

/// What was seen before the key was held.
struct Before {
    chosen: Chosen,
    given: Vec<(String, f32)>,
    on: bool,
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
    /// The look chosen, what to hold it against, one's own looks. `given` is only the file's.
    kept: Kept,
    /// While the other look shows.
    held: Option<Before>,
    /// It is the key that holds it, not the aid.
    by_key: bool,
    scene: scene::Scene,
}

impl Window {
    /// Whether an hour shown in the sky is this window's.
    pub(crate) fn holds_hour(&self) -> bool {
        self.scene.hour
    }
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
            "picture" => Ask::Picture,
            what => match what.split_once('=')? {
                ("tab", n) => Ask::Tab(n.parse().ok()?),
                ("look", id) => Ask::Look(Chosen::by_id(id)?),
                ("against", "off") => Ask::Against(None),
                ("against", id) => Ask::Against(Some(Chosen::by_id(id)?)),
                ("compare", on) => Ask::Hold(on == "1"),
                ("keep", n) => Ask::Keep(n.parse::<usize>().ok()?.checked_sub(1).filter(|n| *n < MINE.len())?),
                ("hour", "game") => Ask::Hour(None),
                ("hour", hour) => Ask::Hour(Some(hour.parse().ok()?)),
                ("weather", "game") => Ask::Weather(None),
                ("weather", name) => Ask::Weather(Some(name.into())),
                ("hud", on) => Ask::Hud(on == "1"),
                ("cost", on) => Ask::Cost(on == "1"),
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
    if let Some((path, text)) = file().and_then(|p| std::fs::read_to_string(&p).ok().map(|text| (p, text))) {
        window.kept = Kept::read(&text);
        let given = std::mem::take(&mut window.kept.given);
        if crate::dev_aids::var(TUNE_AID).is_none() {
            for (name, value) in given {
                give(&name, Some(value));
            }
            window.kept.act();
        } else {
            window.kept.chosen = Chosen::default();
        }
        info!("{WHO}: {} from {}", window.said(), path.display());
    }
    app.insert_resource(window)
        .add_systems(Update, (keys, answer, scene::take, scene::measure).chain().before(crate::tool_panel::attach).before(crate::imagespace::update_grade).before(crate::sky::update_sky))
        .add_systems(EguiPrimaryContextPass, draw.after(crate::tool_panel::draw).run_if(|w: Res<Window>| w.open || w.scene.taking()));
}

/// F11, Shift+F11, F4 and Esc; the aid; and what takes the screen.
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
    let typed = capture.is_some_and(|c| c.0);
    let free = |key| !typed && !bindings.as_ref().is_some_and(|b| b.all().any(|(_, bound)| bound.key == Some(key)));
    // Alt+F4 is the window manager's.
    if keys.just_pressed(COMPARE) && free(COMPARE) && !keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) {
        window.by_key = true;
        window.asks.push(Ask::Hold(true));
    } else if window.by_key && !keys.pressed(COMPARE) {
        window.by_key = false;
        window.asks.push(Ask::Hold(false));
    }
    if keys.just_pressed(KEY) && free(KEY) {
        let quick = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        let next = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
        window.asks.push(if quick { Ask::Switch(!super::on()) } else if next { Ask::Look(window.next()) } else if window.open { Ask::Close } else { Ask::Open });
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

fn answer(mut window: ResMut<Window>, mut live: ResMut<LiveTool>, mut panel: ResMut<ToolPanel>, mut presets: Option<ResMut<TonePresets>>, mut around: scene::Around) {
    let window = &mut *window;
    for ask in std::mem::take(&mut window.asks) {
        window.answer(ask.clone(), &mut live, &mut panel);
        around.answer(ask, window);
    }
    around.look(window);
    if let Some(presets) = presets.as_mut().filter(|_| window.look) {
        window.look = false;
        // None: the look's own.
        presets.traced = (looks::acting() != 0 || merged().iter().any(|(name, _)| name.starts_with(PREFIX))).then(look::given);
    }
}

impl Window {
    fn answer(&mut self, ask: Ask, live: &mut LiveTool, panel: &mut ToolPanel) {
        // Another change ends the comparison first: it is for what was seen before.
        if matches!(ask, Ask::Switch(_) | Ask::Give(..) | Ask::Aside(_) | Ask::Reset | Ask::Save | Ask::Look(_) | Ask::Against(_) | Ask::Keep(_)) {
            self.let_go();
        }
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
                self.clear();
                (self.look, self.status) = (true, Some(format!("{}, without changes.", self.kept.chosen.label())));
            }
            Ask::Save => {
                self.back();
                self.status = Some(match self.save() {
                    Ok(()) => "Saved: also used at the next start.".into(),
                    Err(why) => format!("Not saved: {why}"),
                });
                info!("{WHO}: {} ({})", self.status.as_deref().unwrap_or_default(), self.said());
            }
            Ask::Look(chosen) => {
                self.choose(chosen);
                info!("{WHO}: {}", self.said());
            }
            Ask::Against(other) => self.kept.other = other,
            Ask::Hold(true) => self.hold(),
            Ask::Hold(false) => self.let_go(),
            Ask::Keep(n) => {
                self.back();
                self.kept.mine[n] = Some(Mine { look: looks::acting(), numbers: merged() });
                self.clear();
                self.choose(Chosen::Mine(n));
                self.status = Some(match self.keep_mine() {
                    Ok(()) => format!("Saved as {}.", MINE[n]),
                    Err(why) => format!("Not saved: {why}"),
                });
                info!("{WHO}: {}", self.status.as_deref().unwrap_or_default());
            }
            // The scene's (`scene::Around`).
            Ask::Hour(_) | Ask::Weather(_) | Ask::Hud(_) | Ask::Picture | Ask::Cost(_) => {}
        }
    }

    /// The look after the one chosen, round again at the end.
    fn next(&self) -> Chosen {
        let chosen = self.held.as_ref().map_or(self.kept.chosen, |before| before.chosen);
        let choices = self.kept.choices();
        let at = choices.iter().position(|c| *c == chosen).unwrap_or(0);
        choices[(at + 1) % choices.len()]
    }

    fn choose(&mut self, chosen: Chosen) {
        self.kept.chosen = chosen;
        self.kept.act();
        self.look = true;
    }

    /// No number of one's own any more.
    fn clear(&mut self) {
        for (name, _) in pairs(&given_line()) {
            give(&name, None);
        }
    }

    /// Show the other look, without one's own numbers, until [`Window::let_go`]. With path tracing off to
    /// hold against and off already, it goes on.
    fn hold(&mut self) {
        if self.held.is_some() {
            return;
        }
        let before = Before { chosen: self.kept.chosen, given: pairs(&given_line()), on: super::on() };
        match self.kept.other {
            Some(other) => {
                self.clear();
                self.choose(other);
                super::switch(true);
            }
            None => super::switch(!before.on),
        }
        (self.held, self.look) = (Some(before), true);
        info!("{WHO}: held against: {}", self.shown());
    }

    fn let_go(&mut self) {
        let Some(before) = self.held.take() else { return };
        if self.kept.other.is_some() {
            for (name, value) in before.given {
                give(&name, Some(value));
            }
            self.choose(before.chosen);
        }
        super::switch(before.on);
        self.look = true;
        info!("{WHO}: back to: {}", self.shown());
    }

    /// What is seen, in a few words.
    fn shown(&self) -> String {
        if !super::on() {
            return "Path tracing off".into();
        }
        match pairs(&given_line()).len() {
            0 => self.kept.chosen.label().into(),
            1 => format!("{}, 1 change", self.kept.chosen.label()),
            n => format!("{}, {n} changes", self.kept.chosen.label()),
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
        let look = self.kept.chosen.id();
        if line.is_empty() { format!("look {look}, everything as designed") } else { format!("look {look}, {line}") }
    }

    fn save(&self) -> Result<(), String> {
        Self::write(&Kept { given: pairs(&given_line()), ..self.kept.clone() })
    }

    /// One's own looks alone: the rest of the file stays as it was saved.
    fn keep_mine(&self) -> Result<(), String> {
        let saved = file().and_then(|p| std::fs::read_to_string(p).ok()).map(|text| Kept::read(&text)).unwrap_or_default();
        Self::write(&Kept { mine: self.kept.mine.clone(), ..saved })
    }

    fn write(kept: &Kept) -> Result<(), String> {
        let path = file().ok_or("NVForever has no home folder")?;
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, kept.text()).map_err(|e| e.to_string())
    }
}

fn draw(mut contexts: EguiContexts, tool: Res<ToolPanel>, mut window: ResMut<Window>) -> Result {
    if tool.ready() {
        let ctx = contexts.ctx_mut()?;
        match window.scene.title() {
            Some(title) => scene::strip(ctx, title),
            None => {
                ui(ctx, &mut window);
            }
        }
    }
    Ok(())
}

/// The rows drawn, for the tests.
fn ui(ctx: &egui::Context, window: &mut Window) -> Vec<RowInfo> {
    let mut asks = Vec::new();
    let on = super::on();
    let drawn = ToolWindow::new("nvf-path-tracing", "Path tracing").surface(Surface::Framed).width(WIDTH).top(TOP).density(Density::Compact).show(ctx, |s| {
        s.fixed_rows(|r| {
            let mut now = on;
            if r.toggle("Path tracing", &mut now) {
                asks.push(Ask::Switch(now));
            }
            let choices = window.kept.choices();
            let mut names: Vec<&str> = choices.iter().map(|c| c.label()).collect();
            if let Some(k) = r.choice("Look", &names, choices.iter().position(|c| *c == window.kept.chosen).unwrap_or(0)) {
                asks.push(Ask::Look(choices[k]));
            }
            // After the looks: path tracing off.
            names.push("Path tracing off");
            let other = window.kept.other.and_then(|other| choices.iter().position(|c| *c == other));
            if let Some(k) = r.choice("Hold F4 to see", &names, other.unwrap_or(choices.len())) {
                asks.push(Ask::Against(choices.get(k).copied()));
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
            if window.tab == SCENE {
                scene::rows(r, window, &mut asks);
            }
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
        if let Some(cost) = window.scene.cost_line() {
            s.status(&cost, Tone::Normal);
        }
        let shown = window.shown();
        s.status(&if window.held.is_some() { format!("Held against: {shown}") } else { shown }, Tone::Normal);
        s.status(&super::places::said(), Tone::Dim);
        s.status("Shift+F11: path tracing on or off. Ctrl+F11: the next look.", Tone::Dim);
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
