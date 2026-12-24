//! DLSS Ray Reconstruction (docs/design/dlss-ray-reconstruction.md): what it takes from the path
//! tracer beside the picture (its guides, made by nvf-pathtrace's `guides`), and when it acts.
//!
//! It denoises and upscales at once, in the place of DLSS Super Resolution, so it acts only where
//! DLSS is the upscaler. [`decide`] says so once a frame, before DLSS's options are set;
//! [`fill`] makes the guides once the light is traced. Whatever keeps it out, the path tracer's own
//! denoiser runs; a call of its that fails keeps it out for the session.

use bevy::core_pipeline::{core_3d::NvfSurfaceBuffer, prepass::ViewPrepassTextures, Core3d};
use bevy::prelude::*;
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::view::ExtractedView;
use bevy::render::{Render, RenderApp, RenderSystems};
use nvf_pathtrace::guides::{Kernel, Rays, Source, Textures};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use super::frame::{Frame, Signals};
use super::settings::tuned;
use super::{set_reconstructing, PtPass};
use crate::dlss::RrState;
use crate::upscaler::prep::{PreparedUpscale, UpscaleSettings};

/// The developer aid: `neutral` gives Ray Reconstruction made-up guides (one grey, one roughness,
/// normals from the depth) for whatever picture there is, traced or not: a proof of the calls and
/// the sizes, not of the picture.
const AID: &str = "NVF_PLAY_DEBUG_RAY_RECONSTRUCTION";

/// Which denoiser the traced light goes through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denoiser {
    RayReconstruction,
    BuiltIn(Why),
}

/// Why it is not Ray Reconstruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Another upscaler or none, or DLSS cannot draw.
    NoDlss,
    FilesMissing,
    GpuNotSupported,
    DriverOld,
    Failed,
    /// By the player (window.rs).
    SwitchedOff,
}

impl Why {
    pub(super) fn text(self) -> &'static str {
        match self {
            Why::NoDlss => "DLSS does not draw the camera",
            Why::FilesMissing => "its files are missing",
            Why::GpuNotSupported => "not on this GPU",
            Why::DriverOld => "the NVIDIA driver is too old",
            Why::Failed => "Ray Reconstruction failed or was refused",
            Why::SwitchedOff => "Ray Reconstruction is switched off",
        }
    }
}

/// The denoiser of a traced frame.
fn choose(dlss_draws: bool, state: RrState) -> Denoiser {
    if !dlss_draws {
        return Denoiser::BuiltIn(Why::NoDlss);
    }
    match state {
        RrState::Ready => Denoiser::RayReconstruction,
        RrState::NotLoaded => Denoiser::BuiltIn(Why::NoDlss),
        RrState::FilesMissing => Denoiser::BuiltIn(Why::FilesMissing),
        RrState::GpuNotSupported => Denoiser::BuiltIn(Why::GpuNotSupported),
        RrState::DriverOld => Denoiser::BuiltIn(Why::DriverOld),
        RrState::Failed => Denoiser::BuiltIn(Why::Failed),
    }
}

/// [`denoiser`]'s answer: 0 none, 1 Ray Reconstruction, 2 and on [`WHYS`].
static CHOSEN: AtomicU8 = AtomicU8::new(0);
const WHYS: [Why; 6] = [Why::NoDlss, Why::FilesMissing, Why::GpuNotSupported, Why::DriverOld, Why::Failed, Why::SwitchedOff];

fn coded(chosen: Option<Denoiser>) -> u8 {
    match chosen {
        None => 0,
        Some(Denoiser::RayReconstruction) => 1,
        Some(Denoiser::BuiltIn(why)) => 2 + WHYS.iter().position(|w| *w == why).unwrap_or(0) as u8,
    }
}

fn decoded(code: u8) -> Option<Denoiser> {
    match code {
        0 => None,
        1 => Some(Denoiser::RayReconstruction),
        n => WHYS.get(usize::from(n) - 2).map(|why| Denoiser::BuiltIn(*why)),
    }
}

/// The denoiser of the last frame drawn, for the performance overlay; `None` while nothing is
/// traced.
pub(crate) fn denoiser() -> Option<Denoiser> {
    decoded(CHOSEN.load(Ordering::Relaxed))
}

