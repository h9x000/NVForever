//! The lamps, the sun or moon, the sky and the interiors' ambient, as the tracer takes them [design]:
//! what the raster lights of this frame are, in the units of contract.wgsl.
//!
//! **Lamps.** Bevy's uniform holds colour x intensity / 4 pi, the raster shader takes it times
//! exposure / pi for a display value and makes that linear, colour and brightness together
//! (display_shader.rs `nvf_light_colour`, `nvf_srgb_to_linear_hdr`), times 1.10. A Lambert surface
//! then shows albedo x that x the falloff, so the irradiance on it is pi times as much
//! ([`lamp_light`]). A flickering lamp is as bright as it is now.
//!
//! **The sun or moon, an interior's directional.** Its colour is linear already under Physical
//! lighting (sky.rs `aim_sun`): the irradiance is colour x illuminance x exposure.
//!
//! **Outdoors** a ray that leaves sees the base sky cube with the clouds in force (sky.rs), at the
//! share the raster's diffuse cube takes of it ([`SKY_SHARE`]) and the visual preset's scale.
//! **Indoors** it takes the ambient the raster's indoor cube holds.

use super::kelvin::Source;
use super::lamp_source::Given;
use super::materials::{MaterialTable, TablesReady};
use super::scene::SceneOrigin;
use crate::flashlight::PlayerFlashlight;
use crate::light_shadows::{ShadowSource, SourceKind};
use crate::physical_ibl::{IblParams, INDOOR_IBL_SCALE};
use crate::player_body::ArmsShade;
use bevy::camera::visibility::RenderLayers;
use bevy::camera::Exposure;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::render_resource::{
    Buffer, BufferDescriptor, BufferUsages, Extent3d, Sampler, SamplerDescriptor, TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor, TextureViewDimension,
};
use bevy::render::renderer::{RenderDevice, RenderQueue};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderSystems};
use fnv_world::lighting::CellLighting;
use nvf_pathtrace::layout::{self, Info, Lamp, INFO_SKY, INFO_WORDS, LAMP_WORDS};
use std::f32::consts::PI;

/// The most lamps the tables hold: the nearest and brightest at the eye.
pub(crate) const MOST_LAMPS: usize = 512;
/// The most fires that get a light the game did not place, the nearest [design].
const MOST_FIRES: usize = 32;
/// Such a light's colour (sRGB) and strength, before a flame's own colour: the game's by its camp fires [observed:
/// `FireBrightOrange`].
const CAMP_FIRE: ([u8; 3], f32) = ([255, 142, 17], 1.2);
/// The strength of the light for a painted shine without one: of the game's lamps in halls [observed: 1.25 to 1.8].
const SHINE: f32 = 1.5;

/// physical_ibl.rs `eval_diffuse_sky`: the part of the base sky cube its diffuse cube is made of.
const SKY_SHARE: f32 = 0.85;

/// How many times as bright the sun and the moon are [design: the owner's eye, 2026-12-26].
pub(super) const SUN: f32 = 1.8;
/// How large the lights are to their shadows, for how large they are: how soft the shadows [design: the owner's eye].
pub(super) const SOFTNESS: f32 = 2.0;

/// How many times as bright the sky is to a ray as its cube [design: the owner's eye]: the sun lights the ground some
/// 20 times as much as that cube does; a place in the sun is to stand far out from one that has only the sky.
pub(super) const SKY_GAIN: f32 = 0.3;

/// And at night, where the lamps and the neon are to be seen by their own light [design]: the land is dark,
/// but what the moon does not reach still shows.
pub(super) const NIGHT_SKY_GAIN: f32 = 0.3;

/// The part of the moon's light that falls on the land [design]: with [`NIGHT_EYES`] a desert night is dark.
pub(super) const MOONLIGHT: f32 = 0.7;

/// How many times brighter the stars are than in the game [design]: against a nearly black sky each is to
/// be seen by itself.
pub(super) const STARS: f32 = 10.0;

/// The factor on the stars: 1 unless path tracing acts.
pub(crate) fn stars() -> f32 {
    if super::on() { super::settings::tuned("stars", STARS) * night_sights() } else { 1.0 }
}

/// How many times stronger the light glow is round what shines in a room [design: by eye]: the raster holds it
/// back there, for its painted halos glow already, and path tracing leaves those out.
pub(super) const GLARE: f32 = 3.0;

/// The factor on the light glow's strength: [`GLARE`] in a room, less of it at night outdoors, 1 by day and
/// unless path tracing acts.
pub(crate) fn glare(interior: bool, degrees: f32) -> f32 {
    if !super::on() {
        return 1.0;
    }
    glare_of(super::settings::tuned("glare", GLARE).max(0.0), interior, degrees)
}

fn glare_of(glare: f32, interior: bool, degrees: f32) -> f32 {
    let share = if interior { 1.0 } else { 0.1 * crate::tone_presets::day_sunset_night_weights(degrees).2 };
    1.0 + (glare - 1.0) * share
}

/// The part of the moon's light that the clouds of the night sky are seen lit by [design]: in full they are far
/// brighter than the black sky about them; so only their edges toward the moon are.
pub(super) const MOONLIT_CLOUDS: f32 = 0.1;
/// And the part by which they light the land ([`clouds_shed`]).
const MOONLIT_CLOUDS_SHED: f32 = 0.5;

/// And of the red sun's: more and the film curve makes them beige.
const CLOUD_SETTING_BRIGHT: f32 = 0.8;

/// The low sun's light on the clouds, linear: red as on the land, and dimmer. It goes as the sun sinks
/// under the horizon ([`CLOUDS_LOSE`]); from there down it is the moon's. As given unless path tracing acts.
pub(crate) fn evening_clouds(sun: [f32; 3], degrees: f32) -> [f32; 3] {
    if !super::on() || degrees <= CLOUDS_LOSE {
        return sun;
    }
    let red = sunset();
    let left = 1.0 - (1.0 - fnv_world::sky::smoothstep(CLOUDS_LOSE, 0.0, degrees)) * red;
    let bright = (1.0 + (CLOUD_SETTING_BRIGHT - 1.0) * low_share(degrees) * red) * left;
    low_sun(sun, at_the_clouds(degrees), LOW_SUN_SHARE * red, red).map(|v| v * bright)
}

/// The sun's height, degrees, at which they have none of its light left, a little before the march turns to the moon
/// (cloud_archetypes.rs `CLOUD_TURN_Y`): red clouds stood among the stars otherwise.
const CLOUDS_LOSE: f32 = -4.8;
/// How many degrees higher the sun stands over the clouds' horizon than over the land's: from 2.8 km up
/// (cloud_archetypes.rs `cloud_altitude_sun_transmittance`) the horizon dips by acos(R / (R + h)) = 1.7 degrees.
/// So they lose the red a little before the land in the morning and keep it a little longer in the evening.
const CLOUD_DIP: f32 = 1.7;

/// The sun's height as the clouds have it, with the sun at `degrees` over the land.
fn at_the_clouds(degrees: f32) -> f32 {
    degrees + super::settings::tuned("cloud-dip", CLOUD_DIP)
}
/// The colour of the sky's light on their shaded sides then, of its own luma, and how much of it is left: a dark
/// mauve. What the march takes for the light from below is tinted blue, and a violet sky came out as a bright blue.
const CLOUD_SHADE: [f32; 3] = [1.9, 0.75, 0.75];
const CLOUD_SHADE_LEFT: f32 = 0.6;

/// The sky's light on the clouds' shaded sides, linear: as given unless path tracing acts.
pub(crate) fn evening_cloud_shade(sky: [f32; 3], degrees: f32) -> [f32; 3] {
    let share = evening_share(at_the_clouds(degrees));
    if share <= 0.0 {
        return sky;
    }
    let l = luma(sky) * CLOUD_SHADE_LEFT;
    std::array::from_fn(|i| sky[i] + (CLOUD_SHADE[i] * l - sky[i]) * share)
}

/// How much more light the clouds of the night sky shed on the land than they are seen to, as a share of what is
/// seen: how dark the sky looks is not how dark the land is. 0 by day and unless path tracing acts.
pub(crate) fn clouds_shed(degrees: f32) -> f32 {
    let night = crate::tone_presets::day_sunset_night_weights(degrees).2;
    if !super::on() || night <= 0.0 {
        return 0.0;
    }
    let of = |part: f32| 1.0 + (part - 1.0) * night;
    of(MOONLIT_CLOUDS_SHED) / of(super::settings::tuned("night-clouds", MOONLIT_CLOUDS)).max(0.02) - 1.0
}

/// The clouds' light from the sun or moon, and the sky's above and at the horizon (sky.rs
/// `physical_cloud_light`), as path tracing shows them: by night dimmer ([`MOONLIT_CLOUDS`]) and nearly without colour, as the land is; red round
/// sunrise and sunset; unchanged by day and unless path tracing acts.
pub(crate) fn night_clouds(moon: [f32; 3], sky: [[f32; 3]; 2], degrees: f32) -> ([f32; 3], [[f32; 3]; 2]) {
    let night = crate::tone_presets::day_sunset_night_weights(degrees).2;
    if !super::on() {
        return (moon, sky);
    }
    // Until it is down it is the sun's, red as on the land.
    let red = if degrees >= 0.0 { sunset() } else { 0.0 };
    let deep = if red > 0.0 { evening_clouds(moon, degrees) } else { moon };
    let part = super::settings::tuned("night-clouds", MOONLIT_CLOUDS).max(0.0);
    let grey = super::settings::tuned("night-grey", NIGHT_GREY).clamp(0.0, 1.0) * night;
    let pale = greyed(moon, grey).map(|v| v * (1.0 + (part - 1.0) * night));
    (std::array::from_fn(|i| pale[i] + (deep[i] - pale[i]) * red), sky.map(|light| greyed(light, grey)))
}

/// How far the night's light, the sky's and the moon's, goes to grey [design]: the eye sees no colour
/// in the dark, and the game's night is violet.
const NIGHT_GREY: f32 = 0.8;

/// And by day, the sky's light alone [design, by eye]: the game's sky is a purer blue than a real one,
/// and would dye every shadow.
const DAY_GREY: f32 = 0.9;

/// The colour the sun goes to near the horizon [design]: about 3800 K, dust and haze in its way, where
/// the clear air of the dome (sky.rs `physical_sun_color`) leaves it nearly white until it is very low.
const LOW_SUN: [f32; 3] = [1.0, 0.63, 0.31];
/// How far it goes there, all of it below the first of [`LOW_SUN_HEIGHTS`] and none above the second.
const LOW_SUN_SHARE: f32 = 0.95;
/// The colour as it rises and sets [design, by eye]: a deep red. It goes there between these heights in degrees
/// which is high enough that the hills round a place do not hide it first.
const SETTING_SUN: [f32; 3] = [1.0, 0.12, 0.012];
const SETTING_HEIGHTS: (f32, f32) = (9.0, 24.0);
/// Where the sun starts to fade, degrees. The game's own fades from 5.7 on (sky.rs `HORIZON_FADE`), which
/// would take the red light away before it is seen.
const SUN_FADES: f32 = 1.5;
/// How bright the red sun is there, of the pale one's light.
const SETTING_BRIGHT: f32 = 0.6;
/// How red sunrise and sunset are (tune `sunset`): the sun's light, how long it lasts, the sky's glow and
/// the picture's darkness and colours then (look.rs `evening`). 0 is the game's own pale evening.
pub(super) const SUNSET: f32 = 1.0;
/// The colours of the sky's glow round sunrise and sunset, at the horizon and in the arch above it, and how
/// much of the arch is left [design, by eye]: the game's own are a pale lilac grey, which lies over the
/// blue of the clear air and leaves no fire in the evening.
const DUSK_HORIZON: [f32; 3] = [1.0, 0.18, 0.05];
const DUSK_ARCH: [f32; 3] = [1.0, 0.28, 0.1];
const DUSK_ARCH_LEFT: f32 = 0.25;
const DUSK_BRIGHT: f32 = 0.7;
/// The colour of the sky's light on the land and in the air then, of luma 1 (light.wgsl `PT_DUSK`), and how
/// far the haze goes to it.
const DUSK_LIGHT: [f32; 3] = [2.2, 0.7, 0.33];
const DUSK_HAZE: f32 = 0.6;
/// The tune `dusk-far`: how far the land's shade has the blue and lilac of the sky away from the low sun (light.wgsl
/// `PT_DUSK_FAR`) in place of red from all round, 0 to 1 [design]. The air and the water keep the red.
pub(super) const DUSK_FAR: f32 = 1.0;
/// Down to this height of the sun, degrees, the sky's own light on the land is still red.
const DUSK_ENDS: f32 = -8.0;
/// How many times brighter it is there [design, by eye]: the game's own sun fades long before it sets,
/// and leaves the evening to a grey sky.
pub(super) const LOW_SUN_GAIN: f32 = 2.5;
/// How far the clouds take the low sun's colour, how bright they are in it (the film curve would
/// bleach them), and the height, degrees, where they have lost it.
const CLOUD_LOW_SUN: f32 = 1.0;
const CLOUD_LOW_BRIGHT: f32 = 0.6;
const CLOUD_DARK: f32 = -8.0;
const LOW_SUN_HEIGHTS: (f32, f32) = (10.0, 30.0);

/// How far a room's own light goes to grey, its ambient and its directional light, and its fog if that is violet [design].
/// They are painted blue or violet to set off the lamps, which a photograph of the room would not show.
const INDOOR_GREY: f32 = 0.9;

