//! What a frame of the tracer is: the view in scene space, its history's validity, and the textures
//! the passes hand to one another.

use std::sync::atomic::{AtomicU32, Ordering};

use bevy::camera::MainPassResolutionOverride;
use bevy::core_pipeline::{core_3d::NvfSurfaceBuffer, prepass::ViewPrepassTextures};
use bevy::diagnostic::FrameCount;
use bevy::math::{Affine3A, DAffine3, DMat4, Vec4Swizzles};
use bevy::prelude::*;
use bevy::render::{
    camera::TemporalJitter,
    renderer::{RenderDevice, RenderQueue},
    sync_world::RenderEntity,
    view::ExtractedView,
    Extract, ExtractSchedule, Render, RenderApp, RenderSystems,
};
use nvf_pathtrace::denoise::History;
use nvf_pathtrace::layout::{bytes, FRAME_REFERENCE, FRAME_RESET, FRAME_WORDS};
use nvf_pathtrace::trace::{self, Raw, Sums, Surfaces, FRAME_CACHE, FRAME_FRESH, FRAME_HURRY, FRAME_NO_MOTION, FRAME_UNTRACED, FRAME_WARY, FRAME_WHITE_NOISE, VIEWS, WARY_FRAMES};

use super::lights::ShadeOf;
use super::scene::{SceneBindings, SceneOrigin};
use super::settings::{tuned, version};
use super::trace::Kernels;
use crate::upscaler::prep::{UpscaleCamera, UpscaleSettings};

/// The developer aid: `1` gathers the plain mean of every frame since the camera last moved.
const REFERENCE_AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_REFERENCE";
/// The developer aid: one of nvf_pathtrace's [`VIEWS`] in the picture's place.
const VIEW_AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_VIEW";

/// What a frame is traced with [design]: three bounces after the first surface, the best of 16
/// lamps a vertex, bounced light held to 8 times what the display shows white.
pub(super) const BOUNCES: u32 = 3;
pub(super) const CANDIDATES: u32 = 16;
const CLAMP_INDIRECT: f32 = 8.0;

/// How much more light a surface sends on than its texture's colour says [design]: the game's textures
/// have their shade painted in, so they are darker than the wood and plaster they show.
pub(super) const BOUNCE_GAIN: f32 = 2.0;
/// The tune `ao`: how strongly near surfaces darken what the seen one gets over a bounce. 1 is what the
/// rays find by themselves, 0 twice the light close by. `ao-reach`: to how far, in units, about three metres [design:
/// the owner's eye].
pub(super) const CONTACT: f32 = 1.6;
pub(super) const CONTACT_REACH: f32 = 200.0;
/// The tune `shadow-contrast` (nvf-pathtrace shade.wgsl) [design]: the exponent the light keeps where neither sun nor
/// moon shine; 1 is as light is. Its mean follows in about [`SHADE_SECONDS`]. Below [`SHADE_FOOT`] of the mean
/// nothing rises further, and no light there passes [`SHADE_SUN`] of the sun's or moon's, or [`SHADE_MOST`] times
/// the mean where that is more.
pub(super) const SHADOW_CONTRAST: f32 = 0.6;
/// The tunes `room-shadows` and `dusk-shadows` [design]: stops the darkest places rise besides, in a room, and outdoors
/// while the sun is low and all the land lies in shade under a bright sky. Light as bright as
/// [`SHADE_DARK`] rises half as much; the light under cover outdoors, 0.05, does not count. `night-shadows`: the same by
/// night, milder, so that what the moon shines on stays well above it. The light that rises half as much there:
/// `dusk-dark` and `night-dark`.
pub(super) const ROOM_SHADOWS: f32 = 4.0;
pub(super) const DUSK_SHADOWS: f32 = 4.0;
const DUSK_DARK: f32 = 0.1;
pub(super) const NIGHT_SHADOWS: f32 = 2.0;
const NIGHT_DARK: f32 = 0.02;
/// As [`ROOM_SHADOWS_DAY`] and [`ROOM_DAYLIGHT`], for the land while the low sun still lights much of it: its light is
/// seen in the shade too, which at 18:45 came out as bright as the walls in the sun. [measured: 0.6 and more in
/// Goodsprings then, 0.1 in a valley before the sun is over its hills]
const DUSK_SHADOWS_DAY: f32 = 0.1;
const DUSK_DAYLIGHT: f32 = 0.3;
/// How far it is dusk where that begins to count less, and where it counts no more: the sun is all but down.
const DUSK_ALONE: (f32, f32) = (0.75, 0.95);
/// The tune `dusk-grey` [design]: how far the darkest light in that shade goes to grey, 0 to 1. The eye sees little colour
/// in the dark, and a dark pure red is black.
pub(super) const DUSK_GREY: f32 = 0.5;
/// At 4 stops, light twice as strong is still at least 1.23 times as bright: a lamp's falloff stays.
const SHADE_DARK: f32 = 0.03;
/// The share of a room's stops left where daylight falls in, whose contrast with the dark is the room's look, and the
/// share of the light cache's cells it lights at which half of the rest is taken.
const ROOM_SHADOWS_DAY: f32 = 0.33;
const ROOM_DAYLIGHT: f32 = 0.003;
/// EV sooner the eye opens for each stop of that ([`eyes_sooner`]).
const ROOM_EYES: f32 = 0.12;
const DUSK_EYES: f32 = 0.3;
const SHADE_SECONDS: f32 = 3.0;
const SHADE_FOOT: f32 = 0.03;
const SHADE_SUN: f32 = 0.7;
const SHADE_MOST: f32 = 6.0;
/// Game units a millimetre of skin is to the light in it (scatter.wgsl); the tune `skin`, a strength from 0 to 2, is times this.
const SKIN: f32 = 1.0 / nvf_assets::skin_curvature::MM_PER_UNIT;
/// The reference's: every lamp of any cell.
pub(super) const REFERENCE_BOUNCES: u32 = 8;
const REFERENCE_CANDIDATES: u32 = 4096;

