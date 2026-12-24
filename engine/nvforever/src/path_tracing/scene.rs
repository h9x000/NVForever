//! The scene's structures: one bottom level structure a mesh, one top level structure a frame, the
//! instance and geometry tables, and the two bind groups every tracing kernel takes.
//!
//! - [`admit`] (`RenderStartup`): whether the device can. Only then do the mesh allocator's slabs
//!   become readable by structures and kernels, and only then is there a [`structures::Scene`].
//! - [`gather`] (`ExtractSchedule`): the shapes of the current place, seen or not, and the joints of
//!   the actors skinned this frame, by the rules in [`judge`].
//! - [`prepare`] (`Render`, `PrepareBindGroups`): what is built this frame, the tables' changed rows
//!   ([`tables`]), and [`SceneBindings`].
//! - [`record`] (`Core3d`, [`super::PtPass::Build`]): vertices moved, structures built, in the first view
//!   drawn, ahead of every ray.

use bevy::core_pipeline::Core3d;
use bevy::prelude::*;
use bevy::render::mesh::allocator::{MeshAllocator, MeshAllocatorSettings};
use bevy::render::mesh::RenderMesh;
use bevy::render::render_asset::RenderAssets;
use bevy::render::renderer::{RenderAdapter, RenderContext, RenderDevice, RenderQueue};
use bevy::render::storage::GpuShaderBuffer;
use bevy::render::texture::GpuImage;
use bevy::render::{init_gpu_resource, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};

mod gather;
mod judge;
mod stats;
mod structures;
mod tables;
mod view;

use super::clouds::CloudTable;
use super::lights::LightTable;
use super::materials::MaterialTable;

/// Render world: contract.wgsl's groups 1 and 2, complete, with this frame's top level structure.
/// Absent until the scene can be traced; the tracer then leaves the picture as it is.
#[derive(Resource, Clone)]
pub(crate) struct SceneBindings {
    pub(crate) scene_layout: wgpu::BindGroupLayout,
    pub(crate) arrays_layout: wgpu::BindGroupLayout,
    pub(crate) scene: wgpu::BindGroup,
    pub(crate) arrays: wgpu::BindGroup,
}

/// Render world: the shapes in that structure that glow with no lamp to stand for them, which the tracer
/// asks for light directly. There with the first [`SceneBindings`].
#[derive(Resource, Clone)]
pub(crate) struct SceneEmitters(pub(crate) nvf_pathtrace::aim::Listed);

/// Render world: the point scene space is relative to this frame (`PtInfo::origin`), a multiple of
/// [`ORIGIN_STEP`] near the eye, settled at extraction ([`SceneSystems::Extract`]).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct SceneOrigin(pub(crate) Vec3);

pub(crate) const ORIGIN_STEP: f32 = 4096.0;

/// What the other parts order themselves by.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SceneSystems {
    /// `ExtractSchedule`: after it [`SceneOrigin`] is this frame's.
    Extract,
    /// `Render`: before it the material and light tables are this frame's, their buffers written.
    Prepare,
}

pub(super) fn build(app: &mut App) {
    if let Some(render) = app.get_sub_app_mut(RenderApp) {
        render
            .init_resource::<SceneOrigin>()
            // The allocator copies the usages of its slabs as it is made.
            .add_systems(RenderStartup, admit.before(init_gpu_resource::<MeshAllocator>))
            .configure_sets(ExtractSchedule, SceneSystems::Extract)
            .configure_sets(Render, SceneSystems::Prepare.in_set(RenderSystems::PrepareBindGroups))
            .add_systems(ExtractSchedule, (gather::gather, gather::moves).chain().in_set(SceneSystems::Extract).run_if(resource_exists::<structures::Scene>))
            .add_systems(Render, prepare.in_set(SceneSystems::Prepare).run_if(resource_exists::<structures::Scene>))
            .add_systems(Core3d, record.in_set(super::PtPass::Build).run_if(resource_exists::<structures::Scene>));
    }
    view::build(app);
}

/// Why this device does not trace paths, or what admitted it all the same.
fn answer(features: wgpu::Features, limits: &wgpu::Limits, info: &wgpu::AdapterInfo) -> Result<Option<String>, String> {
    nvf_pathtrace::supported(features, limits)?;
    let rule = crate::rtgi_volume::driver_rule(info);
    if rule == crate::rtgi_volume::DriverRule::KnownCrash {
        return Err("AMD integrated graphics on Windows lose the device with ray queries (issue #8069)".into());
    }
    Ok(rule.admitted_anyway())
}

