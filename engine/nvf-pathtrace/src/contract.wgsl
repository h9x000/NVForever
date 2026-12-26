// The path tracer's shared layouts (docs/design/path-tracing.md) [design]. Every kernel's text is
// this file, then the library files it needs, then its own (nvf_pathtrace layout.rs `kernel`). The CPU side of
// each struct is in layout.rs, whose tests hold the two together.
//
// UNITS. Lengths are game units. Positions are relative to `pt_info.origin` (world space, snapped),
// never plain world positions: at 1e5 units an f32's step is 0.008. Radiance is POST-EXPOSURE and
// linear: what the HDR main texture holds. No kernel reads the view's exposure.
//
// THE SURFACES (the opaque pass under the def NVF_PT; textures at the main texture's size, of which
// only the drawn rectangle `pt_frame.size` holds data):
//   main texture      fog(emissive), unlit colours, sky: finished. The composite ADDS to it.
//   nvf_surface_0     Rgb10a2Unorm: rg the shading normal (octahedral), b perceptual roughness, a 1/3 skin,
//                     2/3 cloth, armour or hair on a body, else 0
//   nvf_surface_1     Rgba8Unorm: r reflectance (F0 = 0.16 r^2 (1 - metallic) + base metallic),
//                     g the share of light the fog lets through, b the transmitted share of diffuse
//                     light (leaves, grass), a kind / 3 (PT_KIND_*)
//   nvf_surface_2     Rgba8UnormSrgb: rgb base colour (linear once read), a metallic
//   nvf_surface_3     Rg16Float: the geometric normal, octahedral in [0, 1], toward the eye
//   depth             Depth32Float, reversed, infinite: 0 nothing. First person may be squeezed into
//                     the nearest 1/64 (common.wgsl `pt_unsqueezed`); rebuild with the JITTERED matrix.
//   motion            Rg16Float: previous uv = uv - motion, unjittered, uv of the drawn rectangle.
const PT_KIND_NONE: u32 = 0u;        // sky, unlit: nothing to light
const PT_KIND_FOLIAGE: u32 = 1u;
const PT_KIND_FIRST_PERSON: u32 = 2u;
const PT_KIND_SOLID: u32 = 3u;

const PT_NONE: u32 = 0xffffffffu;

// Instance masks of the top level structure.
const PT_MASK_WORLD: u32 = 0x01u;
const PT_MASK_ACTOR: u32 = 0x02u;
const PT_MASK_PLAYER: u32 = 0x04u;   // the player's own body: not for rays that leave the first person
const PT_MASK_FIXTURE: u32 = 0x08u;  // a lamp's housing: rays toward lamps pass it
const PT_MASK_FOLIAGE: u32 = 0x10u;
const PT_MASK_WATER: u32 = 0x20u;    // `pt_visible` passes it: what lies under it is lit through it
const PT_MASK_GLASS: u32 = 0x40u;    // dims and tints the light that passes it, and stops no ray
const PT_MASK_ARMS: u32 = 0x80u;     // the first person's own arms and weapon: for rays that leave them alone (`pt_rays`)
const PT_MASK_ALL: u32 = 0x3fu;      // everything that stops a ray, and water; not the arms
const PT_MASK_LAMP: u32 = 0x37u;     // the same but fixtures

// Whether the path set out from a plant (trace.wgsl). A thin one lets its own light in more freely than it
// lets light past to the ground round it, where it needs a shadow to stand in [design].
var<private> pt_from_plant: bool = false;
const PT_THIN_SHADOW: f32 = 0.5;     // the share of its chance to pass that a ray from elsewhere has

struct PtInfo {
    origin: vec3<f32>,
    lamp_count: u32,
    sun_to: vec3<f32>,               // toward the sun or moon; length 0: none
    sun_cos: f32,                    // cosine of its disc's half angle
    sun_light: vec3<f32>,            // irradiance on a surface facing it
    flags: u32,                      // PT_INFO_*
    ambient: vec3<f32>,              // radiance a path that ends or escapes indoors takes; outdoors x: how
                                     // far the sky's colour goes to grey, y: a cloud deck's light overhead,
                                     // z: how red that grey is round sunset, below 0 with the sun down
    sky_scale: f32,                  // on the sky cube's texels
    shelter: vec3<f32>,              // outdoors: radiance a path takes from what stands before the sky
    dusk_far: f32,                   // outdoors: how far the sky away from a low sun has its own colour, 0 to 1
}
const PT_LAMP_NATURAL: u32 = 1u;     // PtLamp::flags: its light falls off by the distance's square
const PT_LAMP_QUICK: u32 = 2u;       // it flickers, moves or has just been lit: what is averaged over frames hurries
const PT_LAMP_FILL: u32 = 4u;        // it stands for bounced light and has no lamp: no highlight on a surface, no glow round it in the air
const PT_INFO_SKY: u32 = 1u;         // a ray that misses sees the sky cube (exteriors), else `ambient`

