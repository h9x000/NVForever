//! The CPU side of contract.wgsl: its rows as 32-bit words, its constants, and the text of a kernel.
//! Rows are written as words (as rt_shadows/pass.rs writes its uniform), so no layout attribute of
//! Rust's has to agree with WGSL's; the tests hold each row's length to the WGSL struct's size.

/// contract.wgsl.
pub const CONTRACT: &str = include_str!("contract.wgsl");

pub const NONE: u32 = u32::MAX;

pub const MASK_WORLD: u8 = 0x01;
pub const MASK_ACTOR: u8 = 0x02;
pub const MASK_PLAYER: u8 = 0x04;
pub const MASK_FIXTURE: u8 = 0x08;
pub const MASK_FOLIAGE: u8 = 0x10;
pub const MASK_WATER: u8 = 0x20;
pub const MASK_GLASS: u8 = 0x40;
pub const MASK_ARMS: u8 = 0x80;

pub const INFO_SKY: u32 = 1;

pub const MATERIAL_NIF: u32 = 0;
pub const MATERIAL_TERRAIN: u32 = 1;
pub const MATERIAL_FOLIAGE: u32 = 2;

pub const FLAG_ALPHA_TEST: u32 = 1;
pub const FLAG_UNLIT: u32 = 2;
pub const FLAG_DISPLAY_COLORS: u32 = 4;
pub const FLAG_SPECULAR_MASK: u32 = 8;
pub const FLAG_DOUBLE_SIDED: u32 = 16;
pub const FLAG_FLIP_NORMAL_Y: u32 = 32;
pub const FLAG_CULL_BACK: u32 = 64;
pub const FLAG_HAS_LAMP: u32 = 128;
pub const FLAG_GLASS: u32 = 1024;
pub const FLAG_PANE: u32 = 2048;
/// Its emission is not black: with no placed lamp to stand for it, its triangles are asked for light
/// directly ([`crate::aim::Emitters`]). For the CPU side alone.
pub const FLAG_GLOWS: u32 = 1 << 16;
/// A person's skin, in which light scatters (scatter.wgsl).
pub const FLAG_SKIN: u32 = 1 << 17;
/// A small dry plant's cards: a ray passes one by the chance `spare[0]`.
pub const FLAG_THIN: u32 = 1 << 18;

pub const FRAME_RESET: u32 = 1;
pub const FRAME_REFERENCE: u32 = 2;

/// Words of each row (contract.wgsl's struct sizes).
pub const INFO_WORDS: usize = 20;
pub const INSTANCE_WORDS: usize = 4;
pub const GEOMETRY_WORDS: usize = 12;
pub const MATERIAL_WORDS: usize = 40;
pub const LAMP_WORDS: usize = 16;
pub const FRAME_WORDS: usize = 100;
pub const CLOUD_WORDS: usize = 8;

/// `PtInfo`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Info {
    pub origin: [f32; 3],
    pub lamp_count: u32,
    pub sun_to: [f32; 3],
    pub sun_cos: f32,
    pub sun_light: [f32; 3],
    pub flags: u32,
    pub ambient: [f32; 3],
    pub sky_scale: f32,
    pub shelter: [f32; 3],
    pub dusk_far: f32,
}

impl Info {
    pub fn words(&self) -> [u32; INFO_WORDS] {
        let [ox, oy, oz] = self.origin.map(f32::to_bits);
        let [sx, sy, sz] = self.sun_to.map(f32::to_bits);
        let [lx, ly, lz] = self.sun_light.map(f32::to_bits);
        let [ax, ay, az] = self.ambient.map(f32::to_bits);
        let [hx, hy, hz] = self.shelter.map(f32::to_bits);
        [ox, oy, oz, self.lamp_count, sx, sy, sz, self.sun_cos.to_bits(), lx, ly, lz, self.flags, ax, ay, az, self.sky_scale.to_bits(), hx, hy, hz, self.dusk_far.to_bits()]
    }
}

/// `PtInstance`; its place in the table is the top level instance's custom index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instance {
    pub geometry: u32,
    pub material: u32,
    pub flags: u32,
    /// How it shines as a lamp's part (material.wgsl `pt_shine`), 0 not.
    pub shine: u32,
}

impl Instance {
    pub fn words(&self) -> [u32; INSTANCE_WORDS] {
        [self.geometry, self.material, self.flags, self.shine]
    }
}

/// `PtGeometry`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub vertex_slab: u32,
    pub index_slab: u32,
    pub first_vertex: u32,
    pub first_index: u32,
    pub stride: u32,
    pub normal_at: u32,
    pub uv0_at: u32,
    pub uv1_at: u32,
    pub tangent_at: u32,
    pub color_at: u32,
    pub deformed_slab: u32,
    pub deformed_first: u32,
}

impl Geometry {
    pub fn words(&self) -> [u32; GEOMETRY_WORDS] {
        [
            self.vertex_slab, self.index_slab, self.first_vertex, self.first_index, self.stride, self.normal_at,
            self.uv0_at, self.uv1_at, self.tangent_at, self.color_at, self.deformed_slab, self.deformed_first,
        ]
    }
}

/// `PtMaterial`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub kind: u32,
    pub flags: u32,
    pub base_tex: u32,
    pub normal_tex: u32,
    pub glow_tex: u32,
    pub orm_tex: u32,
    pub sampler: u32,
    pub extra: u32,
    pub base: [f32; 4],
    pub emissive: [f32; 3],
    pub cutoff: f32,
    pub uv_x: [f32; 3],
    pub roughness: f32,
    pub uv_y: [f32; 3],
    pub reflectance: f32,
    pub metallic: f32,
    pub transmission: f32,
    pub spare: [f32; 6],
    pub look: [f32; 4],
    pub albedo: [f32; 4],
}

