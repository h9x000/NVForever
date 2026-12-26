//! A material asset as a row of `PtMaterial` (nvf-pathtrace material.wgsl reads it as the raster
//! shaders read the asset).

use bevy::pbr::{ExtendedMaterial, StandardMaterial};
use bevy::prelude::*;
use bevy::render::render_resource::Face;
use nvf_assets::nif_material::{Falloff, NifSurface};
use nvf_assets::nif_spawn::BLEND_DEPTH_CUT;
use nvf_assets::nif_surface_blend::NifBlendMaterial;
use nvf_assets::texture::SOLID_ALPHA;
use nvf_assets::surface_class::{is_brush, is_skin, read_look, reads_env_mask};
use nvf_assets::NifMaterial;
use nvf_pathtrace::layout::{self, FLAG_ALPHA_TEST, FLAG_CULL_BACK, FLAG_DISPLAY_COLORS, FLAG_DOUBLE_SIDED, FLAG_FLIP_NORMAL_Y, FLAG_GLASS, FLAG_SKIN, FLAG_SPECULAR_MASK, FLAG_THIN, FLAG_UNLIT, MATERIAL_FOLIAGE, MATERIAL_TERRAIN, NONE};
use nvf_pathtrace::surface::{FLAG_AUTHORED, FLAG_EMISSIVE_ALONE, FLAG_EMISSIVE_PLAIN, FLAG_HOLES_INSIDE, GLTF_WORDS, TERRAIN_WORDS};

/// The share of the light on a leaf that comes out on its other side [design: a thin leaf's rough
/// share; the leaf cards, the distant trees and the placed plants alike].
pub(crate) const LEAF_TRANSMISSION: f32 = 0.35;

/// The chance that a ray passes a card of a small dry plant [design] (nvf-pathtrace material.wgsl
/// `pt_thin_stops`).
const BRUSH_PASSES: f32 = 0.95;
/// The same of a shrub's crown, of whose cards rays meet one in eight (skin.wgsl `TWIGS_KEPT`): of all its
/// cards as many pass as of the others.
const TWIGS_PASS: f32 = 0.6;

/// The least alpha of blended hair that a ray meets [design], and that is drawn while paths are traced.
const HAIR_CUT: f32 = nvf_assets::nif_material::TRACED_CUT;

/// What a texture that is not there reads as (slots.rs `STAND_INS`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum StandIn {
    White,
    /// A normal map without relief.
    Flat,
    /// No glow, no offset.
    Black,
    /// Occlusion 1, roughness 1, metal 0.
    Rough,
}

/// Where a texture's slot goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Base,
    Normal,
    Glow,
    Orm,
    /// `Material::spare`, as the slot + 1.
    Spare(usize),
    /// A word of the row's block in `pt_extra`.
    Extra(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Texture {
    pub(super) place: Place,
    pub(super) image: AssetId<Image>,
    pub(super) stand_in: StandIn,
}

/// A row before its textures have slots and its words a place.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Draft {
    pub(super) row: layout::Material,
    pub(super) textures: Vec<Texture>,
    pub(super) extra: Vec<u32>,
}

impl Draft {
    fn texture(&mut self, place: Place, image: Option<&Handle<Image>>, stand_in: StandIn) {
        if let Some(image) = image {
            self.textures.push(Texture { place, image: image.id(), stand_in });
        }
    }

    /// The image whose sampler the row takes: the colour's, else the first.
    pub(super) fn sampled(&self) -> Option<AssetId<Image>> {
        self.textures.iter().find(|t| t.place == Place::Base).or(self.textures.first()).map(|t| t.image)
    }
}

/// A material of the world's meshes.
pub(super) trait Traced {
    /// Its row; none where rays pass it.
    fn draft(&self) -> Option<Draft>;
}

/// Whether a shape is solid glass, which dims and tints the light that passes it (material.wgsl
/// `pt_glass`), by its material's data [design]: lit, blended over what lies behind it, and with an
/// environment map, which the game gives what is polished and never its smoke, webs or stains. Not what
/// lies on a surface or fades into one, glows, refracts, or thins with the angle it is seen at.
pub(crate) fn glass(b: &StandardMaterial, x: &NifSurface) -> bool {
    let whole = if x.depth_write { x.alpha_cut == BLEND_DEPTH_CUT } else { x.alpha_cut <= 0.0 };
    matches!(b.alpha_mode, AlphaMode::Blend | AlphaMode::Premultiplied)
        && x.env.x > 0.0
        && whole
        && !b.unlit
        && (b.emissive.red, b.emissive.green, b.emissive.blue) == (0.0, 0.0, 0.0)
        && b.depth_bias == 0.0
        && x.blended_cutout.is_none()
        && x.falloff == Falloff::NONE.params
        && x.soft == Vec4::ZERO
        && !(x.decal || x.refract || x.first_person || x.pipboy_screen || x.add_linear || x.skin || x.eye || x.hair || x.foliage)
}