// `flags`: its material's (PT_FLAG_*), here so that a ray's candidates need no material row. `tag`:
// stays one entity's while it is in the scene.
struct PtInstance { geometry: u32, material: u32, flags: u32, shine: u32 }

// Word offsets are into one vertex; PT_NONE where the mesh lacks the attribute. Position is at 0.
struct PtGeometry {
    vertex_slab: u32, index_slab: u32, first_vertex: u32, first_index: u32,
    stride: u32, normal_at: u32, uv0_at: u32, uv1_at: u32,
    tangent_at: u32, color_at: u32,
    deformed_slab: u32,              // PT_NONE, or the slab of 6 words a vertex (position, normal),
    deformed_first: u32,             // from this word on, in the instance's space as any vertex (skinned
                                     // meshes stand in scene space with an identity transform): apply it
}

struct PtMaterial {
    kind: u32, flags: u32, base_tex: u32, normal_tex: u32,
    glow_tex: u32, orm_tex: u32, sampler_at: u32, extra: u32,   // extra: first word in `pt_extra`
    base: vec4<f32>,
    emissive: vec3<f32>, cutoff: f32,
    uv_x: vec3<f32>, roughness: f32,
    uv_y: vec3<f32>, reflectance: f32,
    metallic: f32, transmission: f32, spare_0: f32, spare_1: f32,
    spare_2: vec4<f32>,
    look: vec4<f32>,                      // the surface's class, packed (nvf-assets surface_class.rs); w 0: none
    albedo: vec4<f32>,                    // its texture's correction (nvf-assets surface_albedo.rs); w 0: none
}
const PT_MATERIAL_NIF: u32 = 0u;
const PT_MATERIAL_TERRAIN: u32 = 1u;
const PT_MATERIAL_FOLIAGE: u32 = 2u;
const PT_FLAG_ALPHA_TEST: u32 = 1u;
const PT_FLAG_UNLIT: u32 = 2u;
const PT_FLAG_DISPLAY_COLORS: u32 = 4u;   // vertex colours are display values
const PT_FLAG_SPECULAR_MASK: u32 = 8u;    // the normal map's alpha scales the reflectance
const PT_FLAG_DOUBLE_SIDED: u32 = 16u;
const PT_FLAG_FLIP_NORMAL_Y: u32 = 32u;
const PT_FLAG_CULL_BACK: u32 = 64u;       // rays pass its back faces
const PT_FLAG_HAS_LAMP: u32 = 128u;       // a placed lamp stands for its emission
const PT_FLAG_GLASS: u32 = 1024u;         // light goes through it (`pt_glass`)
const PT_FLAG_PANE: u32 = 2048u;          // of an instance: glass standing in a window
const PT_FLAG_SKIN: u32 = 131072u;        // a person's skin: light scatters in it (scatter.wgsl)
const PT_FLAG_THIN: u32 = 262144u;        // a small dry plant: a ray passes a card of it by the chance spare_0

struct PtLamp {
    position: vec3<f32>, range: f32,
    light: vec3<f32>, radius: f32,        // radiant intensity before the falloff; the source's radius
    direction: vec3<f32>, cos_outer: f32, // cos_outer -2: a point light
    cos_inner: f32, flags: u32, id: u32, spare: u32,
}

// The clouds' shade (sun_visibility_lookup.wesl `nvf_cloud_image_transmittance`), scene space.
struct PtCloud {
    uv: vec4<f32>,                        // a point's xz to the map's uv: scale xy, offset zw
    plane: vec4<f32>,                     // the clouds' height; how much they shade (0: none); the sine
}                                         // of the sun's height their shade begins at, and is whole at