impl Default for Material {
    /// Untextured middle grey, rough, opaque: what a hit on a material not in the table yet takes.
    fn default() -> Self {
        Material {
            kind: MATERIAL_NIF,
            flags: 0,
            base_tex: NONE,
            normal_tex: NONE,
            glow_tex: NONE,
            orm_tex: NONE,
            sampler: 0,
            extra: 0,
            base: [0.5, 0.5, 0.5, 1.0],
            emissive: [0.0; 3],
            cutoff: 0.0,
            uv_x: [1.0, 0.0, 0.0],
            roughness: 0.9,
            uv_y: [0.0, 1.0, 0.0],
            reflectance: 0.3,
            metallic: 0.0,
            transmission: 0.0,
            spare: [0.0; 6],
            look: [0.0; 4],
            albedo: [0.0; 4],
        }
    }
}

impl Material {
    pub fn words(&self) -> [u32; MATERIAL_WORDS] {
        let mut out = [0; MATERIAL_WORDS];
        out[..8].copy_from_slice(&[self.kind, self.flags, self.base_tex, self.normal_tex, self.glow_tex, self.orm_tex, self.sampler, self.extra]);
        let floats = self
            .base
            .into_iter()
            .chain(self.emissive)
            .chain([self.cutoff])
            .chain(self.uv_x)
            .chain([self.roughness])
            .chain(self.uv_y)
            .chain([self.reflectance, self.metallic, self.transmission])
            .chain(self.spare)
            .chain(self.look)
            .chain(self.albedo);
        for (word, value) in out[8..].iter_mut().zip(floats) {
            *word = value.to_bits();
        }
        out
    }
}

/// `PtLamp`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lamp {
    pub position: [f32; 3],
    pub range: f32,
    pub light: [f32; 3],
    pub radius: f32,
    pub direction: [f32; 3],
    pub cos_outer: f32,
    pub cos_inner: f32,
    pub flags: u32,
    pub id: u32,
}

impl Lamp {
    pub fn words(&self) -> [u32; LAMP_WORDS] {
        let [px, py, pz] = self.position.map(f32::to_bits);
        let [lx, ly, lz] = self.light.map(f32::to_bits);
        let [dx, dy, dz] = self.direction.map(f32::to_bits);
        [px, py, pz, self.range.to_bits(), lx, ly, lz, self.radius.to_bits(), dx, dy, dz, self.cos_outer.to_bits(), self.cos_inner.to_bits(), self.flags, self.id, 0]
    }
}

/// `Lamp::flags`: its light falls off by the distance's square (light.wgsl `pt_lamp_natural`).
pub const LAMP_NATURAL: u32 = 1;
/// `Lamp::flags`: it flickers, moves or has just been lit.
pub const LAMP_QUICK: u32 = 2;
/// `Lamp::flags`: it stands for bounced light and has no lamp; neither a highlight nor the air shows it.
pub const LAMP_FILL: u32 = 4;

/// `PtCloud`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cloud {
    pub uv_scale: [f32; 2],
    pub uv_offset: [f32; 2],
    pub height: f32,
    /// 0: no shade, and the map is not read.
    pub strength: f32,
    pub begins: f32,
    pub whole: f32,
}

impl Cloud {
    pub fn words(&self) -> [u32; CLOUD_WORDS] {
        let ([sx, sy], [ox, oy]) = (self.uv_scale, self.uv_offset);
        [sx, sy, ox, oy, self.height, self.strength, self.begins, self.whole].map(f32::to_bits)
    }
}

/// Little-endian bytes of words, as every buffer here is written.
pub fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// A kernel's whole text: the extensions, the contract, then `parts` in order.
pub fn kernel(parts: &[&str]) -> String {
    let mut out = String::from("enable wgpu_ray_query;\nenable wgpu_binding_array;\n");
    for part in std::iter::once(&CONTRACT).chain(parts) {
        out.push_str(part);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The size in words of `name` in contract.wgsl, by naga's own layout.
    fn words_of(name: &str) -> usize {
        let text = kernel(&[]);
        let module = naga::front::wgsl::parse_str(&text).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        let found = module.types.iter().find(|(_, t)| t.name.as_deref() == Some(name));
        match found.map(|(_, t)| &t.inner) {
            Some(naga::TypeInner::Struct { span, .. }) => *span as usize / 4,
            other => panic!("{name} in contract.wgsl is {other:?}"),
        }
    }

    #[test]
    fn the_rows_are_as_long_as_the_shaders_structs() {
        for (name, words) in [
            ("PtInfo", INFO_WORDS),
            ("PtInstance", INSTANCE_WORDS),
            ("PtGeometry", GEOMETRY_WORDS),
            ("PtMaterial", MATERIAL_WORDS),
            ("PtLamp", LAMP_WORDS),
            ("PtFrame", FRAME_WORDS),
            ("PtCloud", CLOUD_WORDS),
        ] {
            assert_eq!(words_of(name), words, "{name}");
        }
    }

    #[test]
    fn the_material_row_keeps_its_order() {
        let m = Material { cutoff: 0.25, roughness: 0.75, reflectance: 0.125, metallic: 0.5, ..Material::default() };
        let w = m.words();
        assert_eq!([w[15], w[19], w[23], w[24]].map(f32::from_bits), [0.25, 0.75, 0.125, 0.5]);
        assert_eq!(w[2], NONE);
    }
}
