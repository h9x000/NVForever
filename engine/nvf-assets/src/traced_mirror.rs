//! Path tracing: which pipelines of the main pass trace what they mirror (docs/design/path-tracing.md,
//! "Water and glass") [design]. nvforever `path_tracing/mirror.rs` gives the bind groups' layouts once
//! the device can; without them ([`set`] never called) no pipeline changes.

use crate::nif_material::NifSurfaceKey;
use bevy::pbr::MeshPipelineKey;
use bevy::prelude::*;
use bevy::render::render_resource::{BindGroupLayoutDescriptor, RenderPipelineDescriptor};
use std::sync::OnceLock;

/// The def under which water.wesl and nif_material.wesl take the module `nvforever::path_tracing::mirror`.
pub const TRACED_MIRROR_DEF: &str = "NVF_TRACED_MIRROR";

/// The groups a mesh's pipeline has of its own: view, view arrays, mesh, material.
pub const OWN_GROUPS: usize = 4;

static LAYOUTS: OnceLock<Vec<BindGroupLayoutDescriptor>> = OnceLock::new();

/// The layouts of the groups from [`OWN_GROUPS`] on, before the first pipeline is made.
pub fn set(layouts: Vec<BindGroupLayoutDescriptor>) {
    let _ = LAYOUTS.set(layouts);
}

/// Give a main pass pipeline of a sorted phase the def and the groups, in a run that has them.
pub fn opt_in(descriptor: &mut RenderPipelineDescriptor) {
    if let Some(layouts) = LAYOUTS.get() {
        with(descriptor, layouts);
    }
}

fn with(descriptor: &mut RenderPipelineDescriptor, layouts: &[BindGroupLayoutDescriptor]) {
    let has = |def: &'static str| descriptor.vertex.shader_defs.contains(&def.into());
    // Prepass and shadow pipelines have other groups; tone mapping in the shader is a view without HDR.
    if has("PREPASS_PIPELINE") || has("TONEMAP_IN_SHADER") || descriptor.layout.len() != OWN_GROUPS {
        return;
    }
    if let Some(fragment) = descriptor.fragment.as_mut().filter(|f| !f.shader_defs.contains(&"TONEMAP_IN_SHADER".into())) {
        fragment.shader_defs.push(TRACED_MIRROR_DEF.into());
        descriptor.layout.extend_from_slice(layouts);
    }
}

/// Whether a NIF surface mirrors by traced rays: what is blended over the picture and stands on its own,
/// as window and bottle glass does. Not what lies on another surface (decals, landscape layers), adds or
/// multiplies its light, or is no glass by its kind; the shader looks at the roughness of the rest.
pub fn nif_mirrors(key: &NifSurfaceKey, mesh_key: MeshPipelineKey) -> bool {
    let blend = mesh_key.intersection(MeshPipelineKey::BLEND_RESERVED_BITS);
    (blend == MeshPipelineKey::BLEND_ALPHA || blend == MeshPipelineKey::BLEND_PREMULTIPLIED_ALPHA)
        && !(key.decal || key.refract || key.first_person || key.add_linear || key.pipboy_screen)
        && !(key.terrain_layer || key.lod_terrain || key.skin || key.eye || key.hair || key.foliage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nif_material::NifSurface;
    use bevy::render::render_resource::FragmentState;

    fn descriptor(defs: &[&'static str]) -> RenderPipelineDescriptor {
        let mut out = RenderPipelineDescriptor { layout: vec![BindGroupLayoutDescriptor::default(); OWN_GROUPS], fragment: Some(FragmentState::default()), ..default() };
        out.vertex.shader_defs = defs.iter().map(|d| (*d).into()).collect();
        out
    }

    #[test]
    fn a_main_pass_pipeline_alone_takes_the_groups_and_the_def() {
        let three = vec![BindGroupLayoutDescriptor::default(); 3];
        let mut main = descriptor(&[]);
        with(&mut main, &three);
        assert_eq!(main.layout.len(), OWN_GROUPS + 3);
        assert_eq!(main.fragment.as_ref().unwrap().shader_defs, [TRACED_MIRROR_DEF.into()]);
        for def in ["PREPASS_PIPELINE", "TONEMAP_IN_SHADER"] {
            let mut other = descriptor(&[def]);
            with(&mut other, &three);
            assert_eq!(other.layout.len(), OWN_GROUPS, "{def}");
            assert!(other.fragment.as_ref().unwrap().shader_defs.is_empty(), "{def}");
        }
    }

    /// No run but a path traced one calls [`set`]: nothing changes.
    #[test]
    fn without_the_layouts_a_pipeline_stays_as_it_is() {
        let mut main = descriptor(&[]);
        opt_in(&mut main);
        assert_eq!(main, descriptor(&[]));
    }

    #[test]
    fn glass_mirrors_and_what_lies_on_a_surface_does_not() {
        let glass = NifSurfaceKey::from(&NifSurface::default());
        let blend = MeshPipelineKey::BLEND_ALPHA;
        assert!(nif_mirrors(&glass, blend) && nif_mirrors(&glass, MeshPipelineKey::BLEND_PREMULTIPLIED_ALPHA));
        for other in [MeshPipelineKey::BLEND_OPAQUE, MeshPipelineKey::BLEND_MULTIPLY, MeshPipelineKey::BLEND_ALPHA_TO_COVERAGE] {
            assert!(!nif_mirrors(&glass, other));
        }
        for key in [
            NifSurfaceKey { decal: true, ..glass },
            NifSurfaceKey { first_person: true, ..glass },
            NifSurfaceKey { terrain_layer: true, ..glass },
            NifSurfaceKey { hair: true, ..glass },
            NifSurfaceKey { foliage: true, ..glass },
            NifSurfaceKey { pipboy_screen: true, ..glass },
        ] {
            assert!(!nif_mirrors(&key, blend), "{key:?}");
        }
    }
}