/// How much of its colour a room's fog has all the same, if it is no violet one [design; the owner: heavily coloured, as in the
/// original] (tune `air-hue`): a brown, green, teal or blue fog is the place's own. Over 1, since the lamps' light and the
/// walls behind it are less coloured here than there [chosen by the owner in eight rooms].
const AIR_HUE: f32 = 1.25;
/// And the room's own light, if it is neither blue nor violet (tune `room-hue`): Vault 22's walls are green by it.
const ROOM_HUE: f32 = 0.6;
/// How many stops darker a room is that has no daylight and is meant to be dark [design; the owner on Vault 22: a little darker]
/// (tune `dark-rooms`): light bounces here where the original leaves the dark, so the floor and all that stands before a lamp
/// is seen. A window's room is left as it is.
pub(super) const DARK_ROOMS: f32 = 0.32;
/// How strong the cell's own light is, in display values of 255 ([`own_light`]), up to which a room is such a one, and from which
/// on it is not [observed: Vault 22 50, Big MT's hologram room and the prison 44; the Remnants bunker 61].
const DARK_ROOM: (f32, f32) = (50.0, 57.0);
/// And how bright its fog's colour is, from which on the air itself lights the room, and where that is wholly so
/// [observed: a hotel lobby on the Strip, 134, was darker than the original's already; Vault 22 66].
const PALE_FOG: (f32, f32) = (75.0, 100.0);
/// How much greener a strongly green fog is, in steps [design; the owner on Vault 22: a little greener] (tune `green-fog`; 0: like any
/// other fog): the whiter lamps shine in it and wash the green out. A step: so much more of its hue in its own light, and in the
/// lamps' light in it.
pub(super) const GREEN_FOG: f32 = 1.0;
const GREEN_HUE: f32 = 0.2;
const GREEN_TINT: f32 = 0.3;
/// Which fog that is, by the cell's own colour: how far its weakest channel is under its green, and how far green is over both others
/// [observed: Vault 22 0.65 and 0.19; not Vault 34, 0.61 and 0.10, which is green enough, nor the Westside's shops, 0.70 and 0.07,
/// which turned yellow, nor the Divide's temple, 0.45].
const GREEN: ((f32, f32), (f32, f32)) = ((0.5, 0.56), (0.11, 0.18));
/// How far blue stands over green in a light, of its brightest part, where it begins to count as blue, and where it does wholly.
const BLUE: (f32, f32) = (0.1, 0.3);
/// Where green stands between red and blue in a blue fog that is violet, and in one that is not [observed: 0 in the saloon and
/// the Gala's cellar, 0.2 in the Divide's office, 0.8 in the Remnants bunker].
const VIOLET: (f32, f32) = (0.05, 0.35);

/// How bright a room's fog is, times its colour: it shines by itself, whatever the lamps do. The first for a fog of this luma,
/// a darker one more and a brighter one less, by this power of how much and in these bounds: the film curve takes from the
/// dark what it leaves the bright [measured at the far walls of eight rooms against the original's: 0.7 in the Remnants
/// bunker, 1.4 in a shack, 2 in the Lonesome Road's cave].
pub(super) const INDOOR_AIR: f32 = 1.4;
const DIM_FOG: (f32, f32) = (0.06, 0.27);
const INDOOR_AIR_BOUNDS: (f32, f32) = (0.5, 1.6);

/// How many times brighter the glowing surfaces are to a ray outdoors at night than by day or indoors
/// (materials.rs `GLOW`) [design, by eye on the Strip]: the neon lights the street under it.
pub(super) const NIGHT_GLOW: f32 = 2.5;

/// How many times brighter a placed lamp is than the raster's [design]: its light has to come from its
/// pool and off the walls, where the raster's reaches everywhere.
pub(super) const LAMP_GAIN: f32 = 2.0;
/// And outdoors, where no wall sends its light back.
pub(super) const OUTDOOR_LAMP_GAIN: f32 = 4.0;
/// A fire's share of that [design, by eye]: it stands on the ground it lights and often by a wall, where a real
/// lamp's falloff is already several times the raster's (light.wgsl `pt_lamp_natural`); with all of it a
/// barrel's fire was far too bright on the wall beside it, even by day.
pub(super) const OUTDOOR_FIRE: f32 = 0.3;
/// The range from which on a fire keeps only that [design, by eye: a barrel's reaches 768 to 1536 units, a
/// campfire's 300]: a small fire's light is weak as it is and keeps all of it, the smallest [`SMALL_FIRE`] times that.
const FIRE_RANGE: f32 = 768.0;
const SMALL_FIRE: f32 = 1.5;

/// The share of its gain a fire's light of this range keeps, `share` being a large fire's.
fn fire_share(share: f32, range: f32) -> f32 {
    (share * (FIRE_RANGE / range.max(1.0)).max(1.0).powf(1.5)).min(share.max(SMALL_FIRE))
}

/// How bright the glowing surfaces are to a ray in a room by day, a share of [`super::materials::GLOW`]'s [design]. It
/// is the windows' panes then: they send their light every way alike, and in full they fill a room evenly and take
/// its dark away [measured: the median of Goodsprings' General Store at noon is 59, without them 43, at night 37].
/// What they lose falls in as [`WINDOW_LIGHT`]; this is what their dirty glass scatters.
pub(super) const DAY_GLOW: f32 = 0.4;

/// The lamps of a room by day, a share of their light at night [design]: the eye is set for the windows.
pub(super) const DAY_LAMPS: f32 = 0.5;

/// With the tune `day-lamps-off`: how many times the windows' light then is, since the eye is set for them alone
/// [design, by eye]; and what the lamps' bulbs still shine, which is a glass in the room's light and none of its own
/// (shine.rs).
const OFF_WINDOWS: f32 = 2.0;
const OFF_BULBS: f32 = 0.01;

/// The daylight that falls straight in at a window, as irradiance on a surface that faces it there, for a daylight
/// colour of 1 [design, by eye]: through the panes, on what stands in the shafts of fog.rs (window.wgsl).
pub(super) const WINDOW_LIGHT: f32 = 8.0;

/// How far the daylight at a room's windows is on its way to grey [design, by eye]: the game gives it its sun's colour,
/// (255, 227, 170) at noon, and where no lamp stands beside it all the wood in the room is gold.
pub(super) const DAY_WHITE: f32 = 0.4;

/// The colour of a window's daylight, of the panes and of what falls through them.
pub(crate) fn window_white(day: LinearRgba) -> LinearRgba {
    let [red, green, blue] = greyed([day.red, day.green, day.blue], super::settings::tuned("day-white", DAY_WHITE).clamp(0.0, 1.0));
    LinearRgba { red, green, blue, ..day }
}

/// The luma of the daylight from which on a room has all of its day.
const FULL_DAY: f32 = 0.4;

/// How strong bounced light is in a room by day, times `BOUNCE_GAIN` (frame.rs) [design]: what a window throws on the
/// floor lights the rest of the room, so that its things stand in one light. At 0.85 each stood alone in the dark
/// [measured: of the general store at noon 6.1 % below 8 of 255, and 4.0 % with 1.3]. At night and without a window: 1.
pub(super) const ROOM_BOUNCE: f32 = 1.3;

/// How much day a room has, 0 to 1, by the luma of its windows' daylight and how much night it is outside.
fn day_of(daylight: f32, night: f32) -> f32 {
    (daylight / FULL_DAY).clamp(0.0, 1.0) * (1.0 - night)
}

/// What the daylight of a room, 0 to 1, makes of what it holds: shares of its lamps' and its flames' light, of
/// its bulbs' shine, of what falls in at its windows and of its bounced light.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ByDay {
    lamps: f32,
    flames: f32,
    pub(super) bulbs: f32,
    pub(super) windows: f32,
    bounce: f32,
}

impl ByDay {
    /// `dimmed`, `bounce`: the lamps' and the bounced light's shares at full day; `off`: the lamps are switched off
    /// by day, and flames burn on.
    fn of(day: f32, dimmed: f32, bounce: f32, off: bool) -> ByDay {
        let to = |share: f32| 1.0 + (share - 1.0) * day;
        let (flames, bounce) = (to(dimmed), to(bounce));
        if off { ByDay { lamps: to(0.0), flames, bulbs: to(OFF_BULBS), windows: to(OFF_WINDOWS), bounce } } else { ByDay { lamps: flames, flames, bulbs: 1.0, windows: 1.0, bounce } }
    }

    pub(super) fn now(day: f32) -> ByDay {
        ByDay::of(day, super::settings::tuned("day-lamps", DAY_LAMPS), super::settings::tuned("room-bounce", ROOM_BOUNCE), super::settings::tuned("day-lamps-off", 0.0) > 0.0)
    }
}

/// How much day the room the camera is in has, 0 to 1: none without a window, outdoors or at night.
pub(super) fn room_day(sky: Option<&crate::sky::SkyState>, emittance: Option<&crate::emittance::EmittanceState>) -> f32 {
    let (Some(sky), Some(emittance)) = (sky.filter(|s| s.interior.is_some()), emittance) else { return 0.0 };
    let night = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation()).2;
    emittance.windows_daylight(sky).map_or(0.0, |c| day_of(luma(c.to_f32_array_no_alpha()), night))
}

/// How far a lamp's colour goes to white [design]: the authored ones are painted for a light that no
/// surface takes up; over two bounces they would dye a room.
pub(super) const LAMP_WHITE: f32 = 0.65;

/// The part of the interiors' ambient that is kept [design]: it stands in for bounced light, which the
/// paths bring themselves; what is left is for the sources a room lacks.
pub(super) const AMBIENT_SHARE: f32 = 0.4;

/// The least a room has of it, as light and without a colour [design, by eye in Techatticup mine, whose
/// own is a quarter of it; Doc Mitchell's house has just this]: a place without a lamp is dark, never black.
pub(super) const AMBIENT_FLOOR: f32 = 0.003;

/// The light that reaches a surface outdoors from where it sees no sky [design]: under a roof or a wreck the paths
/// alone find next to nothing at night, and it is black. The same at every hour, so that it is lost in a day's
/// shadows and the moon's light stays far above it; a grey just warmer than neutral.
const SHELTER: [f32; 3] = [0.053, 0.05, 0.045];

/// The most the eye opens in a dark room, in EV [design]; 2.6 without path tracing (eye_adapt.rs
/// `PHYSICAL_MAX_LIFT`), whose fill is brighter.
pub(super) const DARK_EYES: f32 = 4.0;

/// And outdoors at night, in EV [design]: a desert without lamps stays dark. Less light on the land alone does
/// nothing, since the eye opens until it is as bright again [observed: Novac, 22:00].
pub(super) const NIGHT_EYES: f32 = 0.3;

/// The most the eye opens while path tracing acts, with the sun at `degrees`; none where its own limit holds.
pub(crate) fn dark_eyes(interior: bool, degrees: f32) -> Option<f32> {
    if !super::on() {
        return None;
    }
    if interior {
        return Some(super::settings::tuned("dark-eyes", DARK_EYES).clamp(0.0, 6.0));
    }
    let night = crate::tone_presets::day_sunset_night_weights(degrees).2;
    let own = crate::eye_adapt::PHYSICAL_MAX_LIFT;
    // In steps: each is a new curve.
    (night > 0.0).then(|| ((own + (night_eyes() - own) * night) * 20.0).round() / 20.0)
}

fn night_eyes() -> f32 {
    super::settings::tuned("night-eyes", NIGHT_EYES).clamp(0.0, 6.0)
}

/// How many times brighter the moon's disc and the stars are for that: they are as bright to the eye as before.
/// 1 unless path tracing acts.
pub(crate) fn night_sights() -> f32 {
    if super::on() { (crate::eye_adapt::PHYSICAL_MAX_LIFT - night_eyes()).exp2().max(1.0) } else { 1.0 }
}

/// `ambient`, raised to `floor` by grey light where it is darker.
fn floored(ambient: Vec3, floor: f32) -> Vec3 {
    let ambient = ambient.max(Vec3::ZERO);
    ambient + (floor - luma(ambient.to_array())).max(0.0)
}

/// The mean over the sphere of the indoor cube's 0.68 + 0.38 t (light.wgsl `pt_ambient`).
const AMBIENT_MEAN: f32 = 0.87;

/// The half angle of the sun's and the moon's disc in degrees [design: about twice the real one, for
/// a desert sky's haze; the raster's soft shadows (sky.rs `physical_sun_pcss_size`) spread by 1.0 to
/// 1.8], and of an interior's directional light, which stands for no disc.
const DISC: f32 = 0.5;
const INDOOR_DISC: f32 = 2.0;

/// The size of the lamps' sources in game units [design: a bulb or a flame of about 6 cm, a
/// flashlight's glass, a fireball of about 35 cm]: how soft their shadows are.
const LAMP_RADIUS: f32 = 4.0;
const FLASHLIGHT_RADIUS: f32 = 2.0;
const EXPLOSION_RADIUS: f32 = 24.0;

/// `PtLamp::cos_outer` of a light without a cone.
const POINT: f32 = -2.0;

/// The raster's display values as linear light, a colour brighter than 1 by its brightest channel
/// (display_shader.rs `nvf_srgb_to_linear_hdr`).
fn linear_hdr(c: [f32; 3]) -> [f32; 3] {
    let c = c.map(|v| v.max(0.0));
    let most = c[0].max(c[1]).max(c[2]).max(1.0);
    c.map(|v| {
        let x = v / most;
        (if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }) * most
    })
}

/// `PtLamp::light` of a Bevy lamp: the irradiance it would give a facing surface at a falloff of 1.
pub(super) fn lamp_light(color: LinearRgba, intensity: f32, exposure: f32) -> [f32; 3] {
    let display = intensity * exposure / (4.0 * PI * PI);
    linear_hdr([color.red * display, color.green * display, color.blue * display]).map(|v| v * 1.10 * PI)
}