/// The cut of glass that is solid nowhere: a label on a bottle leaves no black shadow either.
const NEVER_SOLID: f32 = 2.0;

/// The cut a ray holds a blended surface to; none: it passes.
struct Blended(Option<f32>);

/// What StandardMaterial says, as Bevy's fragment stage takes it (bevy_pbr pbr_fragment.wesl).
fn standard(b: &StandardMaterial, blended: Blended) -> Option<Draft> {
    let cutoff = match b.alpha_mode {
        AlphaMode::Opaque => None,
        AlphaMode::Mask(c) => Some(c),
        AlphaMode::AlphaToCoverage => Some(0.5),
        AlphaMode::Blend | AlphaMode::Premultiplied => Some(blended.0?),
        AlphaMode::Add | AlphaMode::Multiply => return None,
    };
    let (c, tint, uv) = (b.base_color.to_linear(), b.specular_tint.to_linear(), b.uv_transform);
    let flag = |on: bool, bit: u32| if on { bit } else { 0 };
    // Bevy multiplies the reflectance by the tint channel by channel; a row has one number.
    let tint = 0.2126 * tint.red + 0.7152 * tint.green + 0.0722 * tint.blue;
    let masked = b.specular_texture.is_some() && b.specular_texture == b.normal_map_texture;
    let row = layout::Material {
        flags: flag(cutoff.is_some(), FLAG_ALPHA_TEST)
            | flag(b.unlit, FLAG_UNLIT)
            | flag(masked, FLAG_SPECULAR_MASK)
            | flag(b.double_sided, FLAG_DOUBLE_SIDED)
            | flag(b.flip_normal_map_y, FLAG_FLIP_NORMAL_Y)
            | flag(b.cull_mode == Some(Face::Back), FLAG_CULL_BACK),
        base: [c.red, c.green, c.blue, c.alpha],
        // The game's clips key a glow below nothing, which is none [observed: ssvendingmachine.nif, -0.45], and
        // `pt_m_glowing` would make it a blaze.
        emissive: [b.emissive.red, b.emissive.green, b.emissive.blue].map(|e| e.max(0.0)),
        cutoff: cutoff.unwrap_or(0.0),
        uv_x: [uv.matrix2.x_axis.x, uv.matrix2.y_axis.x, uv.translation.x],
        uv_y: [uv.matrix2.x_axis.y, uv.matrix2.y_axis.y, uv.translation.y],
        roughness: b.perceptual_roughness,
        reflectance: b.reflectance * tint,
        metallic: b.metallic,
        ..default()
    };
    let mut out = Draft { row, ..default() };
    out.texture(Place::Base, b.base_color_texture.as_ref(), StandIn::White);
    out.texture(Place::Normal, b.normal_map_texture.as_ref(), StandIn::Flat);
    out.texture(Place::Glow, b.emissive_texture.as_ref(), StandIn::Black);
    out.texture(Place::Orm, b.metallic_roughness_texture.as_ref(), StandIn::Rough);
    Some(out)
}

/// How strong the glow of a lit shape without a glow map is that lightens its paint only, up to where, and from where
/// on it is a light [observed, of the 266 such shapes placed: whisky at 0.39, computer chips, painted signs, glass shards
/// and a vault's door below; bulbs and tubes from 0.68, but for an exit sign or two between].
const TINT: [f32; 2] = [0.4, 0.6];

/// The share of its glow such a shape gives as light: none where it is paint.
fn lights(emissive: [f32; 3]) -> f32 {
    ((emissive.into_iter().fold(0.0, f32::max) - TINT[0]) / (TINT[1] - TINT[0])).clamp(0.0, 1.0)
}

/// Bevy's own emission: beside the surface's colour, not times it, and none on an unlit surface.
fn plain_emission(mut draft: Draft) -> Draft {
    draft.row.flags |= FLAG_EMISSIVE_PLAIN | FLAG_EMISSIVE_ALONE;
    if draft.row.flags & FLAG_UNLIT != 0 {
        draft.row.emissive = [0.0; 3];
    }
    draft
}

