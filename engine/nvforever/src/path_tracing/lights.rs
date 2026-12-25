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
use nvf_pathtrace::layout::{self, Info, Lamp, INFO_SKY, INFO_WORDS, LAMP_WORDS};
use std::f32::consts::PI;

/// The most lamps the tables hold: the nearest and brightest at the eye.
pub(crate) const MOST_LAMPS: usize = 512;

/// physical_ibl.rs `eval_diffuse_sky`: the part of the base sky cube its diffuse cube is made of.
const SKY_SHARE: f32 = 0.85;

/// How many times brighter the sky is to a ray than its cube [design]: the sun lights the ground some
/// 20 times as much as that cube does; at this a place in the sun stands out from one that has only the sky.
pub(super) const SKY_GAIN: f32 = 2.8;

/// And at night, where the lamps and the neon are to be seen by their own light [design].
pub(super) const NIGHT_SKY_GAIN: f32 = 1.5;

/// How many times brighter the stars are than in the game [design]: against a nearly black sky each is to
/// be seen by itself.
pub(super) const STARS: f32 = 10.0;

/// The factor on the stars: 1 unless path tracing acts.
pub(crate) fn stars() -> f32 {
    if super::on() { super::settings::tuned("stars", STARS) } else { 1.0 }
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

/// The part of the moon's light that the clouds of the night sky are lit by [design]: in full they are far
/// brighter than the nearly black sky about them.
pub(super) const MOONLIT_CLOUDS: f32 = 0.5;

/// The clouds' light from the sun or moon, and the sky's above and at the horizon (sky.rs
/// `physical_cloud_light`), as path tracing shows them: by night dimmer ([`MOONLIT_CLOUDS`]) and nearly without colour, as the land is; unchanged by
/// day and unless path tracing acts.
pub(crate) fn night_clouds(moon: [f32; 3], sky: [[f32; 3]; 2], degrees: f32) -> ([f32; 3], [[f32; 3]; 2]) {
    let night = crate::tone_presets::day_sunset_night_weights(degrees).2;
    if !super::on() || night <= 0.0 {
        return (moon, sky);
    }
    let part = super::settings::tuned("night-clouds", MOONLIT_CLOUDS).max(0.0);
    let grey = super::settings::tuned("night-grey", NIGHT_GREY).clamp(0.0, 1.0) * night;
    (greyed(moon, grey).map(|v| v * (1.0 + (part - 1.0) * night)), sky.map(|light| greyed(light, grey)))
}

/// How far the night's light, the sky's and the moon's, goes to grey [design]: the eye sees no colour
/// in the dark, and the game's night is violet.
const NIGHT_GREY: f32 = 0.8;

/// And by day, the sky's light alone [design, by eye]: the game's sky is a purer blue than a real one,
/// and would dye every shadow.
const DAY_GREY: f32 = 0.9;

/// The colour the sun goes to near the horizon [design]: about 3200 K, dust and haze in its way, where
/// the clear air of the dome (sky.rs `physical_sun_color`) leaves it nearly white until it is very low.
const LOW_SUN: [f32; 3] = [1.0, 0.63, 0.31];
/// How far it goes there, all of it below the first height in degrees and none above the second.
const LOW_SUN_SHARE: f32 = 0.95;
/// How many times brighter it is there [design, by eye]: the game's own sun fades long before it sets,
/// and leaves the evening to a grey sky.
pub(super) const LOW_SUN_GAIN: f32 = 2.5;
/// How far the clouds take the low sun's colour, how bright they are in it (the film curve would
/// bleach them), and the height, degrees, where they have lost it.
const CLOUD_LOW_SUN: f32 = 1.0;
const CLOUD_LOW_BRIGHT: f32 = 0.6;
const CLOUD_DARK: f32 = -8.0;
const LOW_SUN_HEIGHTS: (f32, f32) = (8.0, 28.0);

/// How far a room's own light goes to grey: its ambient, its directional light and its fog [design].
/// They are painted blue or violet to set off the lamps, which a photograph of the room would not show.
const INDOOR_GREY: f32 = 0.9;

/// The part of a room's fog that is kept [design]: it shines by itself, whatever the lamps do.
pub(super) const INDOOR_AIR: f32 = 0.35;

/// How many times brighter the glowing surfaces are to a ray outdoors at night than by day or indoors
/// (materials.rs `GLOW`) [design, by eye on the Strip]: the neon lights the street under it.
pub(super) const NIGHT_GLOW: f32 = 2.5;

/// How many times brighter a placed lamp is than the raster's [design]: its light has to come from its
/// pool and off the walls, where the raster's reaches everywhere.
pub(super) const LAMP_GAIN: f32 = 2.0;
/// And outdoors, where no wall sends its light back.
pub(super) const OUTDOOR_LAMP_GAIN: f32 = 4.0;

/// How far a lamp's colour goes to white [design]: the authored ones are painted for a light that no
/// surface takes up; over two bounces they would dye a room.
pub(super) const LAMP_WHITE: f32 = 0.65;

/// The part of the interiors' ambient that is kept [design]: it stands in for bounced light, which the
/// paths bring themselves; what is left is for the sources a room lacks.
pub(super) const AMBIENT_SHARE: f32 = 0.4;

/// The least a room has of it, as light and without a colour [design, by eye in Techatticup mine, whose
/// own is a quarter of it; Doc Mitchell's house has just this]: a place without a lamp is dark, never black.
pub(super) const AMBIENT_FLOOR: f32 = 0.003;

/// The most the eye opens in a dark room, in EV [design]; 2.6 without path tracing (eye_adapt.rs
/// `PHYSICAL_MAX_LIFT`), whose fill is brighter.
pub(super) const DARK_EYES: f32 = 4.0;

/// The most the eye opens while path tracing acts in a room; none where its own limit holds.
pub(crate) fn dark_eyes(interior: bool) -> Option<f32> {
    (interior && super::on()).then(|| super::settings::tuned("dark-eyes", DARK_EYES).clamp(0.0, 6.0))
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
        let lamp_gain = if interior { super::settings::tuned("lamp", LAMP_GAIN) } else { super::settings::tuned("outdoor-lamp", OUTDOOR_LAMP_GAIN) };
        let lamp_white = super::settings::tuned("lamp-white", LAMP_WHITE);
        let fake = super::settings::tuned("fake-lights", 1.0);
        // How much larger the sources are: how soft the shadows.
        let soft = super::settings::tuned("softness", 1.0);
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
            // As bright, less coloured.
            let light = greyed(light, lamp_white).map(|v| v * gain);
            // In the bulb or the glass of its lamp, where it has one (shine.rs).
            let part = self.parts.as_ref().and_then(|p| p.place(entity));
            let position = part.map_or(at.translation(), |p| p.0);
            if luma(light) <= 0.0 || range <= 0.0 || !position.is_finite() || !light.iter().all(|v| v.is_finite()) {
                continue;
            }
            let radius = match source.map(|s| s.0) {
                Some(SourceKind::Explosion) => EXPLOSION_RADIUS,
                _ if flashlight => FLASHLIGHT_RADIUS,
                _ if given.stage => super::settings::tuned("stage-size", super::lamp_source::STAGE_RADIUS),
                _ => part.map_or(LAMP_RADIUS, |p| p.1),
            } * soft;
            let (direction, cos_inner, cos_outer) = match spot.filter(|_| point.is_none()) {
                Some(s) => (Vec3::from(at.forward()), s.inner_angle.cos(), s.outer_angle.cos()),
                None => (Vec3::NEG_Y, 1.0, POINT),
            };
            let flags = layout::LAMP_NATURAL | if given.stage { layout::LAMP_FILL } else { 0 };
            lamps.push(Lamp { position: position.to_array(), range, light, radius, direction: direction.to_array(), cos_outer, cos_inner, flags, id: entity.index_u32() });
        }

        let mut info = Info::default();
        let mut glow_gain = 1.0;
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
                    info.sun_light = greyed(info.sun_light, grey);
                    let ambient = Vec3::from(greyed(ambient.to_array(), grey));
                    let ambient = ambient * (INDOOR_IBL_SCALE * AMBIENT_MEAN * preset * super::settings::tuned("ambient", AMBIENT_SHARE));
                    info.ambient = floored(ambient, AMBIENT_FLOOR * super::settings::tuned("room-floor", 1.0)).to_array();
                }
            } else {
                info.flags |= INFO_SKY;
                let (_, _, night) = crate::tone_presets::day_sunset_night_weights(sky.sun_elevation());
                let (by_day, by_night) = (super::settings::tuned("sky", SKY_GAIN), super::settings::tuned("night-sky", NIGHT_SKY_GAIN));
                // How dark our own look shows the sky is not how little it sheds.
                let shown = self.looks.as_deref().and_then(|l| l.traced_ref()).map_or(1.0, |l| l.lighting.resolve(false, sky.sun_elevation()).sky);
                let preset = if shown > 0.0 { preset / shown } else { 1.0 };
                info.sky_scale = SKY_SHARE * preset * (by_day + (by_night - by_day) * night);
                let grey = super::settings::tuned("night-grey", NIGHT_GREY);
                let day_grey = super::settings::tuned("day-grey", DAY_GREY);
                info.ambient[0] = day_grey + (grey - day_grey) * night;
                info.sun_light = greyed(info.sun_light, grey * night);
                if night <= 0.0 {
                    let height = sky.sun_elevation();
                    // Not under a closed deck, which would send the whole of it down as its own light.
                    let gain = 1.0 + (super::settings::tuned("low-sun-gain", LOW_SUN_GAIN) - 1.0) * low_share(height) * (1.0 - deck);
                    info.sun_light = low_sun(info.sun_light, height, super::settings::tuned("low-sun", LOW_SUN_SHARE)).map(|v| v * gain);
                }
                let gain = super::settings::tuned("sun", 1.0);
                info.sun_light = info.sun_light.map(|v| v * gain);
                glow_gain += (super::settings::tuned("night-glow", NIGHT_GLOW) - 1.0) * night;
            }
        }
        let shining = lamps.len();
        let lamps = chosen(lamps, eye.translation());
        Some(Seen { lamps, shining, info, glow_gain })
    }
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

