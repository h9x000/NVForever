//! Water, glass, smoke and marks in a path traced run: drawn after the traced light is in the picture,
//! they take their own from the same scene in their fragment shaders, by rays, from the air's grid or from
//! the traced light under them (nvf-pathtrace `mirror.wgsl`; which pipelines: nvf-assets
//! `traced_mirror.rs`). The groups those read are set in every pass of a sorted
//! phase (bevy_render `NvfPassBindGroups`): the world view's hold the scene, every other view's an empty
//! one, with which the shaders light as the raster does.

use bevy::prelude::*;
use bevy::render::{
    init_gpu_resource,
    mesh::allocator::MeshAllocator,
    render_phase::NvfPassBindGroups,
    render_resource::{BindGroupLayoutDescriptor, PipelineCache},
    renderer::{RenderDevice, RenderQueue},
    Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy::shader::Shader;
use nvf_pathtrace::mirror::{layouts, module, Mirror, GROUPS, LEAST_GROUPS};

use super::fog::AirWork;
use super::frame::{Frame, FramePrepared, Signals};
use super::scene::{SceneBindings, SceneSystems};

/// Where the shaders import the module from.
const PATH: &str = "embedded://nvforever/path_tracing/mirror.wesl";

/// `0`: water and glass keep the raster's light, to compare pictures and cost. `rest`: their pipelines can
/// trace and are given no scene, as while path tracing is switched off.
const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_MIRROR";

/// Kept, or the module would go.
#[derive(Resource)]
struct Module(#[allow(dead_code)] Handle<Shader>);

/// Render world.
#[derive(Resource)]
struct Mirrors {
    mirror: Mirror,
    /// What the frame's group was made of, and the group: of the last frames, whose air is in two grids by
    /// turns.
    frames: Vec<(Made, wgpu::BindGroup)>,
    /// The developer aid's `rest`.
    rest: bool,
}

/// The frame's uniform; its air's sum, mean and the rest without the sun; the sun's fine rays and its traced light.
type Made = (wgpu::Buffer, Option<[wgpu::TextureView; 3]>, Option<[wgpu::TextureView; 2]>);

pub(super) fn build(app: &mut App) {
    if let Some(mut shaders) = app.world_mut().get_resource_mut::<Assets<Shader>>() {
        let module = shaders.add(Shader::from_wesl(module(), PATH));
        app.insert_resource(Module(module));
    }
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        // The scene's `admit` runs ahead of the allocator.
        .add_systems(RenderStartup, start.after(init_gpu_resource::<MeshAllocator>))
        .add_systems(Render, prepare.in_set(RenderSystems::PrepareBindGroups).after(SceneSystems::Prepare).after(FramePrepared).run_if(resource_exists::<Mirrors>));
}

/// Before any pipeline is made: which ones trace is theirs for the run.
/// They stay while path tracing is switched off: [`prepare`] gives them no scene then.
fn start(mut commands: Commands, device: Res<RenderDevice>, queue: Res<RenderQueue>, pipelines: Res<PipelineCache>) {
    if !super::kept() {
        return;
    }
    let aid = crate::dev_aids::var(AID);
    if aid.as_deref().is_some_and(|v| v.trim() == "0") {
        info!("path tracing: developer aid {AID}=0, water and glass keep the raster's light");
        return;
    }
    let most = device.limits().max_bind_groups;
    if most < LEAST_GROUPS {
        info!("path tracing: water and glass keep the raster's light: the device binds {most} groups, {LEAST_GROUPS} needed");
        return;
    }
    let mirror = match Mirror::new(device.wgpu_device(), &queue) {
        Ok(mirror) => mirror,
        Err(why) => {
            warn!("path tracing: water and glass keep the raster's light: {why}");
            return;
        }
    };
    nvf_assets::traced_mirror::set(layouts().into_iter().map(|(label, entries)| BindGroupLayoutDescriptor::new(label, &entries)).collect());
    let _ = bevy::pbr::decal::NVF_TRACED_DECALS.set(nvf_assets::traced_mirror::opt_in);
    commands.insert_resource(NvfPassBindGroups { first: GROUPS[0], view: None, others: mirror.without.to_vec() });
    commands.insert_resource(Mirrors { mirror, frames: Vec::new(), rest: aid.is_some_and(|v| v.trim() == "rest") });
    // The last run's pipelines of water and glass can be made ahead.
    if let Some(list) = pipelines.pipeline_manifest() {
        list.admit_ray_queries();
    }
}

fn prepare(mut mirrors: ResMut<Mirrors>, mut groups: ResMut<NvfPassBindGroups>, (frame, signals): (Option<Res<Frame>>, Option<Res<Signals>>), scene: Option<Res<SceneBindings>>, air: Res<AirWork>, device: Res<RenderDevice>) {
    let mirrors = &mut *mirrors;
    groups.view = frame.zip(scene).filter(|_| super::on() && !mirrors.rest).map(|(frame, scene)| {
        // A frame that is not traced leaves the textures as an older one filled them.
        let signal = signals.filter(|_| frame.traced).map(|s| [s.denoised_diffuse.clone(), s.denoised_specular.clone()]);
        let of: Made = (frame.uniform.clone(), air.held().map(|(air, mean)| [air.sum().clone(), air.rays().clone(), mean.clone()]), signal);
        let at = mirrors.frames.iter().position(|(held, _)| *held == of).unwrap_or_else(|| {
            let group = mirrors.mirror.frame(device.wgpu_device(), &frame.uniform, air.held(), of.2.as_ref().map(|[a, b]| [a, b]));
            // The older of two goes, and with it the textures it held.
            if mirrors.frames.len() > 1 {
                mirrors.frames.remove(0);
            }
            mirrors.frames.push((of, group));
            mirrors.frames.len() - 1
        });
        (frame.view, vec![mirrors.frames[at].1.clone(), scene.scene.clone(), scene.arrays.clone()])
    });
    if groups.view.is_none() {
        mirrors.frames.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh_blend_shader_tests::{compose, declaration_difference, declarations, sources, vendored_modules};
    use bevy::shader::ShaderDefVal;
    use nvf_assets::traced_mirror::{OWN_GROUPS, TRACED_DECAL_DEF, TRACED_MIRROR_DEF};

    const WATER: &str = "embedded://nvforever/water.wesl";
    const NIF: &str = "embedded://nvf_assets/nif_material.wesl";
    const DECAL: &str = "embedded://bevy_pbr/render/pbr.wesl";

    fn modules() -> Vec<(String, String)> {
        let mut modules = vendored_modules();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for (package, root) in [("nvf_assets", src.join("../nvf-assets/src")), ("nvforever", src.join("src"))] {
            sources(&root, package, &root, &mut modules);
        }
        modules.iter_mut().for_each(|(_, text)| *text = text.replace("\r\n", "\n"));
        modules
    }

    fn defs(more: &[&'static str]) -> Vec<ShaderDefVal> {
        let mut defs: Vec<ShaderDefVal> = ["VERTEX_POSITIONS", "VERTEX_NORMALS", "VERTEX_UVS", "VERTEX_UVS_A", "VERTEX_OUTPUT_INSTANCE_INDEX", "AVAILABLE_STORAGE_BUFFER_BINDINGS__GE_3", "VIEW_TRANSMISSION_TEXTURE"].map(ShaderDefVal::from).to_vec();
        defs.extend([("MATERIAL_BIND_GROUP", 3), ("MAX_DIRECTIONAL_LIGHTS", 10), ("MAX_CASCADES_PER_LIGHT", 4), ("MAX_RECT_LIGHTS", 1)].map(|(d, n)| ShaderDefVal::UInt(d.into(), n)));
        defs.extend(more.iter().map(|d| ShaderDefVal::from(*d)));
        defs
    }

    /// A shader as it was before this: what is under the def alone taken out, and what is kept without it.
    fn before(source: &str) -> String {
        let mut out = String::new();
        let mut lines = source.split_inclusive('\n');
        while let Some(line) = lines.next() {
            if !line.trim_start().starts_with("@if(NVF_TRACED_MIRROR)") {
                out.push_str(line);
                continue;
            }
            let depth = |l: &str| l.matches('{').count() as i32 - l.matches('}').count() as i32;
            let mut open = depth(line);
            while open > 0 {
                open += depth(lines.next().expect("the item's end"));
            }
        }
        let out = out.replace("@if(!NVF_TRACED_MIRROR) ", "").replace("@if(NVF_PT || NVF_TRACED_MIRROR)", "@if(NVF_PT)");
        assert!(!out.lines().any(|l| !l.trim_start().starts_with("//") && l.contains(TRACED_MIRROR_DEF)), "every line found");
        out
    }

    fn variants() -> Vec<(&'static str, Vec<&'static str>)> {
        vec![
            (WATER, vec!["DEPTH_PREPASS", "NVF_WATER_PHYSICAL", "NVF_WATER_SEEN_BUFFER", "DISTANCE_FOG", "NVF_SUN_VISIBILITY"]),
            (WATER, vec!["NVF_WATER_PHYSICAL"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_PREMULTIPLIED_ALPHA", "PREMULTIPLY_ALPHA", "DISTANCE_FOG"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA", TRACED_DECAL_DEF, "DEPTH_PREPASS", "STANDARD_MATERIAL_NORMAL_MAP", "VERTEX_TANGENTS"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA", TRACED_DECAL_DEF, "DISTANCE_FOG"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_MULTIPLY", "DISTANCE_FOG"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA", "NVF_SOFT_FADE", "DEPTH_PREPASS", "VERTEX_COLORS"]),
            (DECAL, vec!["FORWARD_DECAL", "DEPTH_PREPASS", "BLEND_ALPHA", "STANDARD_MATERIAL_NORMAL_MAP", "VERTEX_TANGENTS"]),
            (NIF, vec!["NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA", "NVF_OUTFIT", "NVF_SOFT_FADE", "DEPTH_PREPASS", "STANDARD_MATERIAL_NORMAL_MAP", "VERTEX_TANGENTS"]),
        ]
    }

    /// Path tracing off: the shaders compose, without the module, to the declarations they had before it.
    #[test]
    fn without_the_def_the_shaders_are_as_they_were() {
        let now = modules();
        let mut then = now.clone();
        for path in [WATER, NIF, DECAL] {
            let (_, text) = then.iter_mut().find(|(p, _)| p == path).unwrap();
            assert!(text.contains(TRACED_MIRROR_DEF));
            *text = before(text);
        }
        for (entry, more) in variants() {
            let text = compose(&now, entry, &defs(&more));
            assert!(!text.contains("pt_mirror") && !text.contains("nvf_mirror") && !text.contains("ray_query"), "{entry} {more:?}");
            // The composer orders the modules' declarations by the imports it finds, a conditional one too.
            let difference = declaration_difference(&declarations(&text), &declarations(&compose(&then, entry, &defs(&more))));
            assert!(difference.is_none(), "{entry} {more:?}: {}", difference.unwrap_or_default());
        }
    }

    /// With it they compose and validate, and bind what the layouts hold and nothing else past a mesh's
    /// own groups.
    #[test]
    fn with_the_def_water_and_glass_bind_the_scene() {
        let mut modules = modules();
        modules.push((PATH.into(), module()));
        for (entry, mut more) in variants() {
            more.push(TRACED_MIRROR_DEF);
            let text = compose(&modules, entry, &defs(&more));
            let parsed = wgpu::naga::front::wgsl::parse_str(&text).unwrap();
            let held: Vec<(u32, u32)> = layouts().iter().zip(GROUPS).flat_map(|((_, entries), group)| entries.iter().map(move |e| (group, e.binding))).collect();
            let bound: Vec<(u32, u32)> = parsed.global_variables.iter().filter_map(|(_, g)| g.binding.as_ref()).map(|b| (b.group, b.binding)).filter(|(group, _)| *group >= OWN_GROUPS as u32).collect();
            assert!(bound.len() > 10 && bound.iter().all(|b| held.contains(b)), "{entry} {more:?}: {bound:?}");
        }
        assert_eq!(GROUPS[0] as usize, OWN_GROUPS);
    }

    /// A blended shape without an environment map is no glass, whatever its flags say: broken plaster
    /// without a decal flag took the open sky's light under a porch. Both ways are in the shader that has
    /// to ask, a flagged mark has its own alone.
    #[test]
    fn what_has_no_environment_map_takes_the_light_of_the_surface_under_it() {
        let mut modules = modules();
        modules.push((PATH.into(), module()));
        let calls = |more: &[&'static str]| {
            let mut more = more.to_vec();
            more.extend([TRACED_MIRROR_DEF, "NVF_PHYSICAL_PBR", "NVF_BLENDED", "BLEND_ALPHA", "DEPTH_PREPASS"]);
            let text = compose(&modules, NIF, &defs(&more));
            let fragment = text.split("@fragment").nth(1).expect("the fragment stage").to_string();
            let of = |name: &str| fragment.contains(name);
            assert!(of("prepass_depth"), "{more:?}");
            (of("pt_mirror_mark"), of("pt_mirror_glass"), fragment.lines().any(|l| l.contains("nvf_mark ") && l.contains("env.x <= 0")))
        };
        assert_eq!(calls(&[]), (true, true, true));
        assert!(calls(&[TRACED_DECAL_DEF]).0);
        assert!(!calls(&[TRACED_DECAL_DEF]).2, "a decal is a mark with an environment map too");
    }

    #[test]
    fn only_the_world_view_has_the_scene() {
        // wgpu's no-op device: real bind groups, no GPU.
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::NOOP,
            backend_options: wgpu::BackendOptions { noop: wgpu::NoopBackendOptions { enable: true, ..default() }, ..default() },
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = bevy::tasks::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).expect("the no-op adapter");
        let (device, _queue) = bevy::tasks::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).expect("the no-op device");
        let group = || {
            let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries: &[] });
            device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &layout, entries: &[] })
        };
        let mut world = World::new();
        let (own, other) = (world.spawn_empty().id(), world.spawn_empty().id());
        let (scene, none) = (group(), group());
        let mut groups = NvfPassBindGroups { first: 4, view: Some((own, vec![scene.clone()])), others: vec![none.clone()] };
        assert_eq!((groups.of(own), groups.of(other)), (&[scene][..], &[none.clone()][..]));
        groups.view = None;
        assert_eq!(groups.of(own), &[none][..]);
    }

    /// With path tracing not asked for, nothing of this is there.
    #[test]
    fn not_asked_for_nothing_is_added() {
        assert!(!crate::path_tracing::asked());
        let mut app = App::new();
        app.init_resource::<Assets<Shader>>();
        app.insert_sub_app(RenderApp, bevy::app::SubApp::new());
        app.add_plugins(crate::path_tracing::PathTracingPlugin);
        assert!(app.world().resource::<Assets<Shader>>().is_empty() && app.world().get_resource::<Module>().is_none());
        let render = app.sub_app(RenderApp).world();
        assert!(render.get_resource::<Mirrors>().is_none() && render.get_resource::<NvfPassBindGroups>().is_none());
    }
}