/// What the NIF types' extensions say, of the ordinary type and the terrain blend's.
struct Nif<'a> {
    base: &'a StandardMaterial,
    alpha_cut: f32,
    depth_write: bool,
    blended_cutout: Option<f32>,
    hair: bool,
    refract: bool,
    emissive_rule: Vec4,
    metal_gain: f32,
    foliage: bool,
    look: Vec4,
    albedo: Vec4,
    shade: f32,
    env_mask: Option<&'a Handle<Image>>,
    facegen: Option<&'a Handle<Image>>,
    holes: Vec4,
    holes_texture: Option<&'a Handle<Image>>,
}

impl Nif<'_> {
    fn draft(&self) -> Option<Draft> {
        if self.refract {
            return None;
        }
        let blended = match self.blended_cutout {
            Some(cut) => Some(cut),
            None if self.hair => Some(self.alpha_cut.max(HAIR_CUT)),
            None if self.alpha_cut <= 0.0 => None,
            None if self.depth_write => Some(self.alpha_cut.max(HAIR_CUT)),
            None => Some(self.alpha_cut),
        };
        let mut out = standard(self.base, Blended(blended))?;
        let row = &mut out.row;
        if !self.base.unlit && self.base.emissive_texture.is_none() {
            row.emissive = row.emissive.map(|e| e * lights(row.emissive));
        }
        if self.alpha_cut > 0.0 {
            row.flags |= FLAG_ALPHA_TEST;
            // Bevy takes an opaque surface's alpha for 1, but the cut comes before it.
            row.cutoff = row.cutoff.max(self.alpha_cut);
        }
        let authored = self.emissive_rule.w > 0.5;
        if self.emissive_rule.x > 0.5 {
            row.flags |= FLAG_EMISSIVE_PLAIN;
        }
        if self.emissive_rule.z > 0.5 {
            row.flags |= FLAG_DISPLAY_COLORS;
        }
        if authored {
            row.flags |= FLAG_AUTHORED;
            row.spare[0] = self.metal_gain;
        } else if self.look.w > 0.0 {
            (row.look, row.albedo) = (self.look.to_array(), self.albedo.to_array());
            // Its middle, for who asks how rough the surface is before a texture is read.
            let [roughness, reflectance, ..] = read_look([row.look[0], row.look[1], 0.0, row.look[3]], 0.0);
            (row.roughness, row.reflectance) = (roughness, reflectance);
        }
        row.spare[1] = self.shade;
        if is_skin(self.look.to_array()) {
            // An authored set keeps it: its numbers are of the surface, not of what lies under it.
            row.flags |= FLAG_SKIN;
        }
        if is_brush(self.look.to_array()) {
            thin(row, super::super::settings::tuned("brush", BRUSH_PASSES));
        }
        if self.foliage {
            row.kind = MATERIAL_FOLIAGE;
            row.transmission = LEAF_TRANSMISSION;
            return Some(out);
        }
        if self.holes.x >= 0.0 && self.holes.x < 255.0 && self.holes_texture.is_some() {
            row.flags |= FLAG_ALPHA_TEST | if self.holes.z > 0.5 { FLAG_HOLES_INSIDE } else { 0 };
            row.spare[5] = self.holes.x;
            out.texture(Place::Spare(3), self.holes_texture, StandIn::Black);
        }
        out.texture(Place::Spare(2), self.facegen, StandIn::Black);
        if !authored && reads_env_mask(self.look.to_array()) {
            out.texture(Place::Spare(4), self.env_mask, StandIn::Black);
        }
        Some(out)
    }
}

impl Traced for NifMaterial {
    fn draft(&self) -> Option<Draft> {
        let x = &self.extension;
        if glass(&self.base, x) {
            // Never opaque to the structure: its texture says what it lets through. A sheet nearly all
            // of which is solid, which the raster has write its depth, stops a ray where it is.
            let solid = if x.depth_write { f32::from(SOLID_ALPHA) / 255.0 } else { NEVER_SOLID };
            let mut out = standard(&self.base, Blended(Some(solid)))?;
            out.row.flags |= FLAG_GLASS;
            return Some(out);
        }
        Nif {
            base: &self.base,
            alpha_cut: x.alpha_cut,
            depth_write: x.depth_write,
            blended_cutout: x.blended_cutout,
            hair: x.hair,
            refract: x.refract,
            emissive_rule: x.emissive_rule,
            metal_gain: x.metal_gain,
            foliage: x.foliage,
            look: x.look,
            albedo: x.albedo,
            shade: x.shade,
            env_mask: x.env_mask.as_ref(),
            facegen: x.facegen_offset.as_ref(),
            holes: x.holes,
            holes_texture: x.holes_texture.as_ref(),
        }
        .draft()
    }
}