pub(super) fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The strength and the range of a light that was moved up by `lift` into its lamp (shine.rs), so that the ground
/// gets about what it had. It reaches down as far, and so wider. As bright half its old range under its old
/// place, where a street light's ground is [observed: 256 units, range 512], it would give all the ground two
/// to three times the light and outshine the moon: it is weaker by as much as it reaches further.
fn lifted(gain: f32, range: f32, lift: f32) -> (f32, f32) {
    // light.wgsl `pt_lamp_natural`.
    let falls = |distance: f32, range: f32| {
        let u = (distance / range).powi(2);
        (1.0 - u * u).max(0.0).powi(2) / (u + 0.01)
    };
    let to = range + lift;
    (gain * range / to * falls(0.5 * range, range) / falls(0.5 * range + lift, to).max(1e-3), to)
}

/// The lamps the tables take: the [`MOST_LAMPS`] that would be brightest at `eye` were their light
/// not cut at their range, in the order of their ids.
fn chosen(mut lamps: Vec<Lamp>, eye: Vec3) -> Vec<Lamp> {
    if lamps.len() > MOST_LAMPS {
        let score = |l: &Lamp| {
            let u = Vec3::from(l.position).distance_squared(eye) / (l.range * l.range).max(1e-6);
            luma(l.light) * 0.22 / (u + 0.09)
        };
        lamps.sort_by(|a, b| score(b).total_cmp(&score(a)).then(a.id.cmp(&b.id)));
        lamps.truncate(MOST_LAMPS);
    }
    lamps.sort_by_key(|l| l.id);
    lamps
}

/// The light of the frame in world space, as extracted.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
struct Seen {
    lamps: Vec<Lamp>,
    /// Lamps that shone before [`MOST_LAMPS`].
    shining: usize,
    info: Info,
    /// `PtFrame::glow_gain`.
    glow_gain: f32,
    /// The share of `PtFrame::bounce_gain`.
    bounce: f32,
    /// How much it is night outdoors, 0 to 1.
    night: f32,
    /// See [`early_evening`].
    early: f32,
}

type LampParts<'a> = (
    Entity,
    &'a GlobalTransform,
    &'a InheritedVisibility,
    Option<&'a PointLight>,
    Option<&'a SpotLight>,
    Option<&'a RenderLayers>,
    Option<&'a ShadowSource>,
    Has<PlayerFlashlight>,
);
type AnyLamp = Or<(With<PointLight>, With<SpotLight>)>;
type SunParts<'a> = (&'a DirectionalLight, &'a GlobalTransform, &'a InheritedVisibility, Option<&'a RenderLayers>);

#[derive(SystemParam)]
struct Lights<'w, 's> {
    camera: Query<'w, 's, (&'static GlobalTransform, Option<&'static Exposure>, Option<&'static RenderLayers>), crate::fly::WorldCamera>,
    lamps: Query<'w, 's, LampParts<'static>, AnyLamp>,
    suns: Query<'w, 's, SunParts<'static>, Without<ArmsShade>>,
    sky: Option<Res<'w, crate::sky::SkyState>>,
    emittance: Option<Res<'w, crate::emittance::EmittanceState>>,
    preset: Option<Res<'w, crate::environment_light::SkyLight>>,
    looks: Option<Res<'w, crate::tone_presets::TonePresets>>,
    sources: Option<Res<'w, super::lamp_source::LampSources>>,
    parts: Option<Res<'w, super::shine::Shines>>,
    time: Option<Res<'w, Time>>,
}

impl Lights<'_, '_> {
    /// `deck`: how closed the clouds are, 0 to 1.
    fn seen(&self, deck: f32) -> Option<Seen> {
        let (eye, exposure, layers) = self.camera.single().ok()?;
        let exposure = exposure.copied().unwrap_or_default().exposure();
        // The world's lights alone: a terminal's, a menu's or the Pip-Boy's private ones are on layers
        // the world camera does not draw.
        let (world, camera) = (RenderLayers::layer(0), layers.cloned().unwrap_or_default());
        let shines = |shown: &InheritedVisibility, layers: Option<&RenderLayers>| shown.get() && layers.unwrap_or(&world).intersects(&camera);

        let interior = self.sky.as_ref().is_some_and(|s| s.interior.is_some());
        let day = room_day(self.sky.as_deref(), self.emittance.as_deref());
        let by_day = ByDay::now(day);
        let lamp_gain = if interior { super::settings::tuned("lamp", LAMP_GAIN) } else { super::settings::tuned("outdoor-lamp", OUTDOOR_LAMP_GAIN) };
        let lamp_gain = lamp_gain * super::places::now().lamps;
        let fire = super::settings::tuned("outdoor-fire", OUTDOOR_FIRE);
        let large = super::settings::tuned("lone-fires", 1.0) > 0.0;
        let whites = Whites::now();
        let fake = super::settings::tuned("fake-lights", 1.0);
        // Out of a housing's opening: stronger, and as strong near by for all its longer range.
        let far = super::settings::tuned("lamp-far", super::shine::FAR).max(0.1);
        let hood = super::settings::tuned("lamp-hood", super::shine::HOOD) / (far * far);
        // How much larger the sources are: how soft the shadows.
        let soft = super::settings::tuned("softness", SOFTNESS);
        let mut lamps = Vec::new();
        for (entity, at, shown, point, spot, layers, source, flashlight) in &self.lamps {
            if !shines(shown, layers) {
                continue;
            }
            let (color, intensity, range) = match (point, spot) {
                (Some(p), _) => (p.color, p.intensity, p.range),
                (None, Some(s)) => (s.color, s.intensity, s.range),
                (None, None) => continue,
            };
            // What lights the room out of nothing keeps a share (lamp_source.rs).
            let given = self.sources.as_ref().map_or(Given::WHOLE, |s| s.given(entity)).by(fake);
            let gain = if flashlight { 1.0 } else { lamp_gain * given.share };
            let light = lamp_light(color.to_linear(), intensity, exposure);
            let flame = self.sources.as_ref().is_some_and(|s| s.flame(entity));
            let from = if flame { Source::Flame } else { self.parts.as_ref().map_or(Source::Unknown, |p| p.source(entity)) };
            // A shot's flash, a grenade and what a script lights know no hour.
            let gain = gain * if flashlight || source.is_some() { 1.0 } else if flame || self.parts.as_ref().is_some_and(|p| p.burns(entity)) { by_day.flames } else { by_day.lamps };
            // A large fire's light reaches farther than the game's own, and is the weaker for it right by the fire.
            let reach = self.sources.as_ref().filter(|_| flame && !interior && large).map_or(0.0, |s| s.fire_reach(entity));
            let range = range.max(reach);
            let gain = if flame && !interior { gain * fire_share(fire, range) } else { gain };
            // In the bulb or the glass of its lamp, where it has one (shine.rs).
            let part = self.parts.as_ref().and_then(|p| p.place(entity));
            let (gain, range) = match part {
                Some(p) if p.lift > 0.0 => lifted(gain, range, p.lift),
                Some(p) if p.cone.is_some() => (gain * hood, range * far),
                _ => (gain, range),
            };
            let light = whites.lamp(light, from).map(|v| v * gain);
            let position = part.map_or(at.translation(), |p| p.at);
            if luma(light) <= 0.0 || range <= 0.0 || !position.is_finite() || !light.iter().all(|v| v.is_finite()) {
                continue;
            }
            let radius = match source.map(|s| s.0) {
                Some(SourceKind::Explosion) => EXPLOSION_RADIUS,
                _ if flashlight => FLASHLIGHT_RADIUS,
                _ if given.stage => super::settings::tuned("stage-size", super::lamp_source::STAGE_RADIUS),
                _ => part.map_or(LAMP_RADIUS, |p| p.radius),
            } * soft;
            let (direction, cos_inner, cos_outer) = match spot.filter(|_| point.is_none()) {
                Some(s) => (Vec3::from(at.forward()), s.inner_angle.cos(), s.outer_angle.cos()),
                // As wide as its lamp's housing is open.
                None => part.and_then(|p| p.cone).map_or((Vec3::NEG_Y, 1.0, POINT), |c| (c.out, c.inner, c.outer)),
            };
            let flags = layout::LAMP_NATURAL | if given.stage { layout::LAMP_FILL } else { 0 };
            // A fire's light that hangs between its flames comes from them (lamp_source.rs).
            let hearths = self.sources.as_ref().map_or(&[][..], |s| s.hearths(entity));
            if !hearths.is_empty() {
                let light = light.map(|v| v / hearths.len() as f32);
                let radius = super::lamp_source::FIRE_RADIUS * soft;
                lamps.extend(hearths.iter().map(|(flame, at)| Lamp { position: at.to_array(), range, light, radius, direction: [0.0, -1.0, 0.0], cos_outer: POINT, cos_inner: 1.0, flags, id: flame.index_u32() }));
                continue;
            }
            lamps.push(Lamp { position: position.to_array(), range, light, radius, direction: direction.to_array(), cos_outer, cos_inner, flags, id: entity.index_u32() });
        }

        // Fires the game placed no light by (lamp_source.rs).
        let alone = super::settings::tuned("lone-fires", 1.0) * lamp_gain * by_day.flames;
        if let Some(sources) = self.sources.as_ref().filter(|_| alone > 0.0) {
            let ([r, g, b], strength) = CAMP_FIRE;
            let light = lamp_light(Color::srgb_u8(r, g, b).to_linear(), crate::lights::lumens(strength, crate::sky::light_unit()), exposure);
            let light = whites.lamp(light, Source::Flame);
            let now = self.time.as_ref().map_or(0.0, |t| t.elapsed_secs_wrapped());
            let away = |f: &super::lamp_source::LoneFire| f.at.distance_squared(eye.translation());
            let mut fires: Vec<_> = sources.lone_fires().iter().filter(|f| f.at.is_finite()).collect();
            fires.sort_by(|a, b| away(a).total_cmp(&away(b)));
            for f in fires.into_iter().take(MOST_FIRES) {
                let id = f.flame.index_u32();
                let flicker = crate::lights::LightMotion::Flicker.factor(now, (id % 101) as f32 / 101.0);
                let gain = alone * flicker * if interior { 1.0 } else { fire_share(fire, f.range) };
                let radius = super::lamp_source::FIRE_RADIUS * soft;
                lamps.push(Lamp { position: f.at.to_array(), range: f.range, light: light.map(|v| v * gain), radius, direction: [0.0, -1.0, 0.0], cos_outer: POINT, cos_inner: 1.0, flags: layout::LAMP_NATURAL, id });
            }
        }

        // Lit bulbs the game placed no light beside (shine.rs).
        let lone = super::settings::tuned("lone-bulbs", 1.0) * lamp_gain * by_day.lamps;
        // And painted shines (lamp_source.rs).
        if let Some(sources) = self.sources.as_ref().filter(|_| lone > 0.0) {
            let away = |s: &super::lamp_source::LoneShine| s.at.distance_squared(eye.translation());
            let mut shines: Vec<_> = sources.lone_shines().iter().filter(|s| s.at.is_finite()).collect();
            shines.sort_by(|a, b| away(a).total_cmp(&away(b)));
            for s in shines.into_iter().take(MOST_FIRES) {
                let [r, g, b] = s.color;
                let light = lamp_light(LinearRgba::rgb(r, g, b), crate::lights::lumens(SHINE, crate::sky::light_unit()), exposure);
                let light = whites.lamp(light, Source::Unknown).map(|v| v * lone);
                lamps.push(Lamp { position: s.at.to_array(), range: s.range, light, radius: LAMP_RADIUS * soft, direction: [0.0, -1.0, 0.0], cos_outer: POINT, cos_inner: 1.0, flags: layout::LAMP_NATURAL, id: s.card.index_u32() });
            }
        }
        for l in self.parts.iter().flat_map(|p| p.lone()).filter(|_| lone > 0.0) {
            let s = l.stands;
            let (gain, range) = if s.cone.is_some() { (lone * hood, l.range * far) } else { (lone, l.range) };
            let light = l.light.map(|v| v * gain);
            if luma(light) > 0.0 && s.at.is_finite() && light.iter().all(|v| v.is_finite()) {
                let (out, cos_inner, cos_outer) = s.cone.map_or((Vec3::NEG_Y, 1.0, POINT), |c| (c.out, c.inner, c.outer));
                lamps.push(Lamp { position: s.at.to_array(), range, light, radius: s.radius * soft, direction: out.to_array(), cos_outer, cos_inner, flags: layout::LAMP_NATURAL, id: l.shape.index_u32() });
            }
        }

        let mut info = Info::default();
        let (mut dark, mut early) = (0.0, 0.0);
        // To the tracer 0 is "as it is".
        let mut glow_gain = (1.0 + (super::settings::tuned("day-glow", DAY_GLOW) - 1.0) * day).max(1e-3);
        // One directional light: the brightest, where a frame has the old place's and the new's.
        let sun = self
            .suns
            .iter()
            .filter(|(_, _, shown, layers)| shines(shown, *layers))
            .map(|(d, at, ..)| (d.color.to_linear().to_f32_array_no_alpha().map(|v| v.max(0.0) * d.illuminance * exposure), Vec3::from(at.back())))
            .filter(|(light, to)| luma(*light) > 0.0 && light.iter().all(|v| v.is_finite()) && to.is_finite())
            .max_by(|a, b| luma(a.0).total_cmp(&luma(b.0)));
        if let Some((light, to)) = sun {
            info.sun_light = light;
            info.sun_to = to.to_array();
            info.sun_cos = (if interior { INDOOR_DISC } else { DISC } * soft).min(45.0).to_radians().cos();
        }
        let preset = self.preset.as_ref().map_or(1.0, |p| p.scale.clamp(0.0, crate::environment_light::UNPAIRED_IBL_SCALE_MAX));
        if let Some(sky) = self.sky.as_deref() {
            if interior {
                let daylight = self.emittance.as_ref().map_or(0.0, |e| e.weather_daylight_luma);
                if let IblParams::Indoors { ambient, .. } = IblParams::from_sky_with_daylight(sky, daylight) {
                    let grey = super::settings::tuned("indoor-grey", INDOOR_GREY);
                    let hue = super::settings::tuned("room-hue", ROOM_HUE);
                    let own = |light: [f32; 3]| greyed(light, grey.min(1.0 - hue * (1.0 - blue(light))));
                    info.sun_light = own(info.sun_light);
                    let ambient = Vec3::from(own(ambient.to_array()));
                    let ambient = ambient * (INDOOR_IBL_SCALE * AMBIENT_MEAN * preset * super::settings::tuned("ambient", AMBIENT_SHARE));
                    info.ambient = floored(ambient, AMBIENT_FLOOR * super::settings::tuned("room-floor", 1.0)).to_array();
                }
            } else {
                info.flags |= INFO_SKY;
                let (_, _, night) = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation());
                dark = night;
                let (by_day, by_night) = (super::settings::tuned("sky", SKY_GAIN), super::settings::tuned("night-sky", NIGHT_SKY_GAIN));
                // How dark our own look shows the sky is not how little it sheds.
                let shown = self.looks.as_deref().and_then(|l| l.traced_ref()).map_or(1.0, |l| l.lighting.resolve(false, sky.sun_elevation()).sky);
                let preset = if shown > 0.0 { preset / shown } else { 1.0 };
                info.sky_scale = SKY_SHARE * preset * (by_day + (by_night - by_day) * night);
                let grey = super::settings::tuned("night-grey", NIGHT_GREY);
                let day_grey = super::settings::tuned("day-grey", DAY_GREY);
                info.ambient[0] = day_grey + (grey - day_grey) * night;
                info.shelter = SHELTER.map(|v| v * super::settings::tuned("shelter", 1.0));
                info.dusk_far = super::settings::tuned("dusk-far", DUSK_FAR).clamp(0.0, 1.0);
                let height = sky.sun_elevation();
                let red = sunset();
                let dusk = dusk_share(height) * (1.0 - deck);
                info.ambient[2] = if height >= 0.0 { dusk } else { -dusk };
                early = early_evening(height, sky.hour);
                let own = greyed(info.sun_light, grey * night);
                // Below the horizon it is the moon's.
                info.sun_light = own;
                if height >= 0.0 && (night <= 0.0 || red > 0.0) {
                    // Not under a closed deck, which would send the whole of it down as its own light.
                    let gain = 1.0 + (super::settings::tuned("low-sun-gain", LOW_SUN_GAIN) - 1.0) * low_share(height) * (1.0 - deck);
                    let low = |light, red: f32| low_sun(light, height, super::settings::tuned("low-sun", LOW_SUN_SHARE), red).map(|v| v * gain);
                    // Without the red the light of the last degrees is the pale one.
                    let (pale, deep) = (if night > 0.0 { own } else { low(own, 0.0) }, low(info.sun_light, red).map(|v| v * unfaded(height) * (1.0 + (SETTING_BRIGHT - 1.0) * low_share(height))));
                    info.sun_light = std::array::from_fn(|i| pale[i] + (deep[i] - pale[i]) * red);
                }
                let gain = super::settings::tuned("sun", SUN) * (1.0 + (super::settings::tuned("moonlight", MOONLIGHT).max(0.0) - 1.0) * night);
                info.sun_light = info.sun_light.map(|v| v * gain);
                glow_gain += (super::settings::tuned("night-glow", NIGHT_GLOW) - 1.0) * night;
            }
        }
        let shining = lamps.len();
        let lamps = chosen(lamps, eye.translation());
        Some(Seen { lamps, shining, info, glow_gain, bounce: by_day.bounce, night: dark, early })
    }
}