struct PtFrame {
    world_from_clip: mat4x4<f32>,         // jittered, scene space (relative to pt_info.origin)
    clip_from_world: mat4x4<f32>,         // unjittered
    prev_clip_from_world: mat4x4<f32>,    // unjittered, last frame's, from THIS frame's scene space
    prev_world_from_clip: mat4x4<f32>,    // jittered as last frame drew, to THIS frame's scene space
    eye: vec3<f32>, frame: u32,
    prev_eye: vec3<f32>, flags: u32,      // PT_FRAME_*
    size: vec2<u32>, bounces: u32, candidates: u32,
    clamp_indirect: f32, pixel_cone: f32, accumulated: u32, view: u32,   // view: the debug view
    bounce_gain: f32, glow_gain: f32,     // on the colour and on the glow of what a ray meets; 0: 1
    skin: f32,                            // units a millimetre of skin is to light in it; 0: no scattering
    shadow_leak: f32,                     // the share of a source's light a shadow lets through; 0: none
    contact: f32, contact_reach: f32,     // how much more a near surface darkens the seen one, and to how
                                          // far (units); 0: as light is, -1: twice the light close by
    shade: f32, shade_rate: f32,          // how much contrast the light in shadow loses (shade.wgsl), 0: none; a frame's
                                          // weight in its mean
    shade_fill: f32, shade_foot: f32,     // light no cell holds (a room's ambient); below this share of the mean
    shade_sun: f32, shade_most: f32,      // nothing rises. No light in shadow passes this share of the sun's, or so
                                          // many times the mean where that is more
    shade_lift: f32,                      // stops the darkest rises besides: in rooms, and under a low sun
    shade_dark: f32,                      // light of this brightness takes half of them, light far above it none;
                                          // outdoors without `shade_fill`, which lies on all of the land
    shade_day: f32, shade_by_day: f32,    // the share of the stops left to a room full of daylight; half way there
                                          // where this share of its cells is daylit, 0: they stay
    shade_grey: f32,                      // how far the darkest light there goes to grey, 0 to 1
    shade_spare_0: f32, shade_spare_1: f32, shade_spare_2: f32,
}
const PT_FRAME_RESET: u32 = 1u;           // no history this frame (a cut, a new size, the first)
const PT_FRAME_REFERENCE: u32 = 2u;       // the accumulating reference: no clamp, no shortcut

// Group 1, the scene (made by materials.rs / lights.rs / scene.rs; bound by every tracing kernel).
@group(1) @binding(0) var pt_tlas: acceleration_structure;
@group(1) @binding(1) var<storage, read> pt_info: PtInfo;
@group(1) @binding(2) var<storage, read> pt_instances: array<PtInstance>;
@group(1) @binding(3) var<storage, read> pt_geometries: array<PtGeometry>;
@group(1) @binding(4) var<storage, read> pt_materials: array<PtMaterial>;
@group(1) @binding(5) var<storage, read> pt_lamps: array<PtLamp>;
@group(1) @binding(6) var<storage, read> pt_extra: array<u32>;
@group(1) @binding(7) var pt_sky: texture_cube<f32>;
@group(1) @binding(8) var pt_sky_sampler: sampler;
@group(1) @binding(9) var<uniform> pt_cloud: PtCloud;
@group(1) @binding(10) var pt_cloud_map: texture_2d<f32>;       // r: the share of light let through
@group(1) @binding(11) var pt_cloud_sampler: sampler;           // repeats

// Group 2, binding arrays alone.
struct PtWords { words: array<u32> }
@group(2) @binding(0) var<storage, read> pt_vertices: binding_array<PtWords>;
@group(2) @binding(1) var<storage, read> pt_indices: binding_array<PtWords>;
@group(2) @binding(2) var pt_textures: binding_array<texture_2d<f32>>;
@group(2) @binding(3) var pt_samplers: binding_array<sampler>;

// THE SCENE'S LIBRARY, which the integrator calls:
//   scene.wgsl
//     struct PtHit { t: f32, instance: u32, primitive: u32, bary: vec2<f32>, front: bool,
//                    object_to_world: mat4x3<f32>, world_to_object: mat4x3<f32>,    // t < 0: a miss
//                    through: vec3<f32> }   // the light the glass before it lets through
//     fn pt_closest(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> PtHit
//     fn pt_visible(origin: vec3<f32>, dir: vec3<f32>, tmin: f32, tmax: f32, mask: u32) -> bool
//     fn pt_light_through(the same) -> vec3<f32>          // pt_visible, times what glass lets through
//     fn pt_first(the same) -> f32                        // how far off what stops pt_visible stands; < 0: nothing
//     (alpha-tested candidates are held against their cutoff in both)
//   material.wgsl
//     struct PtSurface { position: vec3<f32>, ng: vec3<f32>, ns: vec3<f32>, base: vec3<f32>,
//                        metallic: f32, roughness: f32, reflectance: f32, transmission: f32,
//                        emissive: vec3<f32>, unlit: bool, has_lamp: bool }
//     fn pt_surface(hit: PtHit, dir: vec3<f32>, cone_width: f32) -> PtSurface
//     fn pt_alpha_solid(instance: u32, primitive: u32, bary: vec2<f32>) -> bool
//   light.wgsl
//     fn pt_lamp_light(lamp: PtLamp, at: vec3<f32>) -> vec3<f32>   // irradiance facing it, unshadowed
//     fn pt_sun_light(at: vec3<f32>) -> vec3<f32>                  // `pt_info.sun_light` less the clouds'
//                                                                  // shade; the scene's is not in it
//     fn pt_miss(dir: vec3<f32>) -> vec3<f32>                      // sky or interior ambient