/// Render world: the guides of this frame, of the frame's drawn size, for dlss/evaluate.rs to tag.
/// Absent while Ray Reconstruction does not act.
#[derive(Resource)]
pub(crate) struct Guides {
    /// The view they are of.
    view: Entity,
    pub(crate) size: UVec2,
    textures: Textures,
    /// [`fill`] made them this frame.
    filled: AtomicBool,
}

impl Guides {
    pub(crate) fn filled(&self) -> bool {
        self.filled.load(Ordering::Relaxed)
    }

    /// Whether they are of `view` drawn at `size`.
    pub(super) fn is_of(&self, view: Entity, size: UVec2) -> bool {
        self.view == view && self.size == size
    }

    pub(super) fn all(&self) -> &Textures {
        &self.textures
    }

    /// Diffuse albedo, specular albedo, normal and roughness, specular hit distance.
    pub(crate) fn textures(&self) -> [&wgpu::Texture; 4] {
        [&self.textures.diffuse_albedo, &self.textures.specular_albedo, &self.textures.normal_roughness, &self.textures.specular_hit_distance]
    }
}

/// Render world: whether the last frame drawn had what the guides are made from. Ray
/// Reconstruction so starts one frame after the tracer and stops one frame after it.
#[derive(Resource, Default)]
struct Traced(AtomicBool);

/// Render world: the developer aid's made-up guides.
#[derive(Resource)]
struct Neutral;

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    if crate::dev_aids::var(AID).is_some_and(|v| v.trim() == "neutral") {
        info!("path tracing: developer aid {AID}=neutral, Ray Reconstruction with made-up guides");
        render_app.insert_resource(Neutral);
    }
    render_app
        .init_resource::<Traced>()
        .add_systems(Render, decide.in_set(RenderSystems::PrepareResources).after(crate::upscaler::prep::prepare).before(crate::dlss::configure))
        .add_systems(Core3d, fill.after(PtPass::Trace).before(PtPass::Denoise));
}

/// Whether Ray Reconstruction takes this frame's light, before anything of the frame is recorded.
fn decide(mut commands: Commands, views: Query<(Entity, &PreparedUpscale)>, traced: Res<Traced>, guides: Option<ResMut<Guides>>, device: Res<RenderDevice>, mut said: Local<Option<Denoiser>>) {
    let drawn = views.iter().find(|(_, prepared)| matches!(prepared.camera.settings, UpscaleSettings::Dlss(_)));
    let traced = traced.0.swap(false, Ordering::Relaxed) && super::on();
    let chosen = traced.then(|| match choose(drawn.is_some(), crate::dlss::rr_state()) {
        // The reference is a mean of its own.
        Denoiser::RayReconstruction if tuned("reconstruct", 1.0) <= 0.0 || tuned("reference", 0.0) > 0.0 => Denoiser::BuiltIn(Why::SwitchedOff),
        chosen => chosen,
    });
    CHOSEN.store(coded(chosen), Ordering::Relaxed);
    if chosen.is_some() && chosen != *said {
        *said = chosen;
        match chosen {
            Some(Denoiser::BuiltIn(why)) => info!("path tracing: the built-in denoiser ({})", why.text()),
            _ => info!("path tracing: DLSS Ray Reconstruction denoises and upscales"),
        }
    }
    let acts = drawn.filter(|_| chosen == Some(Denoiser::RayReconstruction));
    set_reconstructing(acts.is_some());
    let Some((view, prepared)) = acts else {
        if guides.is_some() {
            commands.remove_resource::<Guides>();
        }
        return;
    };
    match guides {
        Some(mut guides) if guides.size == prepared.render_size => {
            guides.view = view;
            guides.filled = AtomicBool::new(false);
        }
        _ => commands.insert_resource(Guides {
            view,
            size: prepared.render_size,
            textures: Textures::new(device.wgpu_device(), prepared.render_size.to_array()),
            filled: AtomicBool::new(false),
        }),
    }
}

/// The view's rays: its axes in the world and its projection without the jitter.
fn rays(rotation: Quat, clip_from_view: Mat4, near: f32) -> Rays {
    Rays::new(Mat3::from_quat(rotation).to_cols_array_2d(), clip_from_view.inverse().to_cols_array_2d(), near)
}

