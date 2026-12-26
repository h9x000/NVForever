//! The scene library's surfaces and lights (`material.wgsl`, `light.wgsl`): their texts, the flags
//! and `pt_extra` words they add to the contract, and the CPU mirrors of the lamps' falloff.

/// material.wgsl: `PtSurface`, `pt_surface`, `pt_alpha_solid`. Takes scene.wgsl's `PtHit` before it.
pub const MATERIAL: &str = include_str!("material.wgsl");
/// light.wgsl: `pt_lamp_light`, `pt_miss`, `pt_ambient`.
pub const LIGHT: &str = include_str!("light.wgsl");

/// The words at the start of `pt_extra`; no row's `extra` lies in them, and 0 is "none".
pub const EXTRA_HEADER: usize = 4;
/// Of them, the image space's emissive scale (f32 bits).
pub const EXTRA_EMISSIVE: usize = 0;
/// And how many times brighter a glowing surface is to a ray than in the picture (f32 bits, 0: 1).
pub const EXTRA_GLOW: usize = 1;
/// And how much of the shade painted in vertex colours is lifted (f32 bits).
pub const EXTRA_LIFT: usize = 2;

/// `PtMaterial::flags` above layout.rs's.
pub const FLAG_EMISSIVE_PLAIN: u32 = 256;
pub const FLAG_AUTHORED: u32 = 512;
pub const FLAG_HOLES_INSIDE: u32 = 4096;
pub const FLAG_EMISSIVE_ALONE: u32 = 8192;

/// Words of a landscape row's block in `pt_extra`: the layer count, the repeat, and each layer's two
/// textures; and of a glTF row's: three slots of 8, then the normal map's scale.
pub const TERRAIN_WORDS: usize = 14;
pub const GLTF_WORDS: usize = 25;

