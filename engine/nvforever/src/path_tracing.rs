//! Path tracing (docs/design/path-tracing.md) [design]: an engineering choice of NVForever's, not
//! the original game's. The row **Path tracing** (`path-tracing`, off in every preset, read at the
//! start) replaces the raster lighting of the opaque picture with light found by tracing rays
//! through a structure of the whole loaded scene:
//!
//! 1. the main opaque pass writes surfaces instead of lit colour (the surface buffer under the def
//!    `NVF_PT`, `contract.wgsl` "The surfaces");
//! 2. [`scene`] keeps one acceleration structure a mesh and one top level structure a frame;
//!    [`materials`] and [`lights`] keep the tables a hit is shaded from;
//! 3. [`trace`] finds the direct and the bounced light of each pixel;
//! 4. [`denoise`] filters it and adds it to the picture, before water, glass, particles, the
//!    upscaler and the tone map, which stay as they are.
//!
//! While it acts every raster light source of the opaque picture and every effect that stands for
//! one is off ([`settings`]); the player's stored rows are never written.
//!
//! **Off** ([`on`] false: every preset, a device without ray queries): this module adds no system,
//! resource, def, target or buffer usage.
//!
//! The kernels, and the layouts the parts share (`contract.wgsl`, `layout`), are in the crate
//! nvf-pathtrace.

// Until the parts are merged: each is written against the others' items.
#![allow(dead_code)]

use bevy::prelude::*;
use bevy::render::RenderApp;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub(crate) mod denoise;
pub(crate) mod frame;
pub(crate) mod lights;
pub(crate) mod materials;
pub(crate) mod rr;
pub(crate) mod scene;
pub(crate) mod settings;
pub(crate) mod trace;

const UNSET: u8 = 0;
const OFF: u8 = 1;
const ASKED: u8 = 2;
const REFUSED: u8 = 3;
static STATE: AtomicU8 = AtomicU8::new(UNSET);

/// Fix the run's choice (main.rs, before the renderer is made). Later calls change nothing.
pub(crate) fn set(asked: bool) {
    let _ = STATE.compare_exchange(UNSET, if asked { ASKED } else { OFF }, Ordering::Relaxed, Ordering::Relaxed);
}

/// Whether the run asked for path tracing at its start, refused since or not: what is fixed before
/// the device is known (Physical lighting, the surface buffer's targets, the shader defs) goes by it.
pub(crate) fn asked() -> bool {
    matches!(STATE.load(Ordering::Relaxed), ASKED | REFUSED)
}

/// Whether path tracing acts: asked for, and not refused by the device.
pub(crate) fn on() -> bool {
    STATE.load(Ordering::Relaxed) == ASKED
}

/// The device cannot (scene.rs, once, as the renderer is made): the raster lighting comes back.
pub(crate) fn refuse() {
    let _ = STATE.compare_exchange(ASKED, REFUSED, Ordering::Relaxed, Ordering::Relaxed);
}

/// Whether DLSS Ray Reconstruction takes the traced light as it is this frame (rr.rs): the denoiser
/// then rests, and the composite adds [`frame::Signals`]' raw light.
static RECONSTRUCTING: AtomicBool = AtomicBool::new(false);

pub(crate) fn reconstructing() -> bool {
    RECONSTRUCTING.load(Ordering::Relaxed)
}

pub(crate) fn set_reconstructing(on: bool) {
    RECONSTRUCTING.store(on, Ordering::Relaxed);
}

/// The order of the path tracer's passes in `Core3d`: all between the opaque pass (its surfaces
/// resolved) and `fsr::capture_opaque` / the transmissive pass.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PtPass {
    /// Skinned vertices, bottom and top level structures.
    Build,
    Trace,
    Denoise,
    /// Added to the main texture.
    Composite,
}

pub(crate) struct PathTracingPlugin;

impl Plugin for PathTracingPlugin {
    fn build(&self, app: &mut App) {
        if !asked() {
            return;
        }
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            use bevy::core_pipeline::{core_3d::main_opaque_pass_3d, Core3d, Core3dSystems};
            render_app.configure_sets(
                Core3d,
                (PtPass::Build, PtPass::Trace, PtPass::Denoise, PtPass::Composite)
                    .chain()
                    .in_set(Core3dSystems::MainPass)
                    .after(main_opaque_pass_3d)
                    .before(crate::fsr::capture_opaque)
                    .before(bevy::pbr::main_transmissive_pass_3d),
            );
        }
        scene::build(app);
        materials::build(app);
        lights::build(app);
        frame::build(app);
        trace::build(app);
        denoise::build(app);
        rr::build(app);
    }
}
