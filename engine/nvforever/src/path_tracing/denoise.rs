//! Records the denoiser and the composite (nvf_pathtrace::denoise) in the world camera's view.

use bevy::core_pipeline::{core_3d::NvfSurfaceBuffer, prepass::ViewPrepassTextures, Core3d};
use bevy::prelude::*;
use bevy::render::{
    diagnostic::RecordDiagnostics,
    renderer::{RenderContext, RenderDevice, ViewQuery},
    view::ViewTarget,
    RenderApp,
};

use super::frame::{surfaces, Frame, Work};
use super::trace::Kernels;
use super::PtPass;

pub(super) fn build(app: &mut App) {
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app.add_systems(Core3d, (denoise.in_set(PtPass::Denoise), composite.in_set(PtPass::Composite)));
}

/// This frame's traced light through the history. Rests while Ray Reconstruction takes the light as
/// it is, and in the reference.
fn denoise(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures)>,
    frame: Option<Res<Frame>>,
    kernels: Res<Kernels>,
    mut work: ResMut<Work>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity && !f.reference) else { return };
    if super::reconstructing() || work.raw_of != Some(frame.number) {
        return;
    }
    let (Some(denoiser), Some(no_motion)) = (kernels.denoiser(), work.no_motion()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    let work = &mut *work;
    let (Some(raw), Some(history)) = (work.raw.as_ref(), work.history.as_mut()) else { return };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_denoise");
    denoiser.record(device.wgpu_device(), ctx.command_encoder(), &frame.uniform, &surfaces, raw, history);
    span.end(ctx.command_encoder());
    work.denoised_of = Some(frame.number);
}

/// Which light the composite adds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Light {
    Raw,
    Denoised,
    Mean,
}

/// The best there is of frame `number`; none where nothing was traced for a frame that says it was.
/// `raw_view`: a developer's view of the traced light itself.
fn light(number: u32, raw_view: bool, [raw, denoised, mean]: [Option<u32>; 3]) -> Option<Light> {
    let is_now = |of: Option<u32>| of == Some(number);
    match () {
        () if raw_view && is_now(raw) => Some(Light::Raw),
        () if is_now(mean) => Some(Light::Mean),
        () if is_now(denoised) => Some(Light::Denoised),
        () if is_now(raw) => Some(Light::Raw),
        () => None,
    }
}

/// The light onto the picture, times each surface's colour and the share the fog lets through.
#[allow(clippy::too_many_arguments)]
pub(super) fn composite(
    view: ViewQuery<(Entity, &NvfSurfaceBuffer, &ViewPrepassTextures, &ViewTarget)>,
    frame: Option<Res<Frame>>,
    kernels: Res<Kernels>,
    (work, air): (Res<Work>, Res<super::fog::AirWork>),
    device: Res<RenderDevice>,
    mut said: Local<bool>,
    mut ctx: RenderContext,
) {
    let (entity, buffer, prepass, target) = view.into_inner();
    let Some(frame) = frame.filter(|f| f.view == entity) else { return };
    let (Some(kernel), Some(no_motion), Some(raw)) = (kernels.composite(), work.no_motion(), work.raw.as_ref()) else { return };
    let Some(surfaces) = surfaces(buffer, prepass, &no_motion) else { return };
    if target.main_texture_format() != kernel.format {
        if !std::mem::replace(&mut *said, true) {
            warn!("path tracing: the picture is {:?}, not {:?}: no light is added", target.main_texture_format(), kernel.format);
        }
        return;
    }
    let raw_view = nvf_pathtrace::trace::view_is_raw(frame.shown);
    let light = match light(frame.number, raw_view, [work.raw_of, work.denoised_of, work.sums_of]) {
        Some(Light::Mean) => work.sums.as_ref().map(|s| [&s.diffuse, &s.specular]),
        Some(Light::Denoised) => work.history.as_ref().map(|h| h.result()),
        Some(Light::Raw) => Some([&raw.diffuse, &raw.specular]),
        // The uniform says so, and the shader reads no light.
        None if !frame.traced => Some([&raw.diffuse, &raw.specular]),
        None => None,
    };
    let Some(light) = light else { return };
    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let span = diagnostics.time_span(ctx.command_encoder(), "nvf_path_composite");
    kernel.record(device.wgpu_device(), ctx.command_encoder(), &frame.uniform, &surfaces, light, air.air(frame.number), target.main_texture_view(), frame.size.to_array(), frame.shown);
    span.end(ctx.command_encoder());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_composite_takes_this_frames_best_light() {
        let (now, old) = (Some(5), Some(4));
        assert_eq!(light(5, false, [now, now, None]), Some(Light::Denoised));
        assert_eq!(light(5, false, [now, old, None]), Some(Light::Raw), "Ray Reconstruction, or the denoiser not made yet");
        assert_eq!(light(5, false, [now, None, now]), Some(Light::Mean));
        assert_eq!(light(5, true, [now, now, None]), Some(Light::Raw));
        assert_eq!(light(5, false, [old, old, None]), None, "never another frame's");
    }
}
