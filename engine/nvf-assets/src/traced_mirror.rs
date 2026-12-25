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

/// Beside it, for a mark that lies on a surface ([`nif_marks`]): it takes the light traced on that surface.
pub const TRACED_DECAL_DEF: &str = "NVF_TRACED_DECAL";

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

/// [`opt_in`] for a mark on a surface.
pub fn opt_in_mark(descriptor: &mut RenderPipelineDescriptor) {
    opt_in(descriptor);
    if let Some(fragment) = descriptor.fragment.as_mut().filter(|f| f.shader_defs.contains(&TRACED_MIRROR_DEF.into())) {
        fragment.shader_defs.push(TRACED_DECAL_DEF.into());
    }
}

/// Whether a NIF surface mirrors by traced rays: what is blended over the picture and stands on its own,
/// as window and bottle glass does. Not what lies on another surface (decals, landscape layers), adds or
/// multiplies its light, or is no glass by its kind. Of the rest the shader takes what has no environment
/// map for a mark too, flag or not (nif_material.wesl `nvf_mark`), and looks at the roughness of what has.
pub fn nif_mirrors(key: &NifSurfaceKey, mesh_key: MeshPipelineKey) -> bool {
    !key.decal && stands_in(key, mesh_key)
}

/// Whether a NIF surface is a mark blended over another: dirt, blood, a stain, a poster's torn edge.
pub fn nif_marks(key: &NifSurfaceKey, mesh_key: MeshPipelineKey) -> bool {
    key.decal && stands_in(key, mesh_key)
}

/// Whether a NIF surface multiplies the picture behind it, a mark or not: it traces nothing, but has to know the
/// air in front, which it must not darken.
pub fn nif_shades(key: &NifSurfaceKey, mesh_key: MeshPipelineKey) -> bool {
    mesh_key.intersection(MeshPipelineKey::BLEND_RESERVED_BITS) == MeshPipelineKey::BLEND_MULTIPLY && of_the_world(key)
}

fn stands_in(key: &NifSurfaceKey, mesh_key: MeshPipelineKey) -> bool {
    let blend = mesh_key.intersection(MeshPipelineKey::BLEND_RESERVED_BITS);
    (blend == MeshPipelineKey::BLEND_ALPHA || blend == MeshPipelineKey::BLEND_PREMULTIPLIED_ALPHA) && of_the_world(key)
}

fn of_the_world(key: &NifSurfaceKey) -> bool {
    !(key.refract || key.first_person || key.add_linear || key.pipboy_screen)
        && !(key.terrain_layer || key.lod_terrain || key.skin || key.eye || key.hair || key.foliage)
}

/// Words of the textures of what is matter in the air or on a surface, drawn unlit: it scatters light
/// and sends none. [observed: the 372 textures and emissive colours of the game's and its add-ons' unlit
/// blended shapes and particles, crates/fnv-nif examples/unlit_blend_survey.rs]
const MATTER: [&str; 32] = [
    "smoke", "dust", "mist", "fog", "steam", "cloud", "haze", "sand", "wisp", "breath", "debris", "shrap", "rock", "splat", "fluid", "vomit", "blood", "spray", "water", "foam", "frost", "snow", "dryice",
    "scorch", "grime", "dirt", "mud", "spill", "fish", "vulture", "propblur", "feather",
];
/// Words of what shines beside one of those: a fire's cloud, a sign's fog.
const SHINES: [&str; 18] =
    ["fire", "flame", "flash", "spark", "glow", "light", "laser", "beam", "plasma", "neon", "corona", "nuke", "holo", "elect", "tesla", "zap", "lava", "industr"];

/// Whether an unlit effect with this texture is lit by the light there in a path traced run
/// ([`crate::nif_material::NifSurface::soft`] w) [design]. What burns brighter than white is no question
/// of this.
pub fn scatters(texture: &str) -> bool {
    let name = texture.rsplit(['\\', '/']).next().unwrap_or(texture).to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    has(&MATTER) && !has(&SHINES)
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
    fn a_mark_takes_its_own_def_beside_the_first() {
        let key = NifSurfaceKey { decal: true, ..NifSurfaceKey::from(&NifSurface::default()) };
        assert!(nif_marks(&key, MeshPipelineKey::BLEND_ALPHA) && !nif_mirrors(&key, MeshPipelineKey::BLEND_ALPHA));
        assert!(!nif_marks(&key, MeshPipelineKey::BLEND_OPAQUE) && !nif_marks(&key, MeshPipelineKey::BLEND_MULTIPLY), "a cut-out road is in the picture's surfaces");
        assert!(!nif_marks(&NifSurfaceKey { first_person: true, ..key }, MeshPipelineKey::BLEND_ALPHA));
        // Without the layouts nothing is given, the mark's def neither.
        let mut main = descriptor(&[]);
        opt_in_mark(&mut main);
        assert_eq!(main, descriptor(&[]));
    }

    #[test]
    fn smoke_is_lit_and_fire_is_not() {
        for matter in ["textures\\effects\\fxsmokesub.dds", "Textures/Effects/DustCloud01.dds", "textures\\effects\\nv\\waterspray.dds", "textures\\nvdlc01\\effects\\fogwall01.dds", "textures\\effects\\fxwisps02.dds"] {
            assert!(scatters(matter), "{matter}");
        }
        for other in [
            "", "textures\\effects\\explosionfireball01.dds", "textures\\effects\\fxglowysparks.dds", "textures\\effects\\nv\\lightfogscroll.dds", "textures\\effects\\fxnukecloud02.dds",
            "textures\\weapons\\1handgrenadethrow\\lighterflame.dds", "textures\\dungeons\\smoke\\fxwhite.dds", "textures\\shared\\shadefade01.dds",
        ] {
            assert!(!scatters(other), "{other}");
        }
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
            assert_eq!(nif_shades(&key, MeshPipelineKey::BLEND_MULTIPLY), key.decal, "{key:?}");
        }
    }
}