/// How the lamps' colours are made, by the tunes of this frame.
pub(super) struct Whites {
    /// The camera's balance; none where the lamps keep the game's colours.
    balance: Option<f32>,
    grey: f32,
}

impl Whites {
    pub(super) fn now() -> Self {
        use super::{kelvin::BALANCE, settings::tuned};
        Self { balance: (tuned("black-body", 1.0) > 0.0).then(|| tuned("balance", BALANCE)), grey: tuned("lamp-white", LAMP_WHITE) }
    }

    /// The light of a lamp, as bright: that of a hot body where it is one (kelvin.rs), else less coloured.
    pub(super) fn lamp(&self, light: [f32; 3], from: Source) -> [f32; 3] {
        match self.balance.and_then(|balance| super::kelvin::colour(light, from, balance)) {
            Some(hot) => hot.map(|v| v * luma(light)),
            None if self.balance.is_none() || pale(light, from) => greyed(light, self.grey),
            None => greyed(light, self.grey * tinted(light)),
        }
    }
}

/// How much colour a light lacks to be coloured on purpose, from none to all of it, and the share of `lamp-white` that is
/// left for one [observed: a white lamp's light with a tint lacks up to 0.8 of its weakest channel; glowing mushrooms',
/// Vault 21's orange and blue and red alarms lack 0.86 to 1, and were shown pink or white].
const COLOURED: (f32, f32, f32) = (0.8, 0.95, 0.25);
/// How far off the lamps' line (kelvin.rs `off_line`) a light is coloured on purpose, whatever it lacks: from not at all to
/// wholly [observed: radiation's green, glowing fungus and violet lie 0.065 to 0.16 off it, tubes' green tint and Dead
/// Money's yellow wall lamps up to 0.05].
const HUED: (f32, f32) = (0.05, 0.065);

/// Whether a light is a lamp's that shines green: an old tube or mercury lamp, whose white has a green tint, so it is
/// whitened as any other [observed: the green wall lamps of Dead Money's Villa made its plaster neon green]. What shines
/// green without a lamp, fungi and radiation, and red and blue lamps, alarms and signs, are coloured on purpose.
fn pale(light: [f32; 3], from: Source) -> bool {
    matches!(from, Source::Bulb | Source::Tube) && light[1] >= light[0].max(light[2])
}