/// Render world: this frame's uniform (`PtFrame`) and what every pass checks first. Absent in a
/// frame that is not traced.
#[derive(Resource, Clone)]
pub(crate) struct Frame {
    /// The world camera's view entity: the passes run for it alone.
    pub(crate) view: Entity,
    /// The drawn rectangle (the render size), from the textures' corner.
    pub(crate) size: UVec2,
    /// No history: a cut, a new size, the first frame.
    pub(crate) reset: bool,
    pub(crate) reference: bool,
    pub(crate) uniform: wgpu::Buffer,
    /// The engine's frame number.
    pub(super) number: u32,
    /// The kernels and the scene are there: else the composite lights the surfaces flatly.
    pub(super) traced: bool,
    /// `PtFrame::view`.
    pub(super) shown: u32,
}

/// Render world: the tracer's results and the denoiser's, each of [`Frame::size`], single-sampled, of
/// `nvf_pathtrace::trace::SIGNAL_FORMAT`. rgb is light with the surface's own colour divided out: diffuse
/// light is multiplied by base x (1 - metallic), specular by the split-sum weight of F0 and roughness (common.wgsl
/// `pt_specular_weight`); a is the first bounce's hit distance in units (0: none, 60000: the sky).
#[derive(Resource, Clone)]
pub(crate) struct Signals {
    pub(crate) size: UVec2,
    pub(crate) specular: wgpu::TextureView,
    /// The traced ones again while the denoiser rests. For the light on what is blended over the picture.
    #[allow(dead_code)]
    pub(crate) denoised_diffuse: wgpu::TextureView,
    #[allow(dead_code)]
    pub(crate) denoised_specular: wgpu::TextureView,
}

/// Render world: the world camera as its history sees it, with the upscalers' rules for a cut.
#[derive(Resource, Default)]
struct Eye(Option<(Entity, UpscaleCamera)>);

/// Where [`Frame`] is made or taken away.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct FramePrepared;

/// The developer aids, read once; the window's `reference` and `view` stand in for them.
#[derive(Resource, Clone, Copy, Default)]
struct Aids {
    reference: bool,
    view: u32,
}

/// Render world: what the passes keep from frame to frame.
#[derive(Resource, Default)]
pub(super) struct Work {
    past: Option<Past>,
    uniform: Option<wgpu::Buffer>,
    /// Bound where the camera draws no motion vectors.
    no_motion: Option<wgpu::TextureView>,
    pub(super) raw: Option<Raw>,
    pub(super) history: Option<History>,
    pub(super) sums: Option<Sums>,
    /// Frames in [`Work::sums`] with this one, and the numbers ([`version`]) they were traced with.
    accumulated: u32,
    summed_with: u32,
    /// The loading and the swap of worlds behind the place whose light the cache holds.
    cache_of: Option<(u32, u32)>,
    /// The changes of its light it was told of ([`super::steps`]).
    cache_lit: (u32, u32),
    /// Frames for which its cells are wary of their samples still.
    cache_wary: u32,
    /// The frame whose light is in `raw`, in the denoiser's result, in the reference's.
    pub(super) raw_of: Option<u32>,
    pub(super) denoised_of: Option<u32>,
    pub(super) sums_of: Option<u32>,
}