/// The shapes blended into the landscape: as they are without the blend.
impl Traced for NifBlendMaterial {
    fn draft(&self) -> Option<Draft> {
        let x = &self.extension.colour;
        Nif {
            base: &self.base,
            alpha_cut: x.alpha_cut,
            depth_write: x.depth_write,
            blended_cutout: x.blended_cutout,
            hair: false,
            refract: x.refract,
            emissive_rule: x.emissive_rule,
            metal_gain: x.metal_gain,
            foliage: x.foliage,
            look: x.look,
            albedo: x.albedo,
            shade: x.shade,
            env_mask: None,
            facegen: None,
            holes: Vec4::NEG_ONE,
            holes_texture: None,
        }
        .draft()
    }
}

impl Traced for crate::terrain::TerrainMaterial {
    fn draft(&self) -> Option<Draft> {
        let x = &self.extension;
        if x.surface_bake {
            return None;
        }
        let mut out = standard(&self.base, Blended(None))?;
        out.row.kind = MATERIAL_TERRAIN;
        out.row.spare[0] = x.traced_relief();
        out.extra = vec![NONE; TERRAIN_WORDS];
        let most = if x.tile > 0.0 { crate::terrain::FOLDED_LAYERS } else { crate::terrain::FOLDED_LAYERS_WITH_UV };
        out.extra[0] = x.count.min(most as u32);
        out.extra[1] = x.tile.max(0.0).to_bits();
        let layers = [(&x.diffuse0, &x.normal0), (&x.diffuse1, &x.normal1), (&x.diffuse2, &x.normal2), (&x.diffuse3, &x.normal3), (&x.diffuse4, &x.normal4), (&x.diffuse5, &x.normal5)];
        for (k, (diffuse, normal)) in layers.into_iter().enumerate().take(out.extra[0] as usize) {
            out.texture(Place::Extra(2 + 2 * k), diffuse.as_ref(), StandIn::White);
            out.texture(Place::Extra(3 + 2 * k), normal.as_ref(), StandIn::Flat);
        }
        Some(out)
    }
}

/// Lets rays through the cards of a small dry plant. What has no cut is a solid body, not a card.
fn thin(row: &mut layout::Material, passes: f32) {
    if row.flags & FLAG_ALPHA_TEST != 0 {
        row.flags |= FLAG_THIN;
        row.spare[0] = passes;
    }
}

fn leaves(base: &StandardMaterial) -> Option<Draft> {
    let mut out = plain_emission(standard(base, Blended(None))?);
    out.row.kind = MATERIAL_FOLIAGE;
    out.row.transmission = LEAF_TRANSMISSION;
    Some(out)
}

impl Traced for crate::tree::LeafMaterial {
    fn draft(&self) -> Option<Draft> {
        let mut out = leaves(&self.base)?;
        if self.extension.wind.motion.x > 0.0 {
            thin(&mut out.row, super::super::settings::tuned("twigs", TWIGS_PASS));
        }
        Some(out)
    }
}

impl Traced for crate::tree::BillboardMaterial {
    fn draft(&self) -> Option<Draft> {
        leaves(&self.base)
    }
}

/// The plants' shade, burning and tint are in the vertices the scene grows (nvf-pathtrace grass.wgsl).
impl Traced for crate::grass::GrassInstancedMaterial {
    fn draft(&self) -> Option<Draft> {
        let mut out = leaves(&self.base)?;
        thin(&mut out.row, super::super::settings::tuned("brush", BRUSH_PASSES));
        Some(out)
    }
}

impl Traced for crate::tree::BarkMaterial {
    fn draft(&self) -> Option<Draft> {
        standard(&self.base, Blended(None)).map(plain_emission)
    }
}

/// Water as a ray from above meets it [design]: a smooth surface of water's own reflectance (F0 0.02)
/// over a body of the type's colours. From below a ray passes it (the back faces, which only a surface
/// with a cut is asked about), so that the bed and a diver still see the sky.
impl Traced for crate::water::WaterMaterial {
    fn draft(&self) -> Option<Draft> {
        let body = self.params.shallow.lerp(self.params.deep, 0.5);
        let row = layout::Material { flags: FLAG_ALPHA_TEST | FLAG_CULL_BACK, base: [body.x, body.y, body.z, 1.0], roughness: 0.12, reflectance: 0.354, ..standard(&default(), Blended(None))?.row };
        Some(Draft { row, ..default() })
    }
}

