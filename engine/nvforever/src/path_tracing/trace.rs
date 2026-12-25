//! Records the integrator (nvf_pathtrace::trace) in the world camera's view, and makes the kernels.

use std::sync::{Arc, OnceLock};
use std::time::Instant;

use bevy::core_pipeline::{core_3d::NvfSurfaceBuffer, prepass::ViewPrepassTextures, Core3d};
use bevy::prelude::*;
use bevy::render::{
    diagnostic::RecordDiagnostics,
    render_resource::{PipelineCache, RENDER_DEVICE_API_GATE},
    renderer::{RenderContext, RenderDevice, ViewQuery},
    RenderApp, RenderStartup,
};
use nvf_pathtrace::denoise::{Composite, Denoiser};
use nvf_pathtrace::fog::Fogger;
use nvf_pathtrace::night_sky::{NightSky, Veil};
use nvf_pathtrace::sky::Sky;
use nvf_pathtrace::trace::{Accumulator, Traced, Tracer};
use nvf_pathtrace::SceneLayouts;

use super::frame::{surfaces, Frame, Work};
use super::scene::{SceneBindings, SceneEmitters};
use super::PtPass;

/// The scene's library (contract.wgsl "THE SCENE'S LIBRARY"), each part after what it calls.
const LIBRARY: &[&str] = &[nvf_pathtrace::scene::SCENE, nvf_pathtrace::surface::MATERIAL, nvf_pathtrace::surface::LIGHT];

/// The world camera's main texture while path tracing acts (HDR).
pub(super) const PICTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

/// Render world: the kernels, each once it is made on the thread of [`make`].
#[derive(Resource, Clone, Default)]
pub(super) struct Kernels(Arc<Slots>);

#[derive(Default)]
struct Slots {
    composite: OnceLock<Composite>,
    denoiser: OnceLock<Denoiser>,
    accumulator: OnceLock<Accumulator>,
    tracer: OnceLock<Tracer>,
    fogger: OnceLock<Fogger>,
    sky: OnceLock<Sky>,
    night: OnceLock<(Veil, NightSky)>,
}

impl Kernels {
    pub(super) fn composite(&self) -> Option<&Composite> {
        self.0.composite.get()
    }

    pub(super) fn denoiser(&self) -> Option<&Denoiser> {
        self.0.denoiser.get()
    }

    pub(super) fn tracer(&self) -> Option<&Tracer> {
        self.0.tracer.get()
    }

    pub(super) fn fogger(&self) -> Option<&Fogger> {
        self.0.fogger.get()
    }

    pub(super) fn sky(&self) -> Option<&Sky> {
        self.0.sky.get()
    }

    pub(super) fn night(&self) -> Option<&(Veil, NightSky)> {
        self.0.night.get()
    }
}

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.init_resource::<Kernels>().add_systems(RenderStartup, start).add_systems(Core3d, record.in_set(PtPass::Trace));
}

/// As soon as the device is there: cold, the driver takes a second or more over them.
fn start(kernels: Res<Kernels>, device: Res<RenderDevice>, pipelines: Res<PipelineCache>) {
    // A device that cannot is refused, with its reason, by scene.rs.
    if !super::on() || nvf_pathtrace::supported(device.features(), &device.limits()).is_err() {
        return;
    }
    let (slots, device, cache) = (kernels.0.clone(), device.wgpu_device().clone(), pipelines.wgpu_pipeline_cache().cloned());
    let spawned = std::thread::Builder::new().name("path tracing kernels".into()).spawn(move || {
        let start = Instant::now();
        match make(&slots, &device, cache.as_ref()) {
            Ok(()) => {
                info!("path tracing: the kernels: {:.1} ms on a thread of their own", start.elapsed().as_secs_f64() * 1e3);
                crate::pipeline_disk_cache::outside_pipelines_made();
            }
            Err(why) => {
                error!("path tracing: a kernel was not made: {why}");
                super::settings::refused("a shader could not be made".into());
            }
        }
    });
    if let Err(e) = spawned {
        error!("path tracing: no thread for the kernels: {e}");
        super::settings::refused("a shader could not be made".into());
    }
}

/// The composite first: with it alone the picture is lit, if flatly.
fn make(slots: &Slots, device: &wgpu::Device, cache: Option<&wgpu::PipelineCache>) -> Result<(), String> {
    let gate = || RENDER_DEVICE_API_GATE.read().unwrap_or_else(std::sync::PoisonError::into_inner);
    let composite = {
        let _gate = gate();
        Composite::new(device, PICTURE_FORMAT, cache)?
    };
    let _ = slots.composite.set(composite);
    let sky = {
        let _gate = gate();
        Sky::new(device, crate::physical_ibl::TRACED_SIDE, cache)?
    };
    let _ = slots.sky.set(sky);
    let night = {
        let _gate = gate();
        (Veil::new(device, PICTURE_FORMAT, crate::sky::SKY_DEPTH_FROM, cache)?, NightSky::new(device, PICTURE_FORMAT, cache)?)
    };
    let _ = slots.night.set(night);
    let (denoiser, accumulator) = {
        let _gate = gate();
        (Denoiser::new(device, cache)?, Accumulator::new(device, cache)?)
    };
    let _ = slots.denoiser.set(denoiser);
    let _ = slots.accumulator.set(accumulator);
    // Made like the scene's own, so its groups fit [observed: pt-check binds such groups].
    let layouts = SceneLayouts::new(device);
    let tracer = {
        let _gate = gate();
        Tracer::new(device, &layouts.scene, &layouts.arrays, LIBRARY, cache)?
    };
    let _ = slots.tracer.set(tracer);
    let fogger = {
        let _gate = gate();
        Fogger::new(device, &layouts.scene, &layouts.arrays, LIBRARY, cache)?
    };
    let _ = slots.fogger.set(fogger);
    Ok(())
}

/// The traced light of the world camera's surfaces, and the reference's mean of it.
pub(super) fn record(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures)>,
    frame: Option<Res<Frame>>,
    (bindings, emitters): (Option<Res<SceneBindings>>, Option<Res<SceneEmitters>>),
    (kernels, air): (Res<Kernels>, Res<super::fog::AirWork>),
    mut work: ResMut<Work>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && f.traced) else { return };
    let (Some(bindings), Some(emitters), Some(tracer), Some(no_motion)) = (bindings, emitters, kernels.tracer(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    let work = &mut *work;
    let Some(raw) = work.raw.as_ref() else { return };
    let device = device.wgpu_device();
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_trace");
    let traced = Traced { groups: [&bindings.scene, &bindings.arrays], listed: &emitters.0, windows: air.windows() };
    let cache = diagnostics.time_span(ctx.command_encoder(), "nvf_path_cache");
    let aimed = tracer.light_cache(device, ctx.command_encoder(), &frame.uniform, &surfaces, &traced, raw);
    cache.end(ctx.command_encoder());
    tracer.rays(device, ctx.command_encoder(), &frame.uniform, &surfaces, &traced, &aimed, raw);
    work.raw_of = Some(frame.number);
    if frame.reference {
        if let (Some(accumulator), Some(sums)) = (kernels.0.accumulator.get(), work.sums.as_ref()) {
            accumulator.record(device, ctx.command_encoder(), &frame.uniform, raw, sums);
            work.sums_of = Some(frame.number);
        }
    }
    span.end(ctx.command_encoder());
}