impl Work {
    /// The textures of a frame of this size. What another way of cleaning the light left goes at once: it
    /// costs memory, and what is blended over the picture would take its last frame for this one's light.
    fn hold(&mut self, device: &wgpu::Device, size: [u32; 2], reference: bool, reconstructing: bool) {
        if self.raw.as_ref().is_none_or(|raw| raw.size != size) {
            self.raw = Some(Raw::new(device, size));
            self.raw_of = None;
        }
        if reference || reconstructing {
            // 128 bytes a pixel, not kept for nothing.
            self.history = None;
        } else if self.history.as_ref().is_none_or(|h| h.size() != size) {
            self.history = Some(History::new(device, size));
            self.denoised_of = None;
        }
        if !reference {
            self.sums = None;
        } else if self.sums.as_ref().is_none_or(|s| s.size() != size) {
            self.sums = Some(Sums::new(device, size));
            self.sums_of = None;
        }
    }

    /// Diffuse and specular light, as clean as this frame has it.
    fn best<'a>(&'a self, raw: &'a Raw) -> [&'a wgpu::TextureView; 2] {
        match (&self.history, &self.sums) {
            (Some(history), _) => history.result(),
            (None, Some(sums)) => [&sums.diffuse, &sums.specular],
            (None, None) => [&raw.diffuse, &raw.specular],
        }
    }
}

/// A frame as the next one looks back at it.
#[derive(Clone, Copy)]
struct Past {
    view: Entity,
    camera: UpscaleCamera,
    size: UVec2,
    origin: Vec3,
    shot: Shot,
}

/// Where a frame was drawn from: world space, the projection without and with the jitter.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Shot {
    world_from_view: Affine3A,
    clip_from_view: Mat4,
    jittered: Mat4,
}

impl Shot {
    fn eye(&self, origin: Vec3) -> Vec3 {
        (self.world_from_view.translation.as_dvec3() - origin.as_dvec3()).as_vec3()
    }

    /// Scene space (relative to `origin`) from this shot's jittered clip space, and its clip space
    /// without the jitter from scene space. In f64: at 1e5 units an f32 would shake them.
    fn matrices(&self, origin: Vec3) -> (Mat4, Mat4) {
        let mut scene_from_view = DAffine3::from_mat4(Mat4::from(self.world_from_view).as_dmat4());
        scene_from_view.translation -= origin.as_dvec3();
        let scene_from_view = DMat4::from(scene_from_view);
        ((scene_from_view * self.jittered.as_dmat4().inverse()).as_mat4(), (self.clip_from_view.as_dmat4() * scene_from_view.inverse()).as_mat4())
    }

    /// The angle one of `height` pixels spans.
    fn pixel_cone(&self, height: u32) -> f32 {
        2.0 / (self.clip_from_view.y_axis.y * height.max(1) as f32)
    }

    /// The same picture but for the jitter.
    fn still(&self, other: &Shot) -> bool {
        self.world_from_view == other.world_from_view && self.clip_from_view == other.clip_from_view
    }
}

/// The number of the view a developer asks for by name; none: 0.
fn view_named(name: &str) -> Option<u32> {
    VIEWS.iter().position(|v| *v == name.trim()).map(|i| i as u32 + 1)
}

impl Aids {
    fn now(self) -> Aids {
        let view = tuned("view", 0.0) as u32;
        Aids { reference: self.reference || tuned("reference", 0.0) > 0.0, view: if view > 0 && view as usize <= VIEWS.len() { view } else { self.view } }
    }

    fn read() -> Aids {
        let reference = crate::dev_aids::var(REFERENCE_AID).is_some_and(|v| v.trim() == "1");
        let view = crate::dev_aids::var(VIEW_AID).map_or(0, |name| {
            view_named(&name).unwrap_or_else(|| {
                warn!("path tracing: {VIEW_AID}={name}: not one of {}", VIEWS.join(", "));
                0
            })
        });
        if reference {
            info!("path tracing: developer aid {REFERENCE_AID}=1, the mean of all frames while the camera stands still");
        }
        Aids { reference, view }
    }
}

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .init_resource::<Eye>()
        .init_resource::<Work>()
        .insert_resource(Aids::read())
        .add_systems(ExtractSchedule, extract)
        .add_systems(Render, prepare.in_set(RenderSystems::PrepareBindGroups).in_set(FramePrepared));
}