/// The sun's light at a height of `degrees`: as bright, warmer near the horizon.
fn low_sun(light: [f32; 3], degrees: f32, share: f32) -> [f32; 3] {
    let (share, scale) = (low_share(degrees) * share, luma(light) / luma(LOW_SUN));
    std::array::from_fn(|i| light[i] + (LOW_SUN[i] * scale - light[i]) * share)
}

/// The linear colour of a cloud layer with the sun at a height of `degrees`: `cloud` itself unless
/// path tracing acts; else in the colour of the low sun that lights it and dimmer, but not at night.
pub(crate) fn cloud_light(cloud: [f32; 3], degrees: f32) -> [f32; 3] {
    if !super::on() || degrees <= CLOUD_DARK {
        return cloud;
    }
    let lit = (1.0 - degrees / CLOUD_DARK).clamp(0.0, 1.0);
    let low = lit * low_share(degrees);
    low_sun(cloud, degrees, lit * super::settings::tuned("cloud-sun", CLOUD_LOW_SUN)).map(|v| v * (1.0 + (CLOUD_LOW_BRIGHT - 1.0) * low))
}

/// The linear colour of a room's fog: `fog` itself unless path tracing acts.
pub(crate) fn indoor_air(fog: [f32; 3]) -> [f32; 3] {
    if !super::on() {
        return fog;
    }
    let share = super::settings::tuned("indoor-air", INDOOR_AIR);
    greyed(fog, super::settings::tuned("indoor-grey", INDOOR_GREY)).map(|v| v * share)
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

impl LightTable {
    pub(crate) fn info(&self) -> Option<&Buffer> {
        self.made.as_ref().map(|m| &m.info)
    }

    pub(crate) fn lamps(&self) -> Option<&Buffer> {
        self.made.as_ref().map(|m| &m.lamps)
    }

    pub(crate) fn sky(&self) -> Option<(TextureView, Sampler)> {
        self.made.as_ref().map(|m| m.sky.clone().unwrap_or_else(|| m.no_sky.clone()))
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
    table.glow_gain = seen.glow_gain;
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
        assert_eq!(dark_eyes(true), None, "off");
        crate::path_tracing::test_as(false, || assert_eq!((dark_eyes(true), dark_eyes(false)), (Some(DARK_EYES), None)));
        crate::path_tracing::test_as(true, || assert_eq!(dark_eyes(true), None, "refused"));
    }

    #[test]
    fn a_rooms_air_is_nearly_grey_and_thin_only_with_path_tracing() {
        let violet = [0.02, 0.015, 0.06];
        assert_eq!(indoor_air(violet), violet, "off: the cell's own");
        crate::path_tracing::test_as(false, || {
            let air = indoor_air(violet);
            assert!((luma(air) - INDOOR_AIR * luma(violet)).abs() < 1e-6);
            assert!(air[2] / air[1] < 1.35 && violet[2] / violet[1] > 3.9);
        });
        assert_eq!(greyed(violet, 0.0), violet);
    }

    #[test]
    fn clouds_take_the_low_suns_colour_by_day_only_with_path_tracing() {
        let cloud = [0.6, 0.62, 0.7];
        assert_eq!(cloud_light(cloud, 5.0), cloud, "off: the weather's own");
        crate::path_tracing::test_as(false, || {
            let low = cloud_light(cloud, 5.0);
            assert!(luma(low) < luma(cloud) && low[0] > 1.3 * low[2], "{low:?}");
            assert_eq!(cloud_light(cloud, 40.0), cloud, "high sun");
            assert_eq!(cloud_light(cloud, -20.0), cloud, "night");
        });
    }

    #[test]
    fn a_low_sun_is_as_bright_and_warmer() {
        let violet = [0.02, 0.015, 0.06];
        let sun = [14.8, 12.5, 9.7];
        assert_eq!(low_sun(sun, 40.0, 1.0), sun, "high: its own");
        let low = low_sun(sun, 5.0, 1.0);
        assert!((luma(low) - luma(sun)).abs() < 1e-3 && (low[2] / low[0] - LOW_SUN[2]).abs() < 1e-3);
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
        let seen = Seen { lamps: vec![lamp(1, 5000.0, 1.0)], shining: 1, info: Info { sky_scale: 0.85, flags: INFO_SKY, ..default() }, glow_gain: 1.0 };
        let (info, lamps) = words(&seen, Vec3::new(4096.0, 0.0, 0.0), true);
        assert_eq!((f32::from_bits(info[0]), info[3], f32::from_bits(info[15])), (4096.0, 1, 0.85));
        assert_eq!(f32::from_bits(lamps[0]), 904.0);
        assert_eq!(f32::from_bits(words(&seen, Vec3::ZERO, false).0[15]), 0.0);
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