/// The guides from this frame's surfaces and signals. Runs also while Ray Reconstruction rests, to
/// say whether it could act ([`Traced`]).
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn fill(
    view: ViewQuery<(Entity, &ExtractedView, &PreparedUpscale, Option<&NvfSurfaceBuffer>, Option<&ViewPrepassTextures>)>,
    frame: Option<Res<Frame>>,
    signals: Option<Res<Signals>>,
    neutral: Option<Res<Neutral>>,
    traced: Res<Traced>,
    guides: Option<Res<Guides>>,
    device: Res<RenderDevice>,
    mut kernel: Local<Option<Kernel>>,
    mut ctx: RenderContext,
) {
    let (entity, extracted, prepared, surfaces, prepass) = view.into_inner();
    let size = prepared.render_size;
    let depth = prepass.and_then(|p| p.depth.as_ref()).map(|d| &*d.texture.default_view);
    let source = if neutral.is_some() {
        depth.map(|depth| Source::Neutral { depth })
    } else {
        let traced_here = frame.as_ref().is_some_and(|f| f.view == entity && f.size == size);
        let surface = |index| surfaces.and_then(|s| s.reader_view(index)).map(|v| &**v);
        match (surface(0), surface(1), surface(2), signals.as_ref().filter(|s| traced_here && s.size == size)) {
            (Some(surface_0), Some(surface_1), Some(surface_2), Some(signals)) => Some(Source::Surfaces { surface_0, surface_1, surface_2, specular: Some(&signals.specular) }),
            _ => None,
        }
    };
    if source.is_some() {
        traced.0.store(true, Ordering::Relaxed);
    }
    let Some(guides) = guides.filter(|g| g.view == entity) else { return };
    let Some(source) = source else {
        // Not traced after all: the denoiser and the composite go on as without it.
        set_reconstructing(false);
        return;
    };
    let device = device.wgpu_device();
    if kernel.is_none() {
        match Kernel::new(device) {
            Ok(made) => *kernel = Some(made),
            Err(why) => {
                crate::dlss::fail_rr(&why);
                set_reconstructing(false);
                return;
            }
        }
    }
    let Some(kernel) = kernel.as_ref() else { return };
    kernel.record(device, ctx.command_encoder(), &source, &rays(extracted.world_from_view.rotation(), extracted.clip_from_view, prepared.camera.near), &guides.textures);
    guides.filled.store(true, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_acts_only_where_dlss_draws_and_it_is_ready() {
        assert_eq!(choose(true, RrState::Ready), Denoiser::RayReconstruction);
        assert_eq!(choose(false, RrState::Ready), Denoiser::BuiltIn(Why::NoDlss), "another upscaler");
        for (state, why) in [
            (RrState::NotLoaded, Why::NoDlss),
            (RrState::FilesMissing, Why::FilesMissing),
            (RrState::GpuNotSupported, Why::GpuNotSupported),
            (RrState::DriverOld, Why::DriverOld),
            (RrState::Failed, Why::Failed),
        ] {
            assert_eq!(choose(true, state), Denoiser::BuiltIn(why));
        }
    }

    #[test]
    fn the_answer_survives_its_atomic() {
        let all = [None, Some(Denoiser::RayReconstruction)].into_iter().chain(WHYS.map(|w| Some(Denoiser::BuiltIn(w))));
        for chosen in all {
            assert_eq!(decoded(coded(chosen)), chosen);
        }
    }

    #[test]
    fn a_ray_through_the_middle_is_the_views_axis() {
        let looking_along_x = Transform::default().looking_to(Vec3::X, Vec3::Z).rotation;
        let lens = PerspectiveProjection { fov: 1.0, aspect_ratio: 16.0 / 9.0, near: 5.0, ..default() };
        let r = rays(looking_along_x, bevy::camera::CameraProjection::get_clip_from_view(&lens), 5.0);
        let close = |a: [f32; 3], b: [f32; 3]| assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-5), "{a:?} {b:?}");
        close(r.base, [1.0, 0.0, 0.0]);
        let up = 0.5f32.tan();
        close(r.y, [0.0, 0.0, up]);
        close(r.x, [0.0, -up * 16.0 / 9.0, 0.0]);
    }
}