/// The world camera, by the filter every world system finds it by: never the Pip-Boy's, a menu's, a
/// scope's or the reflection's.
#[allow(clippy::type_complexity)]
fn extract(
    mut eye: ResMut<Eye>,
    cameras: Extract<Query<(RenderEntity, &Camera, &Projection, &GlobalTransform), crate::fly::WorldCamera>>,
    frame: Extract<Res<FrameCount>>,
    time: Extract<Res<Time<Real>>>,
    loading: Extract<Option<Res<nvf_play::loading::Loading>>>,
    play_state: Extract<Option<Res<State<nvf_play::PlayState>>>>,
    swaps: Extract<Option<Res<nvf_play::seamless::SwapCount>>>,
) {
    eye.0 = cameras.single().ok().filter(|(_, camera, ..)| camera.is_active).and_then(|(entity, _, projection, transform)| {
        let Projection::Perspective(lens) = projection else { return None };
        let camera = UpscaleCamera {
            // One and the same: a new upscaler shows as a new size.
            settings: UpscaleSettings::default(),
            translation: transform.translation(),
            rotation: transform.rotation(),
            near: lens.near,
            fov: lens.fov,
            frame: frame.0,
            delta_ms: (time.delta_secs() * 1000.0).max(1.0),
            loading_generation: loading.as_ref().map_or(0, |loading| loading.shown),
            swap_generation: swaps.as_ref().map_or(0, |swaps| swaps.0),
            play_state: play_state.as_ref().map(|state| *state.get()),
            screen_mark: false,
        };
        Some((entity, camera))
    });
}

/// No history to look back at: another view, a new size, or a cut by the upscalers' rules.
fn cut(past: Option<&Past>, view: Entity, camera: &UpscaleCamera, size: UVec2) -> bool {
    past.is_none_or(|past| past.view != view || past.size != size || camera.cut_from(&past.camera))
}

/// [`eyes_sooner`] as last drawn, its bits.
static EYES_SOONER: AtomicU32 = AtomicU32::new(0);

/// How many EV sooner the eye opens (eye_adapt.rs) while the shade is raised here [design]: it opens less for the brighter
/// shade, and what lamps, windows and the low sun light would sink with that. A picture bright enough for the eye
/// to rest takes nothing from it.
pub(crate) fn eyes_sooner() -> f32 {
    if super::on() { f32::from_bits(EYES_SOONER.load(Ordering::Relaxed)) } else { 0.0 }
}

/// How the land's shade is raised at an hour: `stops` for the darkest, half of them for light as bright as `half`, `grey`
/// of its colour gone, and the eye opens `sooner` by so many EV.
#[derive(Clone, Copy, Debug, PartialEq)]
struct LandShade {
    stops: f32,
    half: f32,
    grey: f32,
    sooner: f32,
    /// `PtFrame::shade_day` and `shade_by_day`: where the low sun lights much of the land, less of the stops is left.
    day: f32,
    by_day: f32,
}

/// `dusk`, `night`: how much it is either, 0 to 1. What the dusk leaves is the night's.
fn land_shade(dusk: f32, night: f32) -> LandShade {
    let night = night * (1.0 - dusk);
    let at_dusk = dusk * tuned("dusk-shadows", DUSK_SHADOWS).clamp(0.0, 5.0);
    let at_night = night * tuned("night-shadows", NIGHT_SHADOWS).clamp(0.0, 5.0);
    let (first, last) = (tuned("dusk-dark", DUSK_DARK).max(1e-4), tuned("night-dark", NIGHT_DARK).max(1e-4));
    let share = if dusk + night > 0.0 { night / (dusk + night) } else { 0.0 };
    let spared = share.max(((dusk - DUSK_ALONE.0) / (DUSK_ALONE.1 - DUSK_ALONE.0)).clamp(0.0, 1.0));
    LandShade {
        stops: at_dusk + at_night,
        // Evenly to the eye: the two lie far apart.
        half: first * (last / first).powf(share),
        grey: dusk * tuned("dusk-grey", DUSK_GREY).clamp(0.0, 1.0),
        // At night the eye is as far open as it goes.
        sooner: at_dusk * tuned("dusk-eyes", DUSK_EYES).clamp(0.0, 1.0),
        day: if dusk > 0.0 { tuned("dusk-daylight", DUSK_DAYLIGHT).max(0.0) } else { 0.0 },
        by_day: spared + (1.0 - spared) * tuned("dusk-shadows-day", DUSK_SHADOWS_DAY).clamp(0.0, 1.0),
    }
}

/// The weight of a frame of so many milliseconds in the mean the shade's light is drawn to.
fn shade_rate(ms: f32) -> f32 {
    1.0 - (-ms / (1000.0 * SHADE_SECONDS)).exp()
}