/// material.wgsl `pt_look`, which is surface_pt.wesl's `nvf_pt_look` too: roughness, reflectance,
/// metalness and the gain of a metal's colour, of a class's packed look where its mask reads `mask`; without
/// the 64 that says that only grey texels are lifted.
pub fn read_look(look: [f32; 4], mask: f32) -> [f32; 4] {
    let step = |a: f32, b: f32, x: f32| {
        let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let [surface, metal, read, last] = look.map(|v| {
        let w = v as u32;
        [w & 255, (w >> 8) & 255, w >> 16].map(|b| b as f32 / 255.0)
    });
    let h = 0.5 + (step(-1.5, 1.5, (mask - read[0]) * read[1] * 100.0) - 0.5) * read[2];
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    [mix(surface[0], surface[1], h), surface[2], mix(metal[0], metal[1], step(metal[2], 1.0, h)), 1.0 + 11.0 * last[2]]
}

/// light.wgsl `pt_lamp_falloff`.
pub fn lamp_falloff(distance_square: f32, range: f32) -> f32 {
    let u = distance_square / (range * range).max(1e-6);
    let w = (1.0 - u * u).clamp(0.0, 1.0);
    (w * w) * (0.22 / (u + 0.09))
}

/// light.wgsl `pt_lamp_natural`, of a lamp with layout.rs `LAMP_NATURAL`.
pub fn lamp_natural(distance_square: f32, range: f32) -> f32 {
    let u = distance_square / (range * range).max(1e-6);
    let w = (1.0 - u * u).clamp(0.0, 1.0);
    (w * w) * (0.1222 / (u + 0.01))
}

/// light.wgsl `pt_lamp_cone`, `cosine` that of the angle off the cone's axis.
pub fn lamp_cone(cosine: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    if cos_outer < -1.5 {
        return 1.0;
    }
    let a = ((cosine - cos_outer) / (cos_inner - cos_outer).max(1e-4)).clamp(0.0, 1.0);
    a * a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout;

    const HIT: &str = "struct PtHit { t: f32, instance: u32, primitive: u32, bary: vec2<f32>, front: bool, object_to_world: mat4x3<f32>, world_to_object: mat4x3<f32> }";
    const USE: &str = "@group(0) @binding(0) var<storage, read_write> out: array<vec4<f32>>;
        @compute @workgroup_size(1) fn main(@builtin(global_invocation_id) id: vec3<u32>) {
            var hit: PtHit;
            hit.instance = id.x;
            let s = pt_surface(hit, vec3<f32>(0.0, -1.0, 0.0), 1.0);
            let solid = pt_alpha_solid(id.x, id.y, vec2<f32>(0.2));
            out[id.x] = vec4<f32>(s.base + s.emissive + pt_lamp_light(pt_lamps[id.x], s.position) + pt_miss(s.ns), f32(solid));
        }";

    fn constant(text: &str, name: &str) -> u32 {
        let from = text.find(&format!("const {name}: u32 = ")).unwrap_or_else(|| panic!("{name}"));
        let value = text[from..].split(['=', ';']).nth(1).unwrap_or_default();
        value.trim().trim_end_matches('u').parse().unwrap_or_else(|e| panic!("{name}: {value}: {e}"))
    }

    #[test]
    fn the_library_is_valid_with_the_contract() {
        let text = layout::kernel(&[HIT, MATERIAL, LIGHT, USE]);
        let module = naga::front::wgsl::parse_str(&text).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        let info = naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::all())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        naga::back::spv::write_vec(&module, &info, &naga::back::spv::Options { lang_version: (1, 4), ..Default::default() }, None).unwrap_or_else(|e| panic!("{e}"));
    }

    #[test]
    fn the_flags_are_the_shaders_and_nobody_elses() {
        let mine = [
            ("PT_FLAG_EMISSIVE_PLAIN", FLAG_EMISSIVE_PLAIN),
            ("PT_FLAG_AUTHORED", FLAG_AUTHORED),
            ("PT_FLAG_HOLES_INSIDE", FLAG_HOLES_INSIDE),
            ("PT_FLAG_EMISSIVE_ALONE", FLAG_EMISSIVE_ALONE),
        ];
        let contract = layout::FLAG_ALPHA_TEST | layout::FLAG_UNLIT | layout::FLAG_DISPLAY_COLORS | layout::FLAG_SPECULAR_MASK | layout::FLAG_DOUBLE_SIDED | layout::FLAG_FLIP_NORMAL_Y | layout::FLAG_CULL_BACK | layout::FLAG_HAS_LAMP | layout::FLAG_GLASS | layout::FLAG_PANE | layout::FLAG_GLOWS | layout::FLAG_SKIN | layout::FLAG_THIN;
        assert_eq!(constant(layout::CONTRACT, "PT_FLAG_THIN"), layout::FLAG_THIN);
        let mut seen = contract;
        for (name, value) in mine {
            assert_eq!(constant(MATERIAL, name), value, "{name}");
            assert_eq!(seen & value, 0, "{name} is taken");
            seen |= value;
        }
        assert_eq!(constant(MATERIAL, "PT_EXTRA_EMISSIVE") as usize, EXTRA_EMISSIVE);
        assert_eq!(constant(MATERIAL, "PT_EXTRA_GLOW") as usize, EXTRA_GLOW);
        assert_eq!(constant(MATERIAL, "PT_EXTRA_LIFT") as usize, EXTRA_LIFT);
    }

    #[test]
    fn the_falloff_is_flat_near_and_nothing_at_the_range() {
        assert!((lamp_falloff(0.0, 500.0) - 0.22 / 0.09).abs() < 1e-5);
        assert_eq!(lamp_falloff(500.0 * 500.0, 500.0), 0.0);
        assert_eq!(lamp_falloff(9e9, 500.0), 0.0);
        // Half the range: u = 1/4, w = 15/16.
        assert!((lamp_falloff(250.0 * 250.0, 500.0) - (15.0f32 / 16.0).powi(2) * 0.22 / 0.34).abs() < 1e-5);
        // The natural one: the raster's at 0.3 of the range, brighter nearer, darker farther, four times
        // less at twice the distance once past its source.
        let (natural, raster) = (|d: f32| lamp_natural(d * d, 1.0), |d: f32| lamp_falloff(d * d, 1.0));
        assert!((natural(0.3) - raster(0.3)).abs() < 0.01 * raster(0.3));
        assert!(natural(0.1) > 2.0 * raster(0.1) && natural(0.6) < 0.8 * raster(0.6));
        assert_eq!(natural(1.0), 0.0);
        assert_eq!(lamp_cone(-1.0, 0.0, -2.0), 1.0, "a point light has no cone");
        assert_eq!(lamp_cone(0.95, 0.9, 0.8), 1.0);
        assert!((lamp_cone(0.85, 0.9, 0.8) - 0.25).abs() < 1e-4);
        assert_eq!(lamp_cone(0.7, 0.9, 0.8), 0.0);
    }
}