/// The share of `lamp-white` that is for this light: less for one coloured on purpose, but not for a yellow one, which
/// turns lemon.
fn tinted(light: [f32; 3]) -> f32 {
    let most = light.into_iter().fold(f32::MIN_POSITIVE, f32::max);
    let rise = |from: f32, to: f32, x: f32| {
        let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let lacks = 1.0 - light.into_iter().fold(most, f32::min) / most;
    let yellow = rise(0.55, 0.8, light[0].min(light[1]) / most);
    let coloured = rise(COLOURED.0, COLOURED.1, lacks).max(rise(HUED.0, HUED.1, super::kelvin::off_line(light)));
    1.0 - (1.0 - COLOURED.2) * coloured * (1.0 - yellow)
}

/// `light` as bright, `share` of the way to grey.
pub(super) fn greyed(light: [f32; 3], share: f32) -> [f32; 3] {
    let l = luma(light);
    light.map(|v| v + (l - v) * share)
}

/// How low a sun at `degrees` is: 0 high, 1 at the horizon.
pub(super) fn low_share(degrees: f32) -> f32 {
    let (low, high) = LOW_SUN_HEIGHTS;
    let t = ((high - degrees) / (high - low)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// How many times brighter the sun at `degrees` is than the game's fading one, so that it fades from
/// [`SUN_FADES`] on.
fn unfaded(degrees: f32) -> f32 {
    let fade = |from: f32| (degrees.max(0.01).to_radians().sin() / from.sin()).min(1.0);
    fade(SUN_FADES.to_radians()) / fade(crate::sky::HORIZON_FADE)
}

/// How red sunrise and sunset are now, 0 to 1.
pub(super) fn sunset() -> f32 {
    super::settings::tuned("sunset", SUNSET).clamp(0.0, 1.0)
}

/// The sun's light at a height of `degrees`: as bright, warmer near the horizon and, by `sunset`, deep red
/// at it.
fn low_sun(light: [f32; 3], degrees: f32, share: f32, sunset: f32) -> [f32; 3] {
    let (red, gold) = SETTING_HEIGHTS;
    let sets = ((gold - degrees) / (gold - red)).clamp(0.0, 1.0) * sunset;
    let to: [f32; 3] = std::array::from_fn(|i| LOW_SUN[i] + (SETTING_SUN[i] - LOW_SUN[i]) * sets);
    let (share, scale) = (low_share(degrees) * share, luma(light) / luma(to));
    std::array::from_fn(|i| light[i] + (to[i] * scale - light[i]) * share)
}

/// How red the evening's own light is with the sun at `degrees`, 0 to 1.
pub(super) fn dusk_share(degrees: f32) -> f32 {
    sunset() * low_share(degrees) * (1.0 - degrees / DUSK_ENDS).clamp(0.0, 1.0)
}

/// How early in the evening it is, 0 to 1: not at all from the first of these heights of the sun in degrees down.
fn early_evening(degrees: f32, hour: f32) -> f32 {
    const HEIGHTS: (f32, f32) = (13.2, 15.7);
    if hour > 12.0 { ((degrees - HEIGHTS.0) / (HEIGHTS.1 - HEIGHTS.0)).clamp(0.0, 1.0) } else { 0.0 }
}

/// How far the dome has the colours of [`evening_dome`] with the sun at `degrees`: not at all unless path
/// tracing acts. All of them from the first of these heights in degrees down, none from the second up: over a blue sky
/// they make a lilac one.
pub(crate) fn evening_share(degrees: f32) -> f32 {
    const HEIGHTS: (f32, f32) = (10.0, 19.0);
    if super::on() { dusk_share(degrees) * (1.0 - fnv_world::sky::smoothstep(HEIGHTS.0, HEIGHTS.1, degrees)) } else { 0.0 }
}

/// The dome's colours round sunrise and sunset, by how far from the sun: about it, then on to opposite it,
/// where the sky is dark [design, by eye, after The Witcher 3's]. No lilac there:
/// what is left of the blue sky makes one of it. Linear, times the clear sky's own luma.
const EVENING_DOME: [[f32; 3]; 4] = [[1.75, 0.74, 0.1], [1.9, 0.46, 0.06], [1.55, 0.2, 0.1], [0.9, 0.14, 0.09]];
/// The last three once the red has come ([`evening_front`]): the lilac was most of the sky away from the sun, a
/// mustard yellow most of it toward the sun.
const EVENING_DEEP: [[f32; 3]; 3] = [[1.8, 0.22, 0.04], [1.6, 0.11, 0.03], [0.9, 0.13, 0.05]];
/// The first goes to the second as the sun, at this height (the sine), sinks to the horizon: a dark yellow is olive.
const EVENING_YELLOW_FROM: f32 = 0.08;
/// Where each of them goes to the next, in half turns from the sun.
const EVENING_TURNS: [(f32, f32); 3] = [(0.03, 0.12), (0.1, 0.3), (0.25, 0.55)];
/// The first and the last of these then: the yellow only close about the sun.
const EVENING_DEEP_TURNS: [(f32, f32); 2] = [(0.03, 0.07), (0.55, 0.95)];
/// That red rises from the horizon as the sun sinks from the second of these heights (the sines, 13 and 9.5 degrees) to
/// the first, and at the zenith with the sun so much lower: with the red of the light on the land, not before it.
const EVENING_COMES: (f32, f32) = (0.165, 0.225);
const EVENING_LATER: f32 = 0.04;

/// How far that red has come toward `dir` (sky.wesl `evening_front`, number for number).
pub(crate) fn evening_front(dir: bevy::math::Vec3, sun: bevy::math::Vec3) -> f32 {
    let height = sun.normalize().y + EVENING_LATER * dir.normalize().y.max(0.0);
    1.0 - fnv_world::sky::smoothstep(EVENING_COMES.0, EVENING_COMES.1, height)
}

/// The clear sky's light `own` toward `dir` with `share` of those colours (sky.wesl `evening_dome`, number
/// for number).
pub(crate) fn evening_dome(own: bevy::math::Vec3, dir: bevy::math::Vec3, sun: bevy::math::Vec3, share: f32) -> bevy::math::Vec3 {
    use fnv_world::sky::smoothstep;
    if share <= 0.0 {
        return own;
    }
    let sun = sun.normalize();
    let away = dir.normalize().dot(sun).clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
    let front = evening_front(dir, sun);
    let [yellow, orange, red, far] = EVENING_DOME.map(bevy::math::Vec3::from_array);
    let [deep_orange, deep_red, deep_far] = EVENING_DEEP.map(bevy::math::Vec3::from_array);
    let (orange, red, far) = (orange.lerp(deep_orange, front), red.lerp(deep_red, front), far.lerp(deep_far, front));
    let [first_turn, turn, last] = EVENING_TURNS.map(|(from, to)| smoothstep(from, to, away));
    let [deep_first, deep_last] = EVENING_DEEP_TURNS.map(|(from, to)| smoothstep(from, to, away));
    let (first_turn, last) = (first_turn + (deep_first - first_turn) * front, last + (deep_last - last) * front);
    let first = orange.lerp(yellow, smoothstep(0.0, EVENING_YELLOW_FROM, sun.y));
    let colour = first.lerp(orange, first_turn).lerp(red, turn).lerp(far, last);
    own.lerp(colour * luma(own.to_array()), share)
}

/// The far haze round sunrise and sunset, linear, as bright: as given unless path tracing acts.
pub(crate) fn dusk_haze(haze: [f32; 3], degrees: f32) -> [f32; 3] {
    if !super::on() {
        return haze;
    }
    let (share, l) = (DUSK_HAZE * dusk_share(degrees), luma(haze));
    std::array::from_fn(|i| haze[i] + (DUSK_LIGHT[i] * l - haze[i]) * share)
}

/// The sky's glow round sunrise and sunset, (horizon, arch), linear: as given unless path tracing acts.
pub(crate) fn dusk(horizon: [f32; 3], arch: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    if !super::on() {
        return (horizon, arch);
    }
    let share = sunset();
    let toward = |light: [f32; 3], to: [f32; 3], left: f32| {
        let scale = luma(light) / luma(to) * left;
        std::array::from_fn(|i| light[i] + (to[i] * scale - light[i]) * share)
    };
    (toward(horizon, DUSK_HORIZON, DUSK_BRIGHT), toward(arch, DUSK_ARCH, DUSK_ARCH_LEFT))
}

/// The linear colour of a cloud layer with the sun at a height of `degrees`: `cloud` itself unless
/// path tracing acts; else in the colour of the low sun that lights it and dimmer, but not at night.
pub(crate) fn cloud_light(cloud: [f32; 3], degrees: f32) -> [f32; 3] {
    if !super::on() || degrees <= CLOUD_DARK {
        return cloud;
    }
    let lit = (1.0 - degrees / CLOUD_DARK).clamp(0.0, 1.0);
    let low = lit * low_share(degrees);
    low_sun(cloud, at_the_clouds(degrees), lit * super::settings::tuned("cloud-sun", CLOUD_LOW_SUN), sunset()).map(|v| v * (1.0 + (CLOUD_LOW_BRIGHT - 1.0) * low))
}

/// A layer's colours by the time of day (JIP `SetWeatherRGBColor`'s, in place of the weather's own).
type CloudColors = [[Option<[u8; 3]>; 6]; 4];

/// The colours `given` with the day's at high noon as well, where the weather left layer `layer`'s black there: 48 of
/// FalloutNV.esm's 63 weathers have such a layer [observed: PNAM], and its flat clouds went black toward noon in a
/// bright sky (gWastelandCloudy). `None` where nothing is to mend, and unless path tracing acts.
pub(crate) fn unset_noon(weather: &fnv_world::sky::Weather, layer: usize, given: Option<&CloudColors>) -> Option<CloudColors> {
    use fnv_world::sky::TimeOfDay::{Day, HighNoon};
    if !super::on() || given.and_then(|g| g.get(layer)?[HighNoon as usize]).is_some() {
        return None;
    }
    let own = weather.cloud_colors.get(layer)?;
    let day = given.and_then(|g| g[layer][Day as usize]).or(own.get(Day as usize).copied())?;
    let unset = *own.get(HighNoon as usize)? == [0; 3] && day != [0; 3];
    unset.then(|| {
        let mut colors = given.copied().unwrap_or_default();
        colors[layer][HighNoon as usize] = Some(day);
        colors
    })
}

/// The linear colour of a room's fog, the cell's colour grade `grade`: `fog` itself unless path tracing acts. The grade rests
/// then, but its tint is a part of what the room's air looks like, so the fog has it.
pub(crate) fn indoor_air(fog: [f32; 3], grade: Option<&fnv_world::imagespace::Cinematic>) -> [f32; 3] {
    if !super::on() {
        return fog;
    }
    let share = super::settings::tuned("indoor-air", INDOOR_AIR) * dim_gain(fog);
    let greener = green_step(fog);
    let tint = (1.0 - super::settings::game_grade()) * super::settings::tuned("air-tint", 1.0);
    let fog = grade.map_or(fog, |g| in_grade(fog, g, tint));
    let keeps = (super::settings::tuned("air-hue", AIR_HUE) + GREEN_HUE * greener) * (1.0 - violet(fog));
    super::places::now().dye(greyed(fog, super::settings::tuned("indoor-grey", INDOOR_GREY).min(1.0 - keeps)).map(|v| v.max(0.0) * share))
}

/// How strongly green a room's fog of this linear colour is, 0 to 1 ([`GREEN`]), times [`GREEN_FOG`]. 0 unless path tracing acts.
fn green_step([r, g, b]: [f32; 3]) -> f32 {
    if !super::on() || g <= 0.0 {
        return 0.0;
    }
    let ((weak, strong), (even, over)) = GREEN;
    let is = fnv_world::sky::smoothstep(weak, strong, 1.0 - r.min(b) / g) * fnv_world::sky::smoothstep(even, over, 1.0 - r.max(b) / g);
    is * super::settings::tuned("green-fog", GREEN_FOG).max(0.0)
}

/// A cell's ambient light and half of its directional one, as the game lights a surface by them at the middle.
fn own_light(cell: &CellLighting) -> f32 {
    luma(cell.ambient.map(f32::from)) + 0.5 * luma(cell.directional.map(f32::from))
}

/// How far a cell is meant to be dark by its own light and its fog, 0 to 1 ([`DARK_ROOM`], [`PALE_FOG`]).
fn meant_dark(cell: &CellLighting) -> f32 {
    let fog = if crate::sky::interior_fog_active(*cell) { luma(cell.fog_color.map(f32::from)) } else { 0.0 };
    (1.0 - fnv_world::sky::smoothstep(DARK_ROOM.0, DARK_ROOM.1, own_light(cell))) * (1.0 - fnv_world::sky::smoothstep(PALE_FOG.0, PALE_FOG.1, fog))
}

/// The stops the picture of the room the camera is in is brighter by: less than 0 in a dark one without a window ([`DARK_ROOMS`]).
pub(crate) fn room_stops(sky: Option<&crate::sky::SkyState>, emittance: Option<&crate::emittance::EmittanceState>) -> f32 {
    let (true, Some(sky)) = (super::on(), sky) else { return 0.0 };
    let Some(cell) = sky.interior.as_ref() else { return 0.0 };
    if emittance.is_some_and(|e| e.windows_daylight(sky).is_some()) {
        return 0.0;
    }
    -super::settings::tuned("dark-rooms", DARK_ROOMS).max(0.0) * meant_dark(cell)
}

/// How much more than its hue the lamps' light takes in it.
pub(super) fn green_tint(fog: [f32; 3]) -> f32 {
    GREEN_TINT * green_step(fog)
}

/// How many times [`INDOOR_AIR`] a room's fog of this linear colour shines ([`DIM_FOG`]).
fn dim_gain(fog: [f32; 3]) -> f32 {
    (DIM_FOG.0 / luma(fog).max(1e-6)).powf(DIM_FOG.1).clamp(INDOOR_AIR_BOUNDS.0, INDOOR_AIR_BOUNDS.1)
}

/// A linear colour in the hue a colour grade gives it (imagespace.wesl: saturation and tint, on display values), as bright as
/// before; `share` of it.
fn in_grade(color: [f32; 3], grade: &fnv_world::imagespace::Cinematic, share: f32) -> [f32; 3] {
    let shown = Srgba::from(LinearRgba::rgb(color[0], color[1], color[2]));
    let shown = [shown.red, shown.green, shown.blue];
    let l = luma(shown);
    let [r, g, b]: [f32; 3] = std::array::from_fn(|i| {
        let v = (l + (shown[i] - l) * grade.saturation).max(0.0);
        v + (l * grade.tint[i] - v) * grade.tint_amount.clamp(0.0, 1.0)
    });
    let graded = LinearRgba::from(Srgba::rgb(r, g, b));
    let graded = [graded.red, graded.green, graded.blue];
    let bright = luma(graded);
    if bright <= 1e-7 {
        return color;
    }
    let gain = luma(color) / bright;
    std::array::from_fn(|i| color[i] + (graded[i] * gain - color[i]) * share)
}

/// How far a light of this linear colour is a blue or a violet one, 0 to 1 ([`BLUE`]).
fn blue([r, g, b]: [f32; 3]) -> f32 {
    fnv_world::sky::smoothstep(BLUE.0, BLUE.1, (b - g) / r.max(g).max(b).max(1e-6))
}

/// How far it is a violet one, 0 to 1 ([`VIOLET`]).
pub(super) fn violet(light: [f32; 3]) -> f32 {
    let [r, g, b] = light;
    let between = if b > r { (g - r) / (b - r) } else { 0.0 };
    blue(light) * (1.0 - fnv_world::sky::smoothstep(VIOLET.0, VIOLET.1, between))
}

/// Render world: `pt_info`, `pt_lamps` and `pt_sky` (contract.wgsl group 1), written in
/// [`TablesReady`].
#[derive(Resource, Default)]
pub(crate) struct LightTable {
    made: Option<Made>,
    /// The words the buffers hold.
    info_words: Vec<u32>,
    lamp_words: Vec<u32>,
    glow_gain: f32,
    bounce: f32,
    night: f32,
    early: f32,
    watch: super::steps::Steps,
    /// Goes up when the light changed at once.
    pub(super) steps: u32,
    spent: std::time::Duration,
}

struct Made {
    info: Buffer,
    lamps: Buffer,
    /// Black, until the first sky.
    no_sky: (TextureView, Sampler),
    sky: Option<(TextureView, Sampler)>,
}

/// How much of a room's ambient light reaches a place in it, and outdoors of the light under cover, about: the light
/// cache's cells are without both.
const AMBIENT_TAKEN: f32 = 0.7;
const SHELTER_TAKEN: f32 = 0.5;

/// See [`LightTable::shade_of`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum ShadeOf {
    /// `fill`: the brightness of the light no cell of the light cache holds.
    Room { fill: f32 },
    /// `dusk`, `night`: how much it is sunrise or sunset, and night, 0 to 1; `early`: [`early_evening`].
    Land { dusk: f32, early: f32, night: f32, fill: f32 },
}

impl LightTable {
    /// What shadow contrast goes by in this place.
    pub(super) fn shade_of(&self) -> ShadeOf {
        let word = |i: usize| self.info_words.get(i).copied();
        let ambient = [12, 13, 14].map(|i| f32::from_bits(word(i).unwrap_or(0)));
        match word(11) {
            Some(flags) if flags & INFO_SKY == 0 => ShadeOf::Room { fill: AMBIENT_TAKEN * luma(ambient) },
            // Outdoors the third word is the dusk's share, less than nothing after sunset (`Info::ambient`). Its first
            // half is the late afternoon, whose sun still lights the land.
            _ => ShadeOf::Land { dusk: ambient[2].abs(), early: self.early, night: self.night, fill: SHELTER_TAKEN * luma([16, 17, 18].map(|i| f32::from_bits(word(i).unwrap_or(0)))) },
        }
    }

    pub(crate) fn info(&self) -> Option<&Buffer> {
        self.made.as_ref().map(|m| &m.info)
    }

    pub(crate) fn lamps(&self) -> Option<&Buffer> {
        self.made.as_ref().map(|m| &m.lamps)
    }

    pub(crate) fn sky(&self) -> Option<(TextureView, Sampler)> {
        self.made.as_ref().map(|m| m.sky.clone().unwrap_or_else(|| m.no_sky.clone()))
    }

    /// The share of the bounced light's strength here.
    pub(super) fn bounce(&self) -> f32 {
        self.bounce
    }

    /// How many times brighter a glowing surface is to a ray now.
    pub(super) fn glow_gain(&self) -> f32 {
        self.glow_gain
    }
}

/// The words of `pt_info` and `pt_lamps` with positions from `origin`.
fn words(seen: &Seen, origin: Vec3, sky_there: bool) -> (Vec<u32>, Vec<u32>) {
    let mut info = Info { origin: origin.to_array(), lamp_count: seen.lamps.len() as u32, ..seen.info };
    if !sky_there {
        // The black stand-in is read until the sky's first cube.
        info.sky_scale = 0.0;
    }
    let lamps = seen.lamps.iter().flat_map(|l| Lamp { position: (Vec3::from(l.position) - origin).to_array(), ..*l }.words()).collect();
    (info.words().to_vec(), lamps)
}

fn make(device: &RenderDevice, queue: &RenderQueue) -> Made {
    let buffer = |label, words: usize| {
        device.create_buffer(&BufferDescriptor { label: Some(label), size: words as u64 * 4, usage: BufferUsages::STORAGE | BufferUsages::COPY_DST, mapped_at_creation: false })
    };
    let texture = device.create_texture_with_data(
        queue,
        &TextureDescriptor {
            label: Some("pt_no_sky"),
            size: Extent3d { width: 1, height: 1, depth_or_array_layers: 6 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        },
        Default::default(),
        &[0; 24],
    );
    let view = texture.create_view(&TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    Made { info: buffer("pt_info", INFO_WORDS), lamps: buffer("pt_lamps", MOST_LAMPS * LAMP_WORDS), no_sky: (view, device.create_sampler(&SamplerDescriptor::default())), sky: None }
}

/// Marks the lamps that moved, are new or changed by a tenth since the frame before (both in the order
/// of their ids): the air's average (fog.wgsl) follows them faster.
fn quick(before: &[Lamp], now: &mut [Lamp]) {
    for lamp in now {
        let same = before.binary_search_by_key(&lamp.id, |l| l.id).is_ok_and(|i| {
            let old = &before[i];
            Vec3::from(old.position).distance_squared(Vec3::from(lamp.position)) < 1.0 && (luma(old.light) - luma(lamp.light)).abs() <= 0.1 * luma(lamp.light) && old.direction == lamp.direction
        });
        if !same {
            lamp.flags |= layout::LAMP_QUICK;
        }
    }
}

fn extract(mut seen: ResMut<Seen>, mut table: ResMut<LightTable>, clouds: Res<super::sky::Overhead>, lights: Extract<Lights>) {
    let started = std::time::Instant::now();
    let mut now = lights.seen(clouds.deck()).unwrap_or_default();
    // A deck that closes changes the sun, its own light and the sky: the watch knows it by its level alone, or
    // the light cache would start over for each.
    let clear = now.info;
    if now.info.flags & INFO_SKY != 0 {
        now.info.ambient[1] = clouds.light(luma(now.info.sun_light), now.info.sun_to[1]);
        now.info.sun_light = now.info.sun_light.map(|v| v * clouds.sun_left());
    }
    quick(&seen.lamps, &mut now.lamps);
    *seen = now;
    (table.glow_gain, table.bounce, table.night, table.early) = (seen.glow_gain, seen.bounce, seen.night, seen.early);
    let eye = lights.camera.single().map_or(Vec3::ZERO, |(at, ..)| at.translation());
    table.steps += u32::from(table.watch.step(&clear, &seen.lamps, seen.glow_gain, clouds.level(), eye.to_array()));
    table.spent = started.elapsed();
}

fn prepare(world: &mut World) {
    let started = std::time::Instant::now();
    let sky = super::sky::seen(world).or_else(|| crate::physical_ibl::traced_sky(world));
    let origin = world.get_resource::<SceneOrigin>().copied().unwrap_or_default().0;
    let (info, lamps) = words(world.resource::<Seen>(), origin, sky.is_some());
    let (device, queue) = (world.resource::<RenderDevice>().clone(), world.resource::<RenderQueue>().clone());
    let mut table = world.resource_mut::<LightTable>();
    let table = &mut *table;
    let made = table.made.get_or_insert_with(|| make(&device, &queue));
    if made.sky.as_ref().map(|s| s.0.id()) != sky.as_ref().map(|s| s.0.id()) {
        made.sky = sky;
    }
    if table.info_words != info {
        queue.write_buffer(&made.info, 0, &layout::bytes(&info));
        table.info_words = info;
    }
    if table.lamp_words != lamps {
        if !lamps.is_empty() {
            queue.write_buffer(&made.lamps, 0, &layout::bytes(&lamps));
        }
        table.lamp_words = lamps;
    }
    table.spent += started.elapsed();
}

/// The aid's line, every [`SAID_EVERY`] frames: what the tables hold and what they cost.
fn say(mut materials: ResMut<MaterialTable>, lights: Res<LightTable>, seen: Res<Seen>, raster: Query<(), With<bevy::pbr::ExtractedPointLight>>, mut told: Local<(u32, [std::time::Duration; 4])>) {
    let (frames, [rows, rows_most, lamps, lamps_most]) = &mut *told;
    let spent = std::mem::take(&mut materials.spent);
    (*rows, *rows_most, *lamps, *lamps_most) = (*rows + spent, (*rows_most).max(spent), *lamps + lights.spent, (*lamps_most).max(lights.spent));
    *frames += 1;
    if *frames < SAID_EVERY {
        return;
    }
    let (held, shown, waiting) = materials.counts();
    let lamped = materials.lamped_rows();
    let i = &seen.info;
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    info!(
        "path tracing: tables: {held} materials ({lamped} glow for a lamp), {shown} textures ({waiting} waited for), {} lamps of {} (the raster has {} in view), sun {:?} toward {:?}, ambient {:?}, sky {} x {:.2}; CPU a frame: materials {:.3} ms (most {:.3}), lights {:.3} ms (most {:.3})",
        seen.lamps.len(), seen.shining, raster.iter().len(), i.sun_light, i.sun_to, i.ambient, i.flags & INFO_SKY, i.sky_scale,
        ms(*rows) / f64::from(*frames), ms(*rows_most), ms(*lamps) / f64::from(*frames), ms(*lamps_most),
    );
    *told = default();
}

const SAID_EVERY: u32 = 300;

pub(super) fn build(app: &mut App) {
    app.init_resource::<super::lamp_source::LampSources>().add_systems(Last, super::lamp_source::judge.run_if(super::kept));
    app.add_systems(Last, super::lamp_source::hide_cones.after(super::lamp_source::judge).run_if(super::asked));
    app.init_resource::<super::shine::Shines>().add_systems(Last, (super::shine::judge, super::shine::hang).chain().after(super::lamp_source::judge).run_if(super::on));
    app.add_systems(Last, super::shine::take_down.run_if(not(super::on)));
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Seen>()
        .init_resource::<LightTable>()
        .add_systems(ExtractSchedule, extract.after(super::sky::extract).run_if(super::on))
        .add_systems(Render, prepare.run_if(super::on).in_set(RenderSystems::PrepareResources).in_set(TablesReady));
    if super::settings::aid_asks() {
        render_app.add_systems(Render, say.run_if(super::on).in_set(RenderSystems::Cleanup));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_fire_outdoors_keeps_more_of_its_light_than_a_barrels() {
        assert_eq!(fire_share(OUTDOOR_FIRE, 1200.0), OUTDOOR_FIRE);
        assert_eq!(fire_share(OUTDOOR_FIRE, FIRE_RANGE), OUTDOOR_FIRE);
        let campfire = fire_share(OUTDOOR_FIRE, 300.0);
        assert!((1.0..SMALL_FIRE).contains(&campfire), "{campfire}");
        assert_eq!(fire_share(OUTDOOR_FIRE, 10.0), SMALL_FIRE);
        assert_eq!(fire_share(2.0, 10.0), 2.0, "the tune's");
    }

    /// The mushrooms' orange light was pink, and Vault 21's nearly white.
    #[test]
    fn a_light_coloured_on_purpose_keeps_its_colour_and_a_tint_goes() {
        let linear = |c: [u8; 3]| c.map(|v| ((v as f32 / 255.0 + 0.055) / 1.055).powf(2.4));
        for c in [[255, 128, 0], [237, 121, 16], [255, 0, 0], [0, 155, 206]] {
            assert!((tinted(linear(c)) - COLOURED.2).abs() < 0.01, "{c:?}: {}", tinted(linear(c)));
        }
        // The temple's fill, a greenish white, a lemon yellow, white.
        for c in [[85, 134, 174], [171, 182, 107], [201, 207, 0], [255, 255, 255]] {
            assert!(tinted(linear(c)) > 0.95, "{c:?}: {}", tinted(linear(c)));
        }
        let whites = Whites { balance: Some(crate::path_tracing::kelvin::BALANCE), grey: LAMP_WHITE };
        let [r, g, b] = whites.lamp(linear([255, 128, 0]), Source::Unknown);
        assert!((0.2..0.4).contains(&(g / r)) && b / r < 0.1, "an orange, not a pink: {r} {g} {b}");
    }

    /// Street lights' lights hung in the air beside the pole.
    #[test]
    fn a_light_moved_up_into_its_lamp_lights_the_ground_as_before() {
        // As a ray gets it (light.wgsl `pt_lamp_natural`).
        let gets = |gain: f32, range: f32, d: f32| {
            let u = (d / range).powi(2);
            gain * (1.0 - u * u).max(0.0).powi(2) * 0.1222 / (u + 0.01)
        };
        for (range, lift) in [(512.0, 222.0), (350.0, 340.0), (636.0, 286.0)] {
            let (gain, far) = lifted(2.0, range, lift);
            let (was, is) = (gets(2.0, range, 0.5 * range), gets(gain, far, 0.5 * range + lift));
            assert!((is / was - range / far).abs() < 1e-3 && far == range + lift && (2.0..10.0).contains(&gain), "{range} {lift}: {was} {is} {gain}");
            // All that falls on flat ground, ring by ring.
            let ground = |gain: f32, range: f32, high: f32| (0..400).map(|r| r as f32 * 4.0).map(|r| gets(gain, range, high.hypot(r)) * high / high.hypot(r).max(1.0) * r * if high.hypot(r) < range { 1.0 } else { 0.0 }).sum::<f32>();
            let more = ground(gain, far, 0.5 * range + lift) / ground(2.0, range, 0.5 * range);
            assert!((1.0..1.75).contains(&more), "{range} {lift}: {more} times the light on the ground");
        }
        assert_eq!(lifted(2.0, 512.0, 0.0), (2.0, 512.0));
    }

    fn lamp(id: u32, x: f32, light: f32) -> Lamp {
        Lamp { position: [x, 0.0, 0.0], range: 500.0, light: [light; 3], radius: 4.0, direction: [0.0, -1.0, 0.0], cos_outer: POINT, cos_inner: 1.0, flags: 0, id }
    }

    #[test]
    fn a_room_without_light_of_its_own_is_dark_but_not_black() {
        let saloon = Vec3::new(0.00486, 0.00505, 0.00616);
        assert_eq!(floored(saloon, AMBIENT_FLOOR), saloon, "a room with a fill keeps it");
        let mine = floored(Vec3::new(0.00073, 0.00071, 0.0007), AMBIENT_FLOOR);
        assert!((luma(mine.to_array()) - AMBIENT_FLOOR).abs() < 1e-6 && mine.max_element() - mine.min_element() < 1e-4, "{mine}");
        assert_eq!(floored(Vec3::ZERO, 0.0), Vec3::ZERO);
    }

    #[test]
    fn the_eye_opens_further_only_in_a_traced_room() {
        assert_eq!((dark_eyes(true, 40.0), dark_eyes(false, -30.0), night_sights()), (None, None, 1.0), "off");
        crate::path_tracing::test_as(false, || {
            assert_eq!((dark_eyes(true, 40.0), dark_eyes(false, 40.0)), (Some(DARK_EYES), None));
            assert_eq!(dark_eyes(false, -30.0), Some(NIGHT_EYES), "a dark desert");
            assert!(night_sights() > 2.0, "under a sky as bright as before");
        });
        crate::path_tracing::test_as(true, || assert_eq!(dark_eyes(true, 40.0), None, "refused"));
    }

    #[test]
    fn a_rooms_air_is_nearly_grey_and_thin_only_with_path_tracing() {
        let violet = [0.02, 0.015, 0.06];
        assert_eq!(indoor_air(violet, None), violet, "off: the cell's own");
        crate::path_tracing::test_as(false, || {
            let air = indoor_air(violet, None);
            assert!((luma(air) - INDOOR_AIR * dim_gain(violet) * luma(violet)).abs() < 1e-6);
            assert!(air[2] / air[1] < 1.35 && violet[2] / violet[1] > 3.9);
        });
        assert_eq!(greyed(violet, 0.0), violet);
    }

    #[test]
    fn a_rooms_fog_keeps_its_colour_unless_it_is_violet() {
        // The fogs of the Remnants bunker, an abandoned shack, Vault 22 and the Sierra Madre's clinic; then of the saloon and
        // the Gala's cellar.
        let own = [[214, 234, 237], [72, 70, 55], [63, 70, 40], [15, 33, 47]];
        let violet = [[55, 55, 94], [40, 40, 53]];
        crate::path_tracing::test_as(false, || {
            for fog in own.map(|c| c.map(fnv_world::sky::srgb_to_linear)) {
                let (air, own) = (indoor_air(fog, None), greyed(fog, 1.0 - AIR_HUE - GREEN_HUE * green_step(fog)).map(|v| v.max(0.0) * INDOOR_AIR * dim_gain(fog)));
                assert!((0..3).all(|i| (air[i] - own[i]).abs() < 1e-6), "{fog:?}: {air:?}");
                assert!(air[2].max(air[1]).max(air[0]) / luma(air) >= fog[2].max(fog[1]).max(fog[0]) / luma(fog), "{fog:?}: {air:?}");
            }
            for fog in violet.map(|c| c.map(fnv_world::sky::srgb_to_linear)) {
                let (air, grey) = (indoor_air(fog, None), greyed(fog, INDOOR_GREY).map(|v| v * INDOOR_AIR * dim_gain(fog)));
                assert!((0..3).all(|i| (air[i] - grey[i]).abs() < 1e-6), "{fog:?}: {air:?}");
            }
        });
    }

    #[test]
    fn only_a_strongly_green_fog_is_a_step_greener() {
        let fog = |c: [u8; 3]| c.map(fnv_world::sky::srgb_to_linear);
        assert_eq!(green_tint(fog([63, 70, 40])), 0.0, "off");
        crate::path_tracing::test_as(false, || {
            // Vault 22 and a cave of Zion's.
            for c in [[63, 70, 40], [32, 53, 36]] {
                assert!((green_tint(fog(c)) - GREEN_TINT * GREEN_FOG).abs() < 0.04, "{c:?}: {}", green_tint(fog(c)));
            }
            // Vault 34, the Westside's shops, the general store, the bunker, a shack, Big MT's weather station, the Divide's cave and
            // temple, the saloon.
            for c in [[54, 57, 34], [177, 183, 106], [69, 69, 50], [214, 234, 237], [72, 70, 55], [80, 57, 41], [32, 36, 28], [43, 54, 39], [55, 55, 94], [0, 0, 0]] {
                assert_eq!(green_tint(fog(c)), 0.0, "{c:?}");
            }
        });
    }

    #[test]
    fn a_room_is_meant_dark_by_its_own_light() {
        let cell = |ambient, directional| CellLighting {
            ambient,
            directional,
            fog_color: [0; 3],
            fog_near: 0.0,
            fog_far: 0.0,
            directional_rotation_xy: 0,
            directional_rotation_z: 0,
            directional_fade: 1.0,
            fog_clip_dist: 0.0,
            fog_power: 1.0,
        };
        // Vault 22, Big MT's hologram room and the prison; then the Remnants bunker, the Divide's temple and Vault 34.
        for (a, d) in [([28, 28, 36], [44, 44, 20]), ([10, 35, 47], [23, 30, 21]), ([24, 35, 41], [18, 21, 27])] {
            assert_eq!(meant_dark(&cell(a, d)), 1.0, "{a:?}");
        }
        for (a, d) in [([41, 46, 65], [32, 30, 21]), ([26, 35, 40], [57, 53, 34]), ([83, 83, 33], [46, 46, 46])] {
            assert_eq!(meant_dark(&cell(a, d)), 0.0, "{a:?}");
        }
        // The lobby's light is as dark, but its fog is pale.
        let lobby = CellLighting { fog_color: [134, 134, 128], fog_near: 64.0, fog_far: 6500.0, ..cell([31, 31, 45], [32, 30, 21]) };
        assert_eq!(meant_dark(&lobby), 0.0);
        assert_eq!(room_stops(None, None), 0.0);
    }

    #[test]
    fn a_dark_fog_shines_more_of_itself_than_a_bright_one() {
        // The Lonesome Road's cave, a shack and the Remnants bunker.
        let [cave, shack, bunker] = [[32, 36, 28], [72, 70, 55], [214, 234, 237]].map(|c| INDOOR_AIR * dim_gain(c.map(fnv_world::sky::srgb_to_linear)));
        assert!(cave > 1.8 && (shack - 1.4).abs() < 0.05 && (bunker - 0.7).abs() < 0.05, "{cave} {shack} {bunker}");
        assert!(dim_gain([0.0; 3]).is_finite());
    }

    #[test]
    fn a_rooms_fog_has_the_tint_of_its_grade_and_is_as_bright() {
        let fog = [54, 73, 73].map(fnv_world::sky::srgb_to_linear);
        let grade = fnv_world::imagespace::Cinematic { saturation: 1.45, tint: [0.35, 0.46, 0.49], tint_amount: 0.6, ..Default::default() };
        assert_eq!(indoor_air(fog, Some(&grade)), fog, "off: the cell's own");
        crate::path_tracing::test_as(false, || {
            let (air, plain) = (indoor_air(fog, Some(&grade)), indoor_air(fog, None));
            assert!((luma(air) / luma(plain) - 1.0).abs() < 1e-3 && air[2] / air[0] > 1.1 * plain[2] / plain[0], "{air:?} {plain:?}");
            assert_eq!(indoor_air(fog, Some(&Default::default())).map(|v| (v * 1e5).round()), plain.map(|v| (v * 1e5).round()), "a grade that changes nothing");
        });
    }

    #[test]
    fn the_low_sun_reddens_the_clouds_only_with_path_tracing() {
        let sun = [3.0, 2.0, 1.4];
        assert_eq!(evening_clouds(sun, 3.0), sun);
        crate::path_tracing::test_as(false, || {
            assert_eq!((evening_clouds(sun, 40.0), evening_clouds(sun, -20.0)), (sun, sun));
            for height in [4.0, 0.0, -3.0] {
                let red = evening_clouds(sun, height);
                assert!(red[1] < 0.25 * red[0] && red[2] < 0.1 * red[0] && luma(red) < 0.85 * luma(sun), "{height}: {red:?}");
            }
            assert!(luma(evening_clouds(sun, -4.0)) < 0.15 * luma(evening_clouds(sun, 1.0)), "gone with the sun");
            let blue = [0.2, 0.3, 0.6];
            assert_eq!((evening_cloud_shade(blue, 40.0), evening_cloud_shade(blue, -20.0)), (blue, blue));
            let shade = evening_cloud_shade(blue, 8.0);
            assert!(shade[0] > 1.5 * shade[2] && luma(shade) < luma(blue), "{shade:?}");
        });
    }

    /// By the sun's height over the land: the clouds are red with it, gold a little later and white by the time the
    /// land has daylight; they lose the red before the land does, and keep it longer when the sun goes down.
    #[test]
    fn the_clouds_turn_with_the_land_and_the_sky() {
        crate::path_tracing::test_as(false, || {
            let white = [1.0; 3];
            let warmth = |c: [f32; 3]| c[2] / c[0];
            let land = |height: f32| warmth(low_sun(white, height, LOW_SUN_SHARE, 1.0));
            let cloud = |height: f32| warmth(evening_clouds(white, height));
            assert!(cloud(4.0) < 0.1 && cloud(8.0) < 0.1, "red with a low sun");
            assert!((0.45..0.8).contains(&cloud(19.0)), "gold once the dome is blue: {}", cloud(19.0));
            assert!(cloud(25.0) > 0.9 && evening_cloud_shade([0.2, 0.3, 0.6], 18.0) == [0.2, 0.3, 0.6], "then white, their shade the sky's");
            for height in 9..29 {
                let height = height as f32;
                assert!(cloud(height) >= land(height), "{height}: {} {}", cloud(height), land(height));
                assert!(cloud(height) - land(height) < 0.2, "{height}: but not far from it");
                assert!(cloud(height + 1.0) >= cloud(height), "{height}: one way only");
            }
        });
    }

    #[test]
    fn the_evening_dome_is_the_shader_s() {
        let shader: String = include_str!("../sky.wesl").split_whitespace().collect();
        for (name, c) in ["YELLOW", "ORANGE", "RED", "FAR", "DEEP_ORANGE", "DEEP_RED", "DEEP_FAR"].into_iter().zip(EVENING_DOME.into_iter().chain(EVENING_DEEP)) {
            let line = format!("constEVENING_{name}:vec3<f32>=vec3<f32>({},{},{});", c[0], c[1], c[2]);
            assert!(shader.contains(&line), "{line}");
        }
        let air: String = include_str!("../physical_aerial_lut.wesl").split_whitespace().collect();
        let steps = [
            format!("smoothstep(0.0,{EVENING_YELLOW_FROM:?},"),
            format!("+{EVENING_LATER:?}*max("),
            format!("smoothstep({:?},{:?},height)", EVENING_COMES.0, EVENING_COMES.1),
            format!("smoothstep({:?},{:?},away),front)", EVENING_DEEP_TURNS[0].0, EVENING_DEEP_TURNS[0].1),
            format!("smoothstep({:?},{:?},away),front)", EVENING_DEEP_TURNS[1].0, EVENING_DEEP_TURNS[1].1),
        ];
        for step in steps {
            assert!(shader.contains(&step) && air.contains(&step), "{step}");
        }
        for (from, to) in EVENING_TURNS {
            assert!(shader.contains(&format!("smoothstep({from:?},{to:?},away)")), "{from} {to}");
            assert!(air.contains(&format!("smoothstep({from:?},{to:?},away)")), "the air's: {from} {to}");
        }
        for c in EVENING_DOME.into_iter().chain(EVENING_DEEP) {
            assert!(air.contains(&format!("vec3<f32>({},{},{})", c[0], c[1], c[2])), "the air's: {c:?}");
        }
    }

    #[test]
    fn the_evening_sky_goes_from_yellow_to_a_dark_red_only_with_path_tracing() {
        use bevy::math::Vec3;
        assert_eq!(evening_share(3.0), 0.0);
        crate::path_tracing::test_as(false, || {
            assert!(evening_share(3.0) > 0.9 && evening_share(40.0) == 0.0 && evening_share(-20.0) == 0.0);
            let (own, sun) = (Vec3::new(0.3, 0.3, 0.4), Vec3::new(1.0, 0.1, 0.0));
            assert_eq!(evening_dome(own, Vec3::X, sun, 0.0), own);
            let [near, side, far] = [Vec3::X, Vec3::new(0.5, 0.2, 0.8), Vec3::NEG_X].map(|dir| evening_dome(own, dir, sun, 1.0));
            let set = evening_dome(own, Vec3::X, Vec3::X, 1.0);
            assert!(set.y < 0.3 * set.x, "red where it went down {set}");
            assert!(near.y > 0.4 * near.x && near.z < 0.1 * near.x, "yellow {near}");
            assert!(side.y < 0.3 * side.x && side.z < 0.3 * side.x, "red {side}");
            assert!(far.x > 5.0 * far.y.max(far.z) && luma(far.to_array()) < 0.4 * luma(near.to_array()), "dark red {far}");
            // From 19:15 on no lilac and no pink: green is never clearly the least of the three.
            for dir in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::NEG_X, Vec3::new(0.5, 0.2, 0.8)] {
                for height in 0..8 {
                    let (y, x) = (height as f32).to_radians().sin_cos();
                    let sky = evening_dome(Vec3::new(0.24, 0.3, 0.42), dir, Vec3::new(x, y, 0.0), 1.0);
                    assert!(sky.y > sky.z, "{height} {dir}: {sky}");
                }
                assert_eq!(evening_front(dir, Vec3::new(1.0, 0.24, 0.0)), 0.0);
            }
        });
    }

    #[test]
    fn the_evening_sky_goes_from_blue_to_red_over_rose_not_over_green() {
        use bevy::math::Vec3;
        crate::path_tracing::test_as(false, || {
            // Half a degree is two minutes: 18:30 to 20:15, and 5:45 to 7:30 the other way round.
            for half in -10..=38 {
                let degrees = half as f32 / 2.0;
                let (y, x) = degrees.to_radians().sin_cos();
                let sun = Vec3::new(x, y, 0.0);
                for up in [0.05, 0.2, 0.5, 0.9_f32] {
                    for turn in 0..9 {
                        let (s, c) = (turn as f32 * std::f32::consts::PI / 8.0).sin_cos();
                        let flat = (1.0 - up * up).sqrt();
                        let dir = Vec3::new(c * flat, up, s * flat);
                        let clear = crate::sky::eval_physical_sky(dir, sun, 1.0);
                        // The clear sky, and a weather's lilac one.
                        for own in [clear, Vec3::new(0.3, 0.24, 0.33) * luma(clear.to_array())] {
                            let sky = evening_dome(own, dir, sun, evening_share(degrees));
                            // But for what is nearly white, as the day's haze right below the sun.
                            assert!(sky.y < sky.x.max(sky.z) || sky.y < 1.1 * sky.min_element(), "{degrees} {dir}: {sky} green the strongest");
                            // Nor olive: with little blue, red is far above green but about the sun.
                            if dir.angle_between(sun) > 0.35 * std::f32::consts::PI && sky.z < 0.5 * sky.x {
                                assert!(sky.y < 0.5 * sky.x, "{degrees} {dir}: {sky} olive");
                            }
                            // Toward the sun too once the red has come, but for the yellow close about it, no mustard: a hue
                            // of 12 degrees at most, a fifth of the way from red to yellow (linear).
                            if evening_front(dir, sun) >= 1.0 && dir.angle_between(sun) > 0.07 * std::f32::consts::PI {
                                assert!(sky.y - sky.z < 0.2 * (sky.x - sky.min_element()), "{degrees} {dir}: {sky} mustard");
                            }
                        }
                    }
                }
            }
        });
    }

    #[test]
    fn clouds_take_the_low_suns_colour_by_day_only_with_path_tracing() {
        let cloud = [0.6, 0.62, 0.7];
        assert_eq!(cloud_light(cloud, 5.0), cloud, "off: the weather's own");
        crate::path_tracing::test_as(false, || {
            let low = cloud_light(cloud, 5.0);
            assert!(luma(low) < luma(cloud) && low[0] > 1.3 * low[2], "{low:?}");
            assert_eq!(cloud_light(cloud, 40.0), cloud, "high sun");
            let (sun, _) = night_clouds([0.5, 0.45, 0.4], [cloud; 2], 4.0);
            assert!(sun[0] > 4.0 * sun[2], "{sun:?}");
            assert_eq!(night_clouds(cloud, [cloud; 2], 40.0), (cloud, [cloud; 2]), "high sun");
            assert_eq!(cloud_light(cloud, -20.0), cloud, "night");
        });
    }

    #[test]
    fn darker_night_clouds_shed_what_they_did() {
        assert_eq!(clouds_shed(-30.0), 0.0, "off");
        crate::path_tracing::test_as(false, || {
            assert_eq!(clouds_shed(20.0), 0.0, "by day");
            for degrees in [-1.0, -4.0, -30.0] {
                let night = crate::tone_presets::day_sunset_night_weights(degrees).2;
                let shed = night_clouds([0.3; 3], [[0.3; 3]; 2], degrees).0[0] * (1.0 + clouds_shed(degrees));
                assert!((shed / (0.3 * (1.0 + (MOONLIT_CLOUDS_SHED - 1.0) * night)) - 1.0).abs() < 1e-3, "{degrees}: {shed}");
            }
        });
    }

    #[test]
    fn a_noon_colour_left_unset_is_the_days_only_with_path_tracing() {
        let six = |noon: [u8; 3]| vec![[90; 3], [240, 230, 220], [80; 3], [9; 3], noon, [0; 3]];
        let w = fnv_world::sky::Weather { cloud_colors: vec![six([0; 3]), six([70; 3]), vec![[200; 3]; 4]], ..Default::default() };
        assert_eq!(unset_noon(&w, 0, None), None, "off: the weather's own");
        crate::path_tracing::test_as(false, || {
            let c = fnv_world::sky::Climate { sunrise: (6.0, 8.0), sunset: (18.0, 20.0), ..Default::default() };
            let mended = unset_noon(&w, 0, None);
            let at = |hour: f32| w.cloud_color_with(&c, 0, hour, mended.as_ref());
            assert!(luma(w.cloud_color(&c, 0, 12.0)) == 0.0 && at(12.0) == at(8.0), "{:?}", at(12.0));
            assert_eq!(at(7.0), w.cloud_color(&c, 0, 7.0), "the sunrise as it was");
            assert_eq!((unset_noon(&w, 1, None), unset_noon(&w, 2, None), unset_noon(&w, 3, None)), (None, None, None));
            let mut given = CloudColors::default();
            given[0][fnv_world::sky::TimeOfDay::HighNoon as usize] = Some([0; 3]);
            assert_eq!(unset_noon(&w, 0, Some(&given)), None, "a mod's black is meant");
        });
    }

    #[test]
    fn the_sky_away_from_a_low_sun_is_blue_and_as_bright() {
        let text = include_str!("../../../nvf-pathtrace/src/light.wgsl").split("PT_DUSK_FAR: vec3<f32> = vec3<f32>(").nth(1).expect("the colour");
        let far: Vec<f32> = text.split(')').next().unwrap_or_default().split(',').map(|v| v.trim().parse().expect("a number")).collect();
        assert!((luma([far[0], far[1], far[2]]) - 1.0).abs() < 0.02, "no light more or less: {far:?}");
        assert!(far[2] > far[0] && far[0] > far[1], "lilac, not green: {far:?}");
    }

    #[test]
    fn the_haze_is_red_at_dusk_only_with_path_tracing() {
        let haze = [0.4, 0.42, 0.5];
        assert_eq!(dusk_haze(haze, 3.0), haze);
        assert!((luma(DUSK_LIGHT) - 1.0).abs() < 0.02);
        let [r, g, b] = DUSK_LIGHT;
        assert!(include_str!("../../../nvf-pathtrace/src/light.wgsl").contains(&format!("PT_DUSK: vec3<f32> = vec3<f32>({r}, {g}, {b})")));
        crate::path_tracing::test_as(false, || {
            let red = dusk_haze(haze, 3.0);
            assert!(red[0] > 1.5 * red[2] && (luma(red) - luma(haze)).abs() < 0.02, "{red:?}");
            for height in [40.0, -20.0] {
                assert_eq!(dusk_haze(haze, height), haze, "{height}");
            }
        });
    }

    #[test]
    fn the_dusk_glow_is_red_gold_only_with_path_tracing() {
        let (horizon, arch) = ([0.71, 0.53, 0.42], [0.43, 0.37, 0.48]);
        assert_eq!(dusk(horizon, arch), (horizon, arch), "off: the weather's own");
        crate::path_tracing::test_as(false, || {
            let (low, high) = dusk(horizon, arch);
            assert!((luma(low) - luma(horizon) * DUSK_BRIGHT).abs() < 1e-3 && low[0] > 5.0 * low[2], "{low:?}");
            assert!((luma(high) - luma(arch) * DUSK_ARCH_LEFT).abs() < 1e-3 && high[0] > high[2], "{high:?}");
        });
    }

    #[test]
    fn a_lamp_is_a_hot_body_and_a_sign_keeps_its_colour() {
        let (by_heat, by_hand) = (Whites { balance: Some(3200.0), grey: 0.5 }, Whites { balance: None, grey: 0.5 });
        let (warm, neon) = ([4.0, 2.4, 0.9], [4.0, 0.1, 0.2]);
        let lamp = by_heat.lamp(warm, Source::Bulb);
        assert!((luma(lamp) - luma(warm)).abs() < 1e-3 && lamp != by_hand.lamp(warm, Source::Bulb));
        assert_eq!(by_hand.lamp(warm, Source::Flame), greyed(warm, 0.5));
        assert_eq!(by_heat.lamp(neon, Source::Bulb), greyed(neon, 0.5 * COLOURED.2), "coloured on purpose");
        assert_eq!(by_hand.lamp(neon, Source::Bulb), greyed(neon, 0.5));
        let flame = by_heat.lamp(warm, Source::Flame);
        assert!(flame[2] / flame[0] < lamp[2] / lamp[0], "a flame is redder: {flame:?} {lamp:?}");
        assert_eq!(by_heat.lamp([0.0; 3], Source::Unknown), [0.0; 3]);
    }

    /// Radiation's green lit a trunk grey [observed: the Lonesome Road's cave].
    #[test]
    fn a_light_far_off_the_lamps_line_keeps_its_hue() {
        let now = Whites { balance: Some(3200.0), grey: 0.65 };
        let shown = |srgb: [u8; 3]| {
            let c = Color::srgb_u8(srgb[0], srgb[1], srgb[2]).to_linear();
            now.lamp([c.red, c.green, c.blue], Source::Unknown)
        };
        let lacks = |[r, g, b]: [f32; 3]| 1.0 - r.min(g).min(b) / r.max(g).max(b);
        for srgb in [[107, 172, 68], [44, 99, 10], [70, 58, 173], [128, 0, 128]] {
            assert!(lacks(shown(srgb)) > 0.6, "{srgb:?}: {:?}", shown(srgb));
        }
        // A tube's green tint is still a white lamp's.
        assert!(lacks(shown([137, 192, 155])) < 0.35, "{:?}", shown([137, 192, 155]));
    }

    #[test]
    fn a_green_lamp_is_pale_and_green_without_a_lamp_is_not() {
        let now = Whites { balance: Some(crate::path_tracing::kelvin::BALANCE), grey: LAMP_WHITE };
        let lacks = |srgb: [u8; 3], from: Source| {
            let c = Color::srgb_u8(srgb[0], srgb[1], srgb[2]).to_linear();
            let [r, g, b] = now.lamp([c.red, c.green, c.blue], from);
            1.0 - r.min(g).min(b) / r.max(g).max(b)
        };
        // The Villa's wall lamps, three of them.
        for srgb in [[126, 255, 83], [61, 231, 31], [90, 233, 29]] {
            for lamp in [Source::Bulb, Source::Tube] {
                assert!(lacks(srgb, lamp) < 0.5, "{srgb:?}: {}", lacks(srgb, lamp));
            }
            assert!(lacks(srgb, Source::Unknown) > 0.6, "{srgb:?}: {}", lacks(srgb, Source::Unknown));
        }
        // Red alarms and blue lamps are no such lamps.
        for srgb in [[255, 0, 0], [0, 155, 206]] {
            let c = Color::srgb_u8(srgb[0], srgb[1], srgb[2]).to_linear();
            assert!(!pale([c.red, c.green, c.blue], Source::Bulb), "{srgb:?}");
        }
        assert!(lacks([255, 0, 0], Source::Bulb) > 0.6, "an alarm stays red: {}", lacks([255, 0, 0], Source::Bulb));
    }

    #[test]
    fn a_low_sun_is_as_bright_and_warmer() {
        let violet = [0.02, 0.015, 0.06];
        let sun = [14.8, 12.5, 9.7];
        assert_eq!(low_sun(sun, 40.0, 1.0, 1.0), sun, "high: its own");
        let mut before = sun[1] / sun[0];
        for height in [25.0, 19.0, 12.0, 6.0] {
            let low = low_sun(sun, height, 1.0, 1.0);
            assert!((luma(low) - luma(sun)).abs() < 1e-3 && low[1] / low[0] < before, "{height}");
            before = low[1] / low[0];
        }
        for height in [6.0, 0.0, -3.0] {
            assert_eq!(low_sun(sun, height, 1.0, 0.0), low_sun(sun, 10.0, 1.0, 0.0), "no red at all");
            let low = low_sun(sun, height, 1.0, 1.0);
            assert!((low[1] / low[0] - SETTING_SUN[1]).abs() < 1e-3 && (low[2] / low[0] - SETTING_SUN[2]).abs() < 1e-3, "{height}");
        }
        assert!((unfaded(20.0) - 1.0).abs() < 1e-6 && unfaded(SUN_FADES) > 3.0 && unfaded(0.0).is_finite());
        assert!(greyed(violet, 1.0).iter().all(|v| (v - luma(violet)).abs() < 1e-6));
    }

    #[test]
    fn the_falloff_is_the_rasters() {
        // Term by term, the names apart.
        let raster = crate::lights::display_shader::PHYSICAL_ATTENUATION.replace("distanceSquare * inverseRangeSquared", "distance_square / max(range * range, 1e-6)");
        let light = nvf_pathtrace::surface::LIGHT.replace("\r\n", "\n");
        for line in raster.lines().map(str::trim) {
            assert!(light.contains(line), "light.wgsl has no {line:?}");
        }
        assert_eq!(raster.lines().count(), 3);
    }

    #[test]
    fn a_lamps_light_is_the_rasters() {
        // A LIGH of colour c and fade f has colour c and lumens 4 pi^2 f light_unit (lights.rs
        // `lumens`), the exposure x light_unit is 1: the display value is c f.
        let e = Exposure::default().exposure();
        let intensity = 4.0 * PI * PI * 1.0 / e;
        let l = lamp_light(LinearRgba::rgb(1.0, 0.5, 0.0), intensity, e);
        let half = ((0.5f32 + 0.055) / 1.055).powf(2.4);
        for (got, want) in l.into_iter().zip([PI * 1.10, PI * 1.10 * half, 0.0]) {
            assert!((got - want).abs() < 1e-4, "{got} {want}");
        }
        // Twice as bright is twice the light where the brightest channel is at 1 or more.
        let twice = lamp_light(LinearRgba::rgb(1.0, 0.5, 0.0), 2.0 * intensity, e);
        assert!((twice[1] - 2.0 * l[1]).abs() < 1e-4);
        assert_eq!(linear_hdr([-1.0, 0.0, 0.04]), [0.0, 0.0, 0.04 / 12.92]);
    }

    #[test]
    fn lamps_glare_in_rooms_and_at_night_only() {
        assert_eq!([glare_of(3.0, true, 60.0), glare_of(3.0, false, 60.0)], [3.0, 1.0]);
        assert!((glare_of(3.0, false, -40.0) - 1.2).abs() < 1e-6);
        assert_eq!(glare(true, 0.0), 1.0, "as ever while path tracing does not act");
    }

    #[test]
    fn the_nearest_and_brightest_lamps_stay_in_the_order_of_their_ids() {
        let few = chosen(vec![lamp(9, 1e6, 1.0), lamp(3, 0.0, 1.0)], Vec3::ZERO);
        assert_eq!(few.iter().map(|l| l.id).collect::<Vec<_>>(), [3, 9], "all of them where they fit");
        let many: Vec<Lamp> = (0..MOST_LAMPS as u32 + 10).map(|k| lamp(k, k as f32 * 100.0, 1.0)).collect();
        let mut turned = many.clone();
        turned.reverse();
        let kept = chosen(many, Vec3::ZERO);
        assert_eq!(kept, chosen(turned, Vec3::ZERO), "whatever order they came in");
        assert_eq!(kept.iter().map(|l| l.id).collect::<Vec<_>>(), (0..MOST_LAMPS as u32).collect::<Vec<_>>());
        let mut far = (0..MOST_LAMPS as u32 + 1).map(|k| lamp(k, 5000.0, 1.0)).collect::<Vec<_>>();
        far[MOST_LAMPS].light = [2.0; 3];
        assert!(chosen(far, Vec3::ZERO).iter().any(|l| l.id == MOST_LAMPS as u32), "a brighter one before an equal distance");
    }

    #[test]
    fn positions_are_from_the_scenes_origin_and_the_sky_waits_for_its_cube() {
        let seen = Seen { lamps: vec![lamp(1, 5000.0, 1.0)], shining: 1, info: Info { sky_scale: 0.85, flags: INFO_SKY, ..default() }, glow_gain: 1.0, bounce: 1.0, night: 0.0, early: 0.0 };
        let (info, lamps) = words(&seen, Vec3::new(4096.0, 0.0, 0.0), true);
        assert_eq!((f32::from_bits(info[0]), info[3], f32::from_bits(info[15])), (4096.0, 1, 0.85));
        assert_eq!(f32::from_bits(lamps[0]), 904.0);
        assert_eq!(f32::from_bits(words(&seen, Vec3::ZERO, false).0[15]), 0.0);
    }

    #[test]
    fn a_room_has_day_by_its_windows_and_the_hour() {
        assert_eq!(day_of(0.0, 0.0), 0.0, "a cave has none");
        assert_eq!(day_of(0.79, 0.0), 1.0, "noon");
        assert_eq!(day_of(0.5, 1.0), 0.0, "the moon is no day");
        assert!(day_of(0.2, 0.0) > 0.0 && day_of(0.2, 0.0) < 1.0);
    }

    #[test]
    fn lamps_are_off_only_by_day_and_where_asked() {
        let night = ByDay { lamps: 1.0, flames: 1.0, bulbs: 1.0, windows: 1.0, bounce: 1.0 };
        assert_eq!((ByDay::of(0.0, 0.6, 0.85, false), ByDay::of(0.0, 0.6, 0.85, true)), (night, night));
        let dimmed = ByDay::of(1.0, 0.6, 0.85, false);
        assert!((dimmed.lamps - 0.6).abs() < 1e-6 && (dimmed.bounce - 0.85).abs() < 1e-6 && dimmed.bulbs == 1.0 && dimmed.windows == 1.0);
        let off = ByDay::of(1.0, 0.6, 0.85, true);
        assert!(off.lamps == 0.0 && (off.flames - 0.6).abs() < 1e-6 && off.bulbs < 0.1 && off.windows > 1.0);
    }

    #[test]
    fn the_indoor_gradient_has_the_mean_the_kernel_divides_by() {
        let n = 1000;
        let mean = (0..n)
            .map(|k| {
                let t = (k as f32 + 0.5) / n as f32;
                0.68 + 0.38 * (t * t * (3.0 - 2.0 * t))
            })
            .sum::<f32>()
            / n as f32;
        assert!((mean - AMBIENT_MEAN).abs() < 1e-3, "{mean}");
        assert!(nvf_pathtrace::surface::LIGHT.contains("0.68 + 0.38") && nvf_pathtrace::surface::LIGHT.contains("/ 0.87"));
    }
}