/// The `PtFrame` of a shot. `past`: the shot its history is of, the same one where it has none.
fn uniform(now: &Shot, past: &Shot, origin: Vec3, size: UVec2, glow_gain: f32) -> trace::Frame {
    let (world_from_clip, clip_from_world) = now.matrices(origin);
    let (prev_world_from_clip, prev_clip_from_world) = past.matrices(origin);
    trace::Frame {
        world_from_clip: world_from_clip.to_cols_array(),
        clip_from_world: clip_from_world.to_cols_array(),
        prev_clip_from_world: prev_clip_from_world.to_cols_array(),
        prev_world_from_clip: prev_world_from_clip.to_cols_array(),
        eye: now.eye(origin).to_array(),
        prev_eye: past.eye(origin).to_array(),
        frame: 0,
        flags: 0,
        size: size.to_array(),
        bounces: (tuned("bounces", BOUNCES as f32) as u32).min(REFERENCE_BOUNCES),
        candidates: (tuned("candidates", CANDIDATES as f32) as u32).max(1),
        clamp_indirect: CLAMP_INDIRECT,
        pixel_cone: now.pixel_cone(size.y),
        accumulated: 0,
        view: 0,
        bounce_gain: tuned("bounce", BOUNCE_GAIN),
        glow_gain,
        skin: SKIN * tuned("skin", 1.0).clamp(0.0, 2.0),
        shadow_leak: 1.0 - tuned("shadow", 1.0).min(1.0),
        contact: tuned("ao", CONTACT) - 1.0,
        contact_reach: tuned("ao-reach", CONTACT_REACH).max(1.0),
        shade: 1.0 - tuned("shadow-contrast", SHADOW_CONTRAST).clamp(0.2, 1.0),
        shade_rate: 0.0,
        shade_fill: 0.0,
        shade_foot: tuned("shadow-foot", SHADE_FOOT).max(1e-4),
        shade_sun: tuned("shadow-sun", SHADE_SUN).max(0.0),
        shade_most: tuned("shadow-most", SHADE_MOST).max(1.0),
        shade_lift: 0.0,
        shade_dark: tuned("shadow-dark", SHADE_DARK).max(1e-4),
        shade_day: 0.0,
        shade_by_day: tuned("room-shadows-day", ROOM_SHADOWS_DAY).clamp(0.0, 1.0),
        shade_grey: 0.0,
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn prepare(
    mut commands: Commands,
    mut work: ResMut<Work>,
    (eye, aids): (Res<Eye>, Res<Aids>),
    (origin, lights): (Option<Res<SceneOrigin>>, Res<super::lights::LightTable>),
    kernels: Option<Res<Kernels>>,
    bindings: Option<Res<SceneBindings>>,
    views: Query<(&ExtractedView, Option<&TemporalJitter>, Option<&MainPassResolutionOverride>, Option<&ViewPrepassTextures>, &Msaa)>,
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
) {
    let work = &mut *work;
    let device = device.wgpu_device();
    let aids = aids.now();
    let seen = eye.0.filter(|_| super::on()).and_then(|(view, camera)| {
        let (extracted, jitter, size, prepass, msaa) = views.get(view).ok()?;
        let drawn = extracted.main_pass_viewport(size);
        let size = drawn.zw();
        let fits = *msaa == Msaa::Off && drawn.xy() == UVec2::ZERO && size.min_element() > 0;
        fits.then_some((view, camera, extracted, jitter, size, prepass.is_some_and(|p| p.motion_vectors.is_some())))
    });
    let Some((view, camera, extracted, jitter, size, motion)) = seen else {
        commands.remove_resource::<Frame>();
        commands.remove_resource::<Signals>();
        // The next frame's number says the history is not its own; the textures go now.
        *work = Work { uniform: work.uniform.take(), no_motion: work.no_motion.take(), ..default() };
        return;
    };
    let origin = origin.map_or(Vec3::ZERO, |o| o.0);
    let clip_from_view = extracted.clip_from_view;
    let mut jittered = clip_from_view;
    if let Some(jitter) = jitter {
        jitter.jitter_projection(&mut jittered, size.as_vec2());
    }
    let shot = Shot { world_from_view: extracted.world_from_view.affine(), clip_from_view, jittered };
    let reset = cut(work.past.as_ref(), view, &camera, size);
    let past = work.past.filter(|_| !reset);
    let traced = bindings.is_some() && kernels.as_ref().is_some_and(|k| k.tracer().is_some());
    let reconstructing = super::reconstructing() && !aids.reference;

    work.hold(device, size.to_array(), aids.reference, reconstructing);
    let before = camera.frame.wrapping_sub(1);
    let goes_on = work.sums_of == Some(before) && past.is_some_and(|p| p.shot.still(&shot) && p.origin == origin) && work.summed_with == version();
    work.summed_with = version();
    work.accumulated = if goes_on { work.accumulated + 1 } else { 0 };

    let mut frame = uniform(&shot, past.as_ref().map_or(&shot, |p| &p.shot), origin, size, lights.glow_gain());
    // The shaders read 0 as not given, and a row at 0 asks for none.
    frame.bounce_gain = (frame.bounce_gain * lights.bounce()).max(1e-3);
    frame.shade_rate = shade_rate(camera.delta_ms);
    let sooner;
    (frame.shade_fill, frame.shade_lift, sooner) = match lights.shade_of() {
        ShadeOf::Room { fill } => {
            // A room's lamps are its sun: nothing of theirs is lowered, the dark is raised alone.
            frame.shade = 1.0 - tuned("room-contrast", 1.0).clamp(0.2, 1.0);
            frame.shade_day = tuned("room-daylight", ROOM_DAYLIGHT).max(0.0);
            let stops = tuned("room-shadows", ROOM_SHADOWS).clamp(0.0, 5.0);
            (fill, stops, stops * tuned("room-eyes", ROOM_EYES).clamp(0.0, 1.0))
        }
        ShadeOf::Land { dusk, night, fill } => {
            let shade = land_shade(dusk, night);
            (frame.shade_dark, frame.shade_grey) = (shade.half, shade.grey);
            (frame.shade_day, frame.shade_by_day) = (shade.day, shade.by_day);
            (fill, shade.stops, shade.sooner)
        }
    };
    // In steps: each is a new curve.
    let sooner = (20.0 * sooner).round() / 20.0;
    EYES_SOONER.store(sooner.to_bits(), Ordering::Relaxed);
    // The denoiser's own history is its last frame's, or none.
    let forgets = reset || work.denoised_of != Some(before);
    frame.frame = camera.frame;
    frame.flags = [(forgets, FRAME_RESET), (aids.reference, FRAME_REFERENCE), (reconstructing, FRAME_WHITE_NOISE), (!motion, FRAME_NO_MOTION), (!traced, FRAME_UNTRACED)]
        .iter()
        .filter(|(on, _)| *on)
        .fold(0, |flags, (_, flag)| flags | flag);
    if traced && !aids.reference && tuned("cache", 1.0) > 0.0 {
        let place = Some((camera.loading_generation, camera.swap_generation));
        frame.flags |= FRAME_CACHE | if work.cache_of == place { 0 } else { FRAME_FRESH };
        work.cache_of = place;
        let lit = (lights.steps, super::steps::told());
        if std::mem::replace(&mut work.cache_lit, lit) != lit {
            frame.flags |= FRAME_HURRY;
            work.cache_wary = WARY_FRAMES;
            debug!("path tracing: the light changed at once, the light cache starts over");
        }
        if work.cache_wary > 0 {
            work.cache_wary -= 1;
            frame.flags |= FRAME_WARY;
        }
    }
    if aids.reference {
        frame.bounces = REFERENCE_BOUNCES;
        frame.candidates = REFERENCE_CANDIDATES;
    }
    frame.accumulated = work.accumulated;
    frame.view = aids.view;
    let uniform = work.uniform.get_or_insert_with(|| {
        device.create_buffer(&wgpu::BufferDescriptor { label: Some("pt_frame"), size: 4 * FRAME_WORDS as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
    });
    queue.write_buffer(uniform, 0, &bytes(&frame.words()));
    work.no_motion.get_or_insert_with(|| {
        let size = wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 };
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pt_no_motion"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rg16Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        texture.create_view(&Default::default())
    });
    commands.insert_resource(Frame { view, size, reset, reference: aids.reference, uniform: uniform.clone(), number: camera.frame, traced, shown: aids.view });
    if let Some(raw) = &work.raw {
        let [diffuse, specular] = work.best(raw);
        commands.insert_resource(Signals { size, specular: raw.specular.clone(), denoised_diffuse: diffuse.clone(), denoised_specular: specular.clone() });
    }
    work.past = Some(Past { view, camera, size, origin, shot });
}

/// The raster's surfaces as the kernels bind them; none while a target is missing. A free function
/// of the motion's stand-in, so that a pass can hold the rest of [`Work`] beside it.
pub(super) fn surfaces<'a>(buffer: &'a NvfSurfaceBuffer, prepass: &'a ViewPrepassTextures, no_motion: &'a wgpu::TextureView) -> Option<Surfaces<'a>> {
    let target = |index| buffer.reader_view(index).map(|v| &**v);
    Some(Surfaces {
        targets: [target(0)?, target(1)?, target(2)?, target(3)?],
        depth: prepass.depth_only_view()?,
        motion: prepass.motion_vectors_view().map_or(no_motion, |v| v),
    })
}

impl Work {
    pub(super) fn no_motion(&self) -> Option<wgpu::TextureView> {
        self.no_motion.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::CameraProjection;
    use bevy::math::Vec3Swizzles;

    fn shot(at: Vec3, jitter: Vec2) -> Shot {
        let clip_from_view = PerspectiveProjection { fov: 1.2, aspect_ratio: 16.0 / 9.0, near: 5.0, ..default() }.get_clip_from_view();
        let mut jittered = clip_from_view;
        TemporalJitter { offset: jitter }.jitter_projection(&mut jittered, Vec2::new(1280.0, 720.0));
        Shot { world_from_view: Transform::from_translation(at).looking_to(Vec3::new(1.0, 0.4, -0.2), Vec3::Z).compute_affine(), clip_from_view, jittered }
    }

    fn camera(frame: u32) -> UpscaleCamera {
        UpscaleCamera {
            settings: UpscaleSettings::default(),
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            near: 5.0,
            fov: 1.0,
            frame,
            delta_ms: 16.0,
            loading_generation: 0,
            swap_generation: 0,
            play_state: None,
            screen_mark: false,
        }
    }

    /// The land's shade is raised in the evening, the morning and at night, never by day, with no jump between them; at
    /// night less, and the eye does not open for it.
    #[test]
    fn the_lands_shade_is_raised_when_the_sun_is_low_or_gone() {
        let day = land_shade(0.0, 0.0);
        assert_eq!((day.stops, day.grey, day.sooner), (0.0, 0.0, 0.0));
        let (dusk, night) = (land_shade(1.0, 0.0), land_shade(0.0, 1.0));
        assert_eq!((dusk.stops, dusk.half), (DUSK_SHADOWS, DUSK_DARK));
        assert!(night.stops == NIGHT_SHADOWS && (night.half - NIGHT_DARK).abs() < 1e-6 && night.stops < dusk.stops, "{night:?}");
        assert_eq!((night.sooner, night.grey), (0.0, 0.0));
        // Where the sun still lights the land little is left of it, but not once the sun is down, nor at night.
        assert_eq!((night.by_day, dusk.by_day, land_shade(0.5, 0.0).by_day), (1.0, 1.0, DUSK_SHADOWS_DAY));
        let mut last = dusk;
        for i in 1..=100 {
            let t = i as f32 / 100.0;
            let now = land_shade(1.0 - t, t);
            assert!((now.stops - last.stops).abs() < 0.1 && now.half <= last.half && now.half >= 0.9 * last.half, "{last:?} {now:?}");
            last = now;
        }
        // What is brighter stays brighter: light twice as strong is never raised past.
        for shade in [dusk, night] {
            let raised = |light: f32| light * (shade.stops * shade.half / (shade.half + light)).exp2();
            assert!((1..400).all(|i| raised(0.001 * (i + 1) as f32) > raised(0.001 * i as f32)), "{shade:?}");
        }
    }

    /// A point far out in the world, found again from its depth, and where the last frame saw it:
    /// also when the scene's origin moved between the two.
    #[test]
    fn a_far_point_comes_back_from_its_depth_and_from_the_last_frame() {
        let far = Vec3::new(120_000.0, -90_000.0, 8_000.0);
        let (now, past) = (shot(far + Vec3::new(3.0, 1.0, 0.5), Vec2::new(0.3, -0.2)), shot(far, Vec2::new(-0.4, 0.1)));
        let origin = Vec3::new(118_784.0, -90_112.0, 8_192.0);
        let f = uniform(&now, &past, origin, UVec2::new(1280, 720), 1.0);
        let matrix = |m: [f32; 16]| Mat4::from_cols_array(&m);
        let point = Vec3::from(f.eye) + Vec3::new(500.0, 230.0, -60.0);
        for (whole, without, shot) in [(f.world_from_clip, f.clip_from_world, now), (f.prev_world_from_clip, f.prev_clip_from_world, past)] {
            let clip = matrix(without).project_point3(point);
            // The jitter moves the picture alone, by the same step at every depth.
            let step = (shot.jittered.z_axis.xy() - shot.clip_from_view.z_axis.xy()) * -1.0;
            let back = matrix(whole).project_point3((clip.xy() + step).extend(clip.z));
            assert!(back.distance(point) < 0.05, "{back} {point}");
        }
        assert!((Vec3::from(f.eye) - Vec3::from(f.prev_eye)).distance(Vec3::new(3.0, 1.0, 0.5)) < 0.02);
        // Another origin: the same picture.
        let other = uniform(&now, &past, origin + Vec3::splat(4096.0), UVec2::new(1280, 720), 1.0);
        let a = matrix(f.prev_clip_from_world).project_point3(point);
        let b = matrix(other.prev_clip_from_world).project_point3(point - Vec3::splat(4096.0));
        assert!(a.distance(b) < 1e-5, "{a} {b}");
    }

    /// Plaster and blood take [`Signals`]' light: after the reference was shown they kept its last picture,
    /// the sky black and the sunlit ground white, wherever the camera went.
    #[test]
    fn nothing_keeps_the_light_of_an_older_way_of_cleaning_it() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions { enable: true, ..default() }, ..default() },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = bevy::tasks::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("the no-op adapter");
        let (device, _queue) = bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("the no-op device");
        let mut work = Work::default();
        let (denoiser, reference, reconstruction) = ((false, false), (true, false), (false, true));
        for (was, is) in [(denoiser, reference), (reference, reconstruction), (reconstruction, denoiser), (denoiser, reconstruction), (reconstruction, reference), (reference, denoiser)] {
            work.hold(&device, [16, 9], was.0, was.1);
            let before = work.best(work.raw.as_ref().unwrap()).map(Clone::clone);
            work.hold(&device, [16, 9], is.0, is.1);
            let raw = work.raw.as_ref().unwrap();
            let now = work.best(raw).map(Clone::clone);
            assert!(now != before, "{was:?} to {is:?}");
            assert_eq!(now == [raw.diffuse.clone(), raw.specular.clone()], is == reconstruction, "{was:?} to {is:?}");
            assert_eq!((work.history.is_some(), work.sums.is_some()), (is == denoiser, is == reference));
        }
    }

    /// 0 is what common.wgsl `pt_contact` gives back 1 for, bit for bit.
    #[test]
    fn the_contact_shade_is_0_where_it_is_the_rays_own() {
        let (at, size) = (shot(Vec3::ZERO, Vec2::ZERO), UVec2::new(1280, 720));
        let f = uniform(&at, &at, Vec3::ZERO, size, 1.0);
        assert_eq!((f.contact, f.contact_reach), (CONTACT - 1.0, CONTACT_REACH));
    }

    /// The row at 1 is 0 to shade.wgsl, which then reads nothing and changes nothing; a frame's weight in the mean is of
    /// its time, not of their number.
    #[test]
    fn shadow_contrast_at_one_is_none() {
        let taken = |contrast: f32| 1.0 - contrast.clamp(0.2, 1.0);
        assert_eq!((taken(1.0), taken(0.0)), (0.0, 0.8));
        let (at, size) = (shot(Vec3::ZERO, Vec2::ZERO), UVec2::new(1280, 720));
        assert_eq!(uniform(&at, &at, Vec3::ZERO, size, 1.0).shade, taken(SHADOW_CONTRAST));
        let left = |ms: f32, frames: i32| (1.0 - shade_rate(ms)).powi(frames);
        assert!((left(8.0, 100) - left(32.0, 25)).abs() < 1e-3);
    }

    #[test]
    fn a_pixels_cone_is_the_views_angle_over_its_rows() {
        let cone = shot(Vec3::ZERO, Vec2::ZERO).pixel_cone(720);
        assert!((cone - 2.0 * 0.6f32.tan() / 720.0).abs() < 1e-7);
    }

    #[test]
    fn a_cut_a_new_size_and_another_view_start_the_history_over() {
        let mut world = World::new();
        let (view, other) = (world.spawn_empty().id(), world.spawn_empty().id());
        let size = UVec2::new(1280, 720);
        let past = Past { view, camera: camera(7), size, origin: Vec3::ZERO, shot: shot(Vec3::ZERO, Vec2::ZERO) };
        assert!(cut(None, view, &camera(8), size));
        assert!(!cut(Some(&past), view, &camera(8), size));
        assert!(cut(Some(&past), view, &camera(9), size), "a frame between was not traced");
        assert!(cut(Some(&past), other, &camera(8), size));
        assert!(cut(Some(&past), view, &camera(8), size / 2));
        assert!(cut(Some(&past), view, &UpscaleCamera { translation: Vec3::X * 500.0, ..camera(8) }, size));
        assert!(cut(Some(&past), view, &UpscaleCamera { swap_generation: 1, ..camera(8) }, size));
    }

    #[test]
    fn the_jitter_alone_does_not_start_the_reference_over() {
        let still = shot(Vec3::ONE, Vec2::ZERO);
        assert!(still.still(&shot(Vec3::ONE, Vec2::splat(0.4))));
        assert!(!still.still(&shot(Vec3::ONE * 1.01, Vec2::ZERO)));
    }

    #[test]
    fn the_developers_views_have_names() {
        assert_eq!(view_named("raw-diffuse"), Some(1));
        assert_eq!(view_named(" traced-instance "), Some(10));
        assert_eq!(view_named("lit"), None);
    }

    /// With path tracing not asked for, the plugin adds nothing of these parts.
    #[test]
    fn not_asked_for_nothing_is_added() {
        assert!(!crate::path_tracing::asked());
        let mut app = App::new();
        app.insert_sub_app(RenderApp, bevy::app::SubApp::new());
        app.add_plugins(crate::path_tracing::PathTracingPlugin);
        let world = app.sub_app(RenderApp).world();
        assert!(world.get_resource::<Work>().is_none() && world.get_resource::<Eye>().is_none() && world.get_resource::<Kernels>().is_none());
    }
}
