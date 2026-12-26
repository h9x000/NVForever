// The grid of the light in the air (fog.wgsl), as its kernels and the composite read it. After
// common.wgsl. Depths are the clip space's w: distances along the view's axis.

struct PtFog {
    curve: vec4<f32>,    // depth = x (exp(y s) - 1), s the slice; z the grid's end, 0: no air; w where it thins out
    air: vec4<f32>,      // the share of light met that is scattered on; extinction a unit; the phase's g;
                         // how fast it thins with height, per unit
    drift: vec4<f32>,    // how far the wind has carried it; w: the height it lies at, scene space
    rates: vec4<f32>,    // the new frame's share, and near a changing light; lamps tried; shafts
    dust: vec4<f32>,     // the dust's extinction a unit; how fast it thins with height; how patchy, 0 to 1;
                         // w (mirror.wgsl): how bright smoke drawn in the air is
    dust_albedo: vec4<f32>,   // rgb: the share of light met that dust scatters on; w: how many times brighter air and
                         // dust are for it than they hide, near the eye, and by as much less as they thin (bank_light.w)
    flags: u32, wisps: f32, even: f32, room: f32,
    panes: vec4<f32>,    // how far a window's light spreads a unit of its way; how far off the air begins;
                         // z: the share of `room` that the sky's own light has;
                         // w: how many times more dust the windows' beams meet than the rest of the air
    bank: vec4<f32>,     // a fog bank the game sets: how far off it begins; what it takes a unit of the way, 0: none;
                         // how fast it thins with height; how much of the lamps' light it scatters on
    bank_light: vec4<f32>,    // rgb: the light it shines with by itself; w: over how far the air (not the bank) thins to
                         // a half, 0: nowhere
    bank_far: vec4<f32>, // over how far from the eye the bank becomes itself; from where on it goes on by another power of
                         // the way, and that power; how near a lamp in it is no brighter the nearer
    sun: vec4<f32>,      // x: how bright its light in the air is, 0: no sun or moon (`pt_sun_map`, fog.wgsl);
                         // y: how much its shafts stand out from the air about them (a power, 0: by the shadows alone);
                         // z: how many times more air they are seen by; w: how far from the eye (`pt_sun_shows`)
    sun_far: vec4<f32>,  // x: over how far from the eye that light goes to a half, 0: nowhere;
                         // y: how much of the bank's tint the light of lamps and windows takes in it;
                         // z, w (mirror.wgsl): how bright smoke is in a room at most, times what the game paints it, and
                         // how much of its opacity thin smoke has, there and outdoors
    // wisps: how uneven it is, 0 to 1; even: the share scattered every way alike; room: the share of the
    // light of sky, room and glowing surfaces it takes
}
const PT_FOG_RESET: u32 = 1u;
// Only a few frames since the last reset.
const PT_FOG_NEW: u32 = 2u;
const PT_FOG_CELLS: vec3<u32> = vec3(160u, 88u, 64u);
// The finished sum's cells: finer across, for the panes in a window's light.
const PT_FOG_SUM_CELLS: vec3<u32> = vec3(320u, 176u, 64u);

// `pt_fog`, the frame's row, is bound by the including text.

fn pt_fog_depth(slice: f32) -> f32 {
    return pt_fog.curve.x * (exp(pt_fog.curve.y * slice) - 1.0);
}

fn pt_fog_slice(depth: f32) -> f32 {
    return log(1.0 + max(depth, 0.0) / pt_fog.curve.x) / pt_fog.curve.y;
}

// From the eye through a place of the picture (uv), one unit of depth long.
fn pt_fog_way(uv: vec2<f32>) -> vec3<f32> {
    let to = pt_unproject(pt_frame.world_from_clip, uv * vec2<f32>(pt_frame.size), 0.5);
    return (to - pt_frame.eye) / pt_project(pt_frame.clip_from_world, to).z;
}