impl Traced for StandardMaterial {
    fn draft(&self) -> Option<Draft> {
        standard(self, Blended(None)).map(plain_emission)
    }
}

impl Traced for ExtendedMaterial<StandardMaterial, crate::codemod_gltf_pbr::CodemodPbrExt> {
    fn draft(&self) -> Option<Draft> {
        let mut out = plain_emission(standard(&self.base, Blended(None))?);
        let p = &self.extension.params;
        // codemod_pbr.wesl `extra_flags`: 1 normal, 2 metal and roughness, 4 occlusion, 8 emission.
        let own = (p.scalars.z + 0.5) as u32;
        if own & 0b1011 == 0 {
            return Some(out);
        }
        out.extra = vec![0; GLTF_WORDS];
        for (k, (bit, m, t)) in [(1, p.normal_uv0, p.normal_uv1), (2, p.mr_uv0, p.mr_uv1), (8, p.emissive_uv0, p.emissive_uv1)].into_iter().enumerate() {
            if own & bit != 0 {
                let floats = [m.x, m.z, t.x, m.y, m.w, t.y].map(f32::to_bits);
                out.extra[8 * k..8 * k + 6].copy_from_slice(&floats);
                out.extra[8 * k + 6] = u32::from(t.z > 0.5);
                out.extra[8 * k + 7] = 1;
            }
        }
        out.extra[GLTF_WORDS - 1] = if own & 1 != 0 { p.scalars.x } else { 1.0 }.to_bits();
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::uuid::Uuid;
    use bevy::math::Affine2;
    use nvf_pathtrace::layout::MATERIAL_NIF;

    fn image(n: u128) -> Handle<Image> {
        Handle::Uuid(Uuid::from_u128(n), std::marker::PhantomData)
    }

    fn nif(base: StandardMaterial) -> NifMaterial {
        nvf_assets::nif_material::nif_material(base)
    }

    fn at(d: &Draft, place: Place) -> Option<AssetId<Image>> {
        d.textures.iter().find(|t| t.place == place).map(|t| t.image)
    }

    #[test]
    fn a_shape_keeps_its_numbers_and_textures() {
        let d = nif(StandardMaterial {
            base_color: Color::linear_rgba(0.5, 0.25, 0.125, 0.75),
            base_color_texture: Some(image(1)),
            normal_map_texture: Some(image(2)),
            specular_texture: Some(image(2)),
            emissive_texture: Some(image(3)),
            emissive: LinearRgba::rgb(1.0, 2.0, 3.0),
            perceptual_roughness: 0.6,
            reflectance: 0.4,
            flip_normal_map_y: true,
            uv_transform: Affine2::from_scale_angle_translation(Vec2::new(2.0, 3.0), 0.0, Vec2::new(0.25, 0.5)),
            ..default()
        })
        .draft()
        .expect("solid");
        assert_eq!(d.row.kind, MATERIAL_NIF);
        assert_eq!((d.row.base, d.row.emissive), ([0.5, 0.25, 0.125, 0.75], [1.0, 2.0, 3.0]));
        assert_eq!((d.row.uv_x, d.row.uv_y), ([2.0, 0.0, 0.25], [0.0, 3.0, 0.5]));
        assert_eq!((d.row.roughness, d.row.reflectance), (0.6, 0.4));
        assert_eq!(d.row.flags, FLAG_SPECULAR_MASK | FLAG_FLIP_NORMAL_Y | FLAG_CULL_BACK);
        assert_eq!([Place::Base, Place::Normal, Place::Glow, Place::Orm].map(|p| at(&d, p)), [Some(image(1).id()), Some(image(2).id()), Some(image(3).id()), None]);
        assert_eq!(d.sampled(), Some(image(1).id()));
    }

    #[test]
    fn a_faint_glow_lightens_paint_and_a_glow_below_nothing_is_none() {
        let shown = |e: f32, glow_map: Option<Handle<Image>>| {
            let b = StandardMaterial { emissive: LinearRgba::rgb(e, e, e), emissive_texture: glow_map, ..default() };
            nif(b).draft().expect("solid").row.emissive[0]
        };
        // Whisky, and a bulb's glass.
        assert_eq!(shown(0.39, None), 0.0);
        assert_eq!(shown(0.68, None), 0.68);
        assert!(shown(0.5, None) > 0.2 && shown(0.5, None) < 0.3);
        // A screen's glow map says where it shines, however faintly; and its flicker's dark.
        assert_eq!(shown(0.18, Some(image(3))), 0.18);
        assert_eq!(shown(-0.45, Some(image(3))), 0.0);
        assert_eq!(shown(-0.45, None), 0.0);
    }

    #[test]
    fn the_painted_shade_goes_with_the_row() {
        let mut m = nvf_assets::nif_material::nif_material(StandardMaterial::default());
        assert_eq!(m.draft().unwrap().row.spare[1], 0.0);
        m.extension.shade = 0.37;
        assert_eq!(m.draft().unwrap().row.spare[1], 0.37);
    }

    #[test]
    fn rays_pass_what_does_not_cover() {
        let with = |mode| StandardMaterial { alpha_mode: mode, ..default() };
        for mode in [AlphaMode::Add, AlphaMode::Multiply, AlphaMode::Blend, AlphaMode::Premultiplied] {
            assert_eq!(nif(with(mode)).draft(), None, "{mode:?}");
            assert_eq!(with(mode).draft(), None, "{mode:?}");
        }
        let mut glass = nif(default());
        glass.extension.refract = true;
        assert_eq!(glass.draft(), None);
    }

    #[test]
    fn glass_is_told_to_the_structure_and_solid_only_on_a_sheet_that_is() {
        let of = |depth_write, alpha_cut| {
            let mut m = nif(StandardMaterial { alpha_mode: AlphaMode::Blend, ..default() });
            m.extension.env.x = 1.0;
            (m.extension.depth_write, m.extension.alpha_cut) = (depth_write, alpha_cut);
            m.draft().map(|d| (d.row.flags & (FLAG_GLASS | FLAG_ALPHA_TEST), d.row.cutoff))
        };
        let both = FLAG_GLASS | FLAG_ALPHA_TEST;
        assert_eq!(of(false, 0.0), Some((both, NEVER_SOLID)));
        assert_eq!(of(true, BLEND_DEPTH_CUT), Some((both, f32::from(SOLID_ALPHA) / 255.0)));
        assert_eq!(of(false, 0.3), Some((FLAG_ALPHA_TEST, 0.3)), "a cut is a cut");
    }

    #[test]
    fn alpha_is_cut_where_the_raster_cuts_it() {
        let cut = |mode, alpha_cut: f32, depth_write, cutout| {
            let mut m = nif(StandardMaterial { alpha_mode: mode, ..default() });
            m.extension.alpha_cut = alpha_cut;
            m.extension.depth_write = depth_write;
            m.extension.blended_cutout = cutout;
            m.draft().map(|d| (d.row.flags & FLAG_ALPHA_TEST != 0, d.row.cutoff))
        };
        assert_eq!(cut(AlphaMode::Opaque, 0.0, false, None), Some((false, 0.0)));
        assert_eq!(cut(AlphaMode::Mask(0.3), 0.0, false, None), Some((true, 0.3)));
        assert_eq!(cut(AlphaMode::Mask(0.3), 0.4, false, None), Some((true, 0.4)));
        assert_eq!(cut(AlphaMode::Blend, 0.2, false, None), Some((true, 0.2)));
        assert_eq!(cut(AlphaMode::Blend, 0.2, true, None), Some((true, HAIR_CUT)));
        assert_eq!(cut(AlphaMode::Blend, 0.0, false, Some(0.6)), Some((true, 0.6)));
        assert_eq!(cut(AlphaMode::Opaque, 0.2, false, None), Some((true, 0.2)));
        // Whatever the scene lets a ray stop at has a row: one without would stand grey and whole.
        for (mode, hair) in [(AlphaMode::Blend, true), (AlphaMode::Blend, false), (AlphaMode::Premultiplied, true), (AlphaMode::Add, true), (AlphaMode::Opaque, false)] {
            for (alpha_cut, cutout) in [(0.0, None), (0.3, None), (0.0, Some(0.6))] {
                let mut m = nif(StandardMaterial { alpha_mode: mode, ..default() });
                (m.extension.alpha_cut, m.extension.blended_cutout, m.extension.hair) = (alpha_cut, cutout, hair);
                assert_eq!(super::super::super::scene::stops_a_ray(&m), m.draft().is_some(), "{mode:?} hair {hair} {alpha_cut} {cutout:?}");
            }
        }
    }

    #[test]
    fn authored_sets_are_told_from_plain_surfaces() {
        let mut m = nif(StandardMaterial { metallic: 1.0, metallic_roughness_texture: Some(image(4)), ..default() });
        m.extension.emissive_rule.w = nvf_assets::authored::AUTHORED_MARK;
        m.extension.metal_gain = 12.0;
        let d = m.draft().expect("solid");
        assert_eq!(d.row.flags & FLAG_AUTHORED, FLAG_AUTHORED);
        assert_eq!((d.row.spare[0], d.row.spare[1]), (12.0, 0.0));
        assert_eq!(at(&d, Place::Orm), Some(image(4).id()));
    }

    /// A shape's class goes to the row as the raster has it, and an authored set's numbers win.
    #[test]
    fn a_class_reaches_the_row_and_an_authored_set_wins() {
        use nvf_assets::surface_class::{Class, Mask, Role, Shape};
        let class = Shape { role: Role::Thing, family: None, specular: true, glossiness: 10.0, mirrors: true, env_mask: true, mask: Mask { mean: 0.3, spread: 0.1 }, class: Class::Chrome, luminance: 0.1, grey: 1.0, lens: false, glows: false, flat: None, picture: false, albedo: Vec4::new(1.2, 1.1, 1.0, 77.0) };
        let mut m = nif(StandardMaterial { perceptual_roughness: 0.9, reflectance: 0.2, ..default() });
        (m.extension.look, m.extension.albedo) = (class.look().into(), class.albedo);
        m.extension.env_mask = Some(image(5));
        let d = m.draft().expect("solid");
        assert_eq!((d.row.look, d.row.albedo), (class.look(), class.albedo.to_array()));
        assert_eq!(at(&d, Place::Spare(4)), Some(image(5).id()));
        // Half way between 0.25 and 0.04, the smooth end of a chrome that mirrors.
        assert!((d.row.roughness - 0.145).abs() < 0.005, "{}", d.row.roughness);
        // The two CPU mirrors of the shaders' rule agree.
        for mask in [0.0, 0.2, 0.31, 0.5, 1.0] {
            assert_eq!(read_look(class.look(), mask), nvf_pathtrace::surface::read_look(class.look(), mask));
        }
        // The uniform the raster reads has the same numbers.
        assert_eq!(nvf_assets::nif_material::NifSurfaceUniform::from(&m.extension).pipboy_b, Vec4::from(class.look()));
        assert_eq!(nvf_assets::nif_material::NifSurfaceUniform::from(&m.extension).pipboy_a, class.albedo);
        m.extension.emissive_rule.w = nvf_assets::authored::AUTHORED_MARK;
        let d = m.draft().expect("solid");
        assert_eq!((d.row.look, d.row.albedo, d.row.roughness, d.row.reflectance), ([0.0; 4], [0.0; 4], 0.9, 0.2));
        assert_eq!(at(&d, Place::Spare(4)), None);
    }

    /// Only a person's skin is marked for scattering, with an authored set too; a creature's is hide.
    #[test]
    fn a_persons_skin_is_marked_and_nothing_else() {
        use nvf_assets::surface_class::{classify, Class, Mask, Role, Shape};
        let marked = |class: Class, authored: bool| {
            let shape = Shape { role: Role::Thing, family: None, specular: true, glossiness: 10.0, mirrors: false, env_mask: false, mask: Mask::default(), class, luminance: 1.0, grey: 1.0, lens: false, glows: false, flat: Some(1.0), picture: false, albedo: Vec4::ZERO };
            let mut m = nif(default());
            m.extension.look = shape.look().into();
            if authored {
                m.extension.emissive_rule.w = nvf_assets::authored::AUTHORED_MARK;
            }
            m.draft().expect("solid").row.flags & FLAG_SKIN != 0
        };
        assert!(marked(classify("textures\\characters\\female\\headhuman.dds", Role::Skin, None), false));
        assert!(marked(Class::Skin, true));
        for class in [classify("textures\\creatures\\brahmin\\brahmin.dds", Role::Skin, None), Class::Plain, Class::Eye, Class::Hair, Class::Leather, Class::Cloth, Class::Window] {
            assert!(!marked(class, false), "{class:?}");
        }
        assert_eq!(nif(default()).draft().expect("solid").row.flags & FLAG_SKIN, 0, "no class");
    }

    #[test]
    fn holes_and_face_tints_take_their_spare_places() {
        let mut m = nif(default());
        m.extension.holes = Vec4::new(100.0, 8.0, 1.0, 0.0);
        m.extension.holes_texture = Some(image(6));
        m.extension.facegen_offset = Some(image(7));
        let d = m.draft().expect("solid");
        assert_eq!(d.row.flags & (FLAG_ALPHA_TEST | FLAG_HOLES_INSIDE), FLAG_ALPHA_TEST | FLAG_HOLES_INSIDE);
        // Material::spare is spare_0, spare_1, then spare_2's four.
        assert_eq!((at(&d, Place::Spare(2)), at(&d, Place::Spare(3)), d.row.spare[5]), (Some(image(7).id()), Some(image(6).id()), 100.0));
    }

    #[test]
    fn the_landscapes_layers_go_into_its_block() {
        let m = crate::terrain::TerrainMaterial {
            base: StandardMaterial { base_color_texture: Some(image(1)), flip_normal_map_y: true, ..default() },
            extension: crate::terrain::TerrainLayers { count: 2, tile: 256.0, diffuse0: Some(image(2)), normal0: Some(image(3)), diffuse1: Some(image(4)), diffuse2: Some(image(5)), ..default() },
        };
        let d = m.draft().expect("solid");
        assert_eq!(d.row.kind, MATERIAL_TERRAIN);
        assert_eq!(d.extra.len(), TERRAIN_WORDS);
        assert_eq!((d.extra[0], f32::from_bits(d.extra[1])), (2, 256.0));
        assert_eq!([2, 3, 4, 5, 6].map(|k| at(&d, Place::Extra(k))), [Some(image(2).id()), Some(image(3).id()), Some(image(4).id()), None, None], "a third is not drawn");
        assert_eq!(d.extra[5], NONE);
    }

    #[test]
    fn a_gltf_slots_own_coordinates_are_kept() {
        let mut m = crate::codemod_gltf_pbr::CodemodPbrMaterial { base: default(), extension: default() };
        assert!(m.draft().expect("solid").extra.is_empty());
        let affine = Affine2::from_cols_array(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        (m.extension.params.mr_uv0, m.extension.params.mr_uv1) = crate::codemod_gltf_pbr::CodemodPbrUniform::pack_slot(affine, 1);
        m.extension.params.scalars = Vec4::new(0.5, 1.0, 2.0, 0.0);
        let d = m.draft().expect("solid");
        assert_eq!(d.extra.len(), GLTF_WORDS);
        assert_eq!(d.extra[7], 0, "no normal slot of its own");
        // x' = m00 x + m01 y + tx, by rows.
        assert_eq!(d.extra[8..14].iter().map(|w| f32::from_bits(*w)).collect::<Vec<_>>(), [1.0, 3.0, 5.0, 2.0, 4.0, 6.0]);
        assert_eq!((d.extra[14], d.extra[15], f32::from_bits(d.extra[24])), (1, 1, 1.0));
    }

    #[test]
    fn leaves_let_light_through_and_bevys_emission_stands_alone() {
        let m = crate::tree::LeafMaterial { base: StandardMaterial { alpha_mode: AlphaMode::Mask(0.5), cull_mode: None, ..default() }, extension: default() };
        let d = m.draft().expect("solid");
        assert_eq!((d.row.kind, d.row.transmission, d.row.cutoff), (MATERIAL_FOLIAGE, LEAF_TRANSMISSION, 0.5));
        assert_eq!(d.row.flags, FLAG_ALPHA_TEST | FLAG_EMISSIVE_PLAIN | FLAG_EMISSIVE_ALONE, "a tree's crown stops what meets it");
        let mut shrub = m.clone();
        shrub.extension.wind.motion.x = 1.0;
        let row = shrub.draft().expect("solid").row;
        assert_eq!((row.flags & FLAG_THIN, row.spare[0], row.transmission), (FLAG_THIN, TWIGS_PASS, LEAF_TRANSMISSION));
        // Without a cut it is no card but a body.
        shrub.base.alpha_mode = AlphaMode::Opaque;
        assert_eq!(shrub.draft().expect("solid").row.flags & FLAG_THIN, 0);
        let unlit = StandardMaterial { unlit: true, emissive: LinearRgba::WHITE, ..default() }.draft().expect("solid");
        assert_eq!(unlit.row.emissive, [0.0; 3]);
    }
}