fn admit(mut commands: Commands, adapter: Res<RenderAdapter>, device: Res<RenderDevice>, queue: Res<RenderQueue>, mut settings: ResMut<MeshAllocatorSettings>) {
    let info = adapter.get_info();
    let made = answer(crate::rt_settings::ray_features(device.wgpu_device()), &device.limits(), &info).and_then(|anyway| structures::Scene::new(device.wgpu_device(), &queue).map(|scene| (scene, anyway)));
    match made {
        Ok((scene, anyway)) => {
            if let Some(line) = anyway {
                info!("path tracing: {line}");
            }
            info!("path tracing: on ({})", info.name);
            settings.extra_buffer_usages |= wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::STORAGE;
            commands.insert_resource(scene);
            commands.insert_resource(gather::Shapes::default());
            if crate::dev_aids::var(stats::AID).is_some_and(|v| v.trim() == "1") {
                commands.insert_resource(stats::Stats::new(device.wgpu_device(), &queue));
            }
        }
        Err(why) => refuse(&why),
    }
}

/// The raster lighting comes back, and says why.
fn refuse(why: &str) {
    super::settings::refused(why.to_string());
}

fn prepare(
    mut commands: Commands,
    (mut scene, mut shapes): (ResMut<structures::Scene>, ResMut<gather::Shapes>),
    stats: Option<ResMut<stats::Stats>>,
    origin: Res<SceneOrigin>,
    (meshes, allocator): (Res<RenderAssets<RenderMesh>>, Res<MeshAllocator>),
    (materials, lights, clouds): (Res<MaterialTable>, Res<LightTable>, Res<CloudTable>),
    (buffers, images, time): (Res<RenderAssets<GpuShaderBuffer>>, Res<RenderAssets<GpuImage>>, Res<Time>),
    (device, queue): (Res<RenderDevice>, Res<RenderQueue>),
) {
    let given = structures::Given { device: device.wgpu_device(), queue: &queue, origin: origin.0, meshes: &meshes, allocator: &allocator, materials: &materials, lights: &lights, clouds: &clouds, buffers: &buffers, images: &images, seconds: time.elapsed_secs_wrapped() };
    let made = nvf_pathtrace::scoped(given.device, "the traced scene", || {
        let bindings = scene.prepare(&mut shapes, &given);
        scene.write_jobs(given.device, given.queue);
        let eye = shapes.eye;
        commands.insert_resource(SceneEmitters(scene.emitters(&given, eye).clone()));
        bindings
    });
    match made {
        Ok(Some(bindings)) => commands.insert_resource(bindings),
        Ok(None) => {}
        Err(why) => {
            // Out of memory most likely: the raster lighting comes back for the rest of the run.
            refuse(&why);
            commands.remove_resource::<SceneBindings>();
            commands.remove_resource::<structures::Scene>();
        }
    }
    if let Some(mut stats) = stats {
        stats.frame(&shapes, &scene.counts);
    }
}

fn record(mut scene: ResMut<structures::Scene>, stats: Option<ResMut<stats::Stats>>, device: Res<RenderDevice>, mut ctx: RenderContext) {
    let device = device.wgpu_device();
    match stats {
        Some(mut stats) => {
            if let Some(done) = stats.record(device, |encoder| scene.record(device, encoder)) {
                ctx.add_command_buffer(done);
            }
        }
        None => {
            scene.record(device, ctx.command_encoder());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With path tracing not asked for, the plugin adds nothing at all ([`super::super::on`]).
    #[test]
    fn not_asked_for_nothing_is_added() {
        assert!(!crate::path_tracing::asked());
        let mut app = App::new();
        app.insert_sub_app(RenderApp, bevy::app::SubApp::new());
        let before = app.sub_app(RenderApp).world().components().len();
        app.add_plugins(crate::path_tracing::PathTracingPlugin);
        assert_eq!(app.sub_app(RenderApp).world().components().len(), before);
        assert!(app.sub_app(RenderApp).world().get_resource::<SceneOrigin>().is_none());
    }
}
