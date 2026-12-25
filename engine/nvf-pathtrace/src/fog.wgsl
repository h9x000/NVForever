// The light in the air [design]: dust and mist that lamps, the sun and the sky shine through, on a grid
// of cells in the view (froxels), as in S. Hillaire, "Physically Based and Unified Volumetric Rendering
// in Frostbite", and B. Wronski, "Volumetric Fog" (both SIGGRAPH 2014) [documented], with traced rays
// in the shadow maps' place. After contract.wgsl, the scene's library, common.wgsl, aim.wgsl,
// lamp_ray.wgsl, source.wgsl and fog_grid.wgsl. Five kernels, each with a group 0 of its own:
//
//   pt_fog_panes, pt_fog_panes_soft   what of a window's opening lets its daylight in (below);
//   pt_fog_reach   how far each column of cells is seen;
//   pt_fog_light   the light each cell's air would send to the eye were it all scattered, from one
//                  point of it a frame, over the frames before; and beside it the mean light there
//                  from every side, for the smoke and dust drawn in it (mirror.wgsl), and the share of
//                  the windows' light that gets there;
//   pt_fog_sum     along each column from the eye, in finer cells: the light added up to a cell's far
//                  side, the windows' reckoned here from their panes, and the share of what lies
//                  behind that comes through.
//
// The cells hold light times how much is known of it (in 16ths of a frame), so that a cell nothing is
// known of weighs nothing where cells are mixed.

@group(0) @binding(1) var<uniform> pt_fog: PtFog;

// ---- how far a column is seen ----

@group(0) @binding(2) var pt_reach_depth: texture_depth_2d;
@group(0) @binding(3) var pt_reach_out: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8)
fn pt_fog_reach(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= PT_FOG_CELLS.xy) {
        return;
    }
    let first = (id.xy * pt_frame.size) / PT_FOG_CELLS.xy;
    let end = max(((id.xy + 1u) * pt_frame.size + PT_FOG_CELLS.xy - 1u) / PT_FOG_CELLS.xy, first + 1u);
    var farthest = 1.0;
    for (var y = first.y; y < min(end.y, pt_frame.size.y); y++) {
        for (var x = first.x; x < min(end.x, pt_frame.size.x); x++) {
            farthest = min(farthest, textureLoad(pt_reach_depth, vec2<i32>(vec2(x, y)), 0));
        }
    }
    var reach = pt_fog.curve.z;
    if farthest > 0.0 {
        let middle = 0.5 * vec2<f32>(first + end);
        reach = min(reach, pt_project(pt_frame.clip_from_world, pt_unproject(pt_frame.world_from_clip, middle, farthest)).z);
    }
    textureStore(pt_reach_out, vec2<i32>(id.xy), vec4(reach, 0.0, 0.0, 0.0));
}

// ---- the light in the cells ----

// Daylight that a window lets into a room as a shaft (nvforever path_tracing/fog.rs): the opening's
// middle, the way in, the opening's own axes, half its size there and at the shaft's end.
struct PtShaft {
    a: vec3<f32>, length: f32,
    axis: vec3<f32>, lean_u: f32,
    u: vec3<f32>, lean_v: f32,
    v: vec3<f32>, look: f32,   // look: 1 in a frame that looks at its opening anew
    halves: vec4<f32>,
    light: vec3<f32>, spare_1: f32,
}

@group(0) @binding(2) var<storage, read> pt_shafts: array<PtShaft>;
@group(0) @binding(3) var pt_light_panes: texture_3d<f32>;
@group(0) @binding(4) var pt_light_sampler: sampler;
@group(0) @binding(5) var pt_light_reach: texture_2d<f32>;
@group(0) @binding(6) var pt_light_before: texture_3d<f32>;
@group(0) @binding(7) var pt_light_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(8) var pt_mean_before: texture_3d<f32>;
@group(0) @binding(9) var pt_mean_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(10) var pt_clear_before: texture_3d<f32>;
@group(0) @binding(11) var pt_clear_out: texture_storage_3d<rgba16float, write>;

const PT_FOG_FAR: f32 = 1.0e6;
// The most light one frame's point gives a cell [design]: a ray that happens on a small bright tube
// must not flash.
const PT_FOG_MOST: f32 = 12.0;
// Nor nearer than this [design]: many lamps hang in the air with no fixture, and a hot core would show it.
const PT_FOG_NEAR: f32 = 48.0;
const PT_FOG_GLOW_NEAR: f32 = 16.0;
// A light with no fixture is no brighter in the air than this share of its range away [design, by eye]:
// it fills the room and draws no ball.
const PT_FOG_FILL_NEAR: f32 = 0.4;
// Points of glowing surfaces tried for a cell.
const PT_FOG_GLOWS: u32 = 4u;
// How far the sky's light in the air goes to grey [design]: dust is no blue haze.
const PT_FOG_SKY_GREY: f32 = 0.7;
// Where along it, as a share of its length, the light begins to go, and where none is left [design].
const PT_SHAFT_FADE: f32 = 0.3;
const PT_SHAFT_GONE: f32 = 1.7;

// ---- what of an opening lets light in ----
//
// The painted cards say where daylight comes in, not through what. So each opening is looked at through the
// scene itself [design]: parallel rays go out along the light's own way, from inside the housing the shadow
// rays stop at to a little behind the opening. Where one meets nothing, or glass that is lit up, light comes
// in, by how bright the glass is there; bars, boards, frames and the wall between windows are dark. So the
// panes are the window's own, whatever model and texture it has. One layer an opening, over PT_PANES_WIDE
// times its half size to each side.

@group(0) @binding(3) var pt_panes_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(3) var pt_panes_seen: texture_3d<f32>;
@group(0) @binding(4) var pt_panes_soft_out: texture_storage_3d<rgba16float, write>;

const PT_PANES: u32 = 128u;
const PT_PANES_WIDE: f32 = 1.25;
// How far behind the opening's plane its glass may stand.
const PT_PANES_BEHIND: f32 = 64.0;
// Under this share of its bright parts' light a part of the opening is dark.
const PT_PANES_LIT: f32 = 0.1;
// How far the light is spread in the four channels, units (a standard deviation).
const PT_PANES_SPREAD: vec4<f32> = vec4(1.0, 4.0, 10.0, 24.0);
// A pane lets less in toward its edge, where the dirt sits [design]: from so many units on it is whole. A bar
// alone is a sixth of a pane, and behind one another the beams of a few windows would hide it.
const PT_PANES_EDGE: f32 = 6.0;
// The most the rest of it is brighter for that: the window gives as much as before.
const PT_PANES_GAIN: f32 = 2.5;
// Less of the opening than this lit: its window is not to be told (painted on the wall, not lit up), and all
// of it lets light in.
const PT_PANES_LEAST: f32 = 0.03;

// A place of the opening, in its half sizes.
fn pt_panes_place(at: vec2<f32>) -> vec2<f32> {
    return (at / f32(PT_PANES) * 2.0 - 1.0) * PT_PANES_WIDE;
}

@compute @workgroup_size(8, 8)
fn pt_fog_panes(@builtin(global_invocation_id) id: vec3<u32>) {
    let s = pt_shafts[id.z];
    if s.look < 0.5 {
        return;
    }
    var sum = 0.0;
    var round = 0.0;
    for (var i = 0u; i < 12u; i++) {
        // Four fixed points and eight round them: looked at again it is the same.
        var place = pt_panes_place(vec2<f32>(id.xy) + vec2(0.25) + 0.5 * vec2(f32(i & 1u), f32((i >> 1u) & 1u))) * s.halves.xy;
        if i >= 4u {
            let angle = 0.25 * PT_PI * (f32(i) + 0.5);
            place = pt_panes_place(vec2<f32>(id.xy) + 0.5) * s.halves.xy + PT_PANES_EDGE * vec2(cos(angle), sin(angle));
        }
        let from_at = s.a + s.u * place.x + s.v * place.y + s.axis * (dot(place, vec2(s.lean_u, s.lean_v)) + PT_HOUSING);
        let hit = pt_closest(from_at, -s.axis, 0.0, PT_HOUSING + PT_PANES_BEHIND, PT_MASK_ALL & ~(PT_MASK_ACTOR | PT_MASK_PLAYER));
        var found = 1.0;
        if hit.t >= 0.0 {
            found = pt_luminance(pt_surface(hit, -s.axis, 0.5).emissive);
        }
        if i < 4u {
            sum += 0.25 * found * pt_luminance(hit.through);
        } else if found > 1e-3 {
            round += 0.125;
        }
    }
    // What lets light in, and how far from an edge.
    textureStore(pt_panes_out, vec3<i32>(id), vec4(pt_scrub(vec3(sum)).r, smoothstep(0.6, 1.0, round), 0.0, 1.0));
}

// One of 1024 places over opening `z`.
fn pt_panes_one(i: u32, z: u32) -> vec2<f32> {
    let at = vec2(i & 31u, i >> 5u) * 4u + vec2((i >> 5u) & 3u, i & 3u);
    return textureLoad(pt_panes_seen, vec3<i32>(vec3(at, z)), 0).rg;
}

@compute @workgroup_size(8, 8)
fn pt_fog_panes_soft(@builtin(global_invocation_id) id: vec3<u32>) {
    let s = pt_shafts[id.z];
    if s.look < 0.5 {
        return;
    }
    // How bright its lit parts are: the mean weighed by itself.
    var one = 0.0;
    var two = 0.0;
    var inner = 0.0;
    for (var i = 0u; i < 1024u; i++) {
        let v = pt_panes_one(i, id.z);
        one += v.x;
        two += v.x * v.x;
        inner += v.x * v.y;
    }
    let gain = min(one / max(inner, 1e-6), PT_PANES_GAIN);
    let bright = max(two / max(one, 1e-6), 1e-6);
    var lit = 0.0;
    for (var i = 0u; i < 1024u; i++) {
        lit += select(0.0, 1.0 / 1024.0, pt_panes_one(i, id.z).x > PT_PANES_LIT * bright);
    }
    let told = lit >= PT_PANES_LEAST && bright > 1e-4;
    let texel = 2.0 * PT_PANES_WIDE / f32(PT_PANES) * max(s.halves.xy, vec2(1e-2));
    var out = vec4(0.0);
    for (var k = 0u; k < 4u; k++) {
        let wide = PT_PANES_SPREAD[k] / texel;
        var held = 0.0;
        var weight = 0.0;
        for (var i = 0u; i < 81u; i++) {
            let off = (vec2(f32(i % 9u), f32(i / 9u)) - 4.0) * 0.5;
            let at = vec2<i32>(floor(vec2<f32>(id.xy) + 0.5 + off * wide));
            let w = exp(-0.5 * dot(off, off));
            weight += w;
            if any(at < vec2(0)) || any(at >= vec2(i32(PT_PANES))) {
                continue;
            }
            let seen = textureLoad(pt_panes_seen, vec3(at, i32(id.z)), 0).rg;
            var v = min(seen.x / bright, 1.3) * seen.y * gain;
            if !told {
                let place = abs(pt_panes_place(vec2<f32>(at) + 0.5));
                v = select(0.0, 1.0, max(place.x, place.y) < 0.9);
            }
            held += w * v;
        }
        out[k] = held / weight;
    }
    textureStore(pt_panes_soft_out, vec3<i32>(id), out);
}

// The share of the daylight that comes in at a place of opening `i`, spread as wide as `spread` units.
fn pt_panes_open(i: u32, place: vec2<f32>, spread: f32) -> f32 {
    let uv = (place / PT_PANES_WIDE) * 0.5 + 0.5;
    if any(uv <= vec2(0.0)) || any(uv >= vec2(1.0)) {
        return 0.0;
    }
    let held = textureSampleLevel(pt_light_panes, pt_light_sampler, vec3(uv, (f32(i) + 0.5) / f32(textureDimensions(pt_light_panes).z)), 0.0);
    let by = saturate((vec3(spread) - PT_PANES_SPREAD.xyz) / (PT_PANES_SPREAD.yzw - PT_PANES_SPREAD.xyz));
    let there = mix(mix(mix(held.x, held.y, by.x), held.z, by.y), held.w, by.z);
    // Nothing of the layer's own border is seen.
    let edge = 1.0 - smoothstep(vec2(0.9 * PT_PANES_WIDE), vec2(PT_PANES_WIDE), abs(place));
    return there * edge.x * edge.y;
}

// L. Henyey and J. Greenstein's phase function [documented]; `cosine` between the light's way and the
// way to the eye. Its mean over the sphere is 1 / 4 pi.
fn pt_fog_phase(cosine: f32) -> f32 {
    let g = pt_fog.air.z;
    let k = max(1.0 + g * g - 2.0 * g * cosine, 1e-4);
    return mix((1.0 - g * g) / (k * sqrt(k)), 1.0, pt_fog.even) / (4.0 * PT_PI);
}

// A way for one ray that asks what comes from every side, and one over how much likelier than any way alike it
// was: half of them are sent by the phase function (its own inversion [documented: Henyey and Greenstein,
// 1941]) and half to every side, weighed by both chances together. A ray sent anywhere alike counts up to 30
// times where the air throws most of its light, and an evening's sky, bright on one side, then stands in the
// air as blotches [observed: Novac, 20:00].
struct PtAirWay { dir: vec3<f32>, weight: f32 }

fn pt_fog_any_way(view: vec3<f32>) -> PtAirWay {
    let u = pt_random2();
    let g = pt_fog.air.z;
    let phi = 2.0 * PT_PI * u.y;
    var out: PtAirWay;
    if g > 0.01 && pt_random2().x < 0.5 * (1.0 - pt_fog.even) {
        let k = (1.0 - g * g) / (1.0 - g + 2.0 * g * u.x);
        let z = clamp((1.0 + g * g - k * k) / (2.0 * g), -1.0, 1.0);
        out.dir = pt_frame_of(view) * vec3(sqrt(max(1.0 - z * z, 0.0)) * vec2(cos(phi), sin(phi)), z);
    } else {
        let z = 1.0 - 2.0 * u.x;
        let r = sqrt(max(1.0 - z * z, 0.0));
        out.dir = vec3(r * cos(phi), z, r * sin(phi));
    }
    out.weight = 1.0;
    if g > 0.01 {
        out.weight = 1.0 / (0.5 + 2.0 * PT_PI * pt_fog_phase(dot(out.dir, view)));
    }
    return out;
}

struct PtAirLight { light: vec3<f32>, dir: vec3<f32>, reach: f32, quick: bool, glow: bool }

// `half_width`: half the cell's width. Nearer than that the light is no brighter: a cell beside a bulb would
// flash as its point moves.
fn pt_fog_lamp(lamp: PtLamp, p: vec3<f32>, view: vec3<f32>, half_width: f32) -> PtAirLight {
    var out: PtAirLight;
    let to = lamp.position - p;
    let d = max(length(to), 1e-3);
    let bare = (lamp.flags & PT_LAMP_FILL) != 0u;
    let held = max(d, max(half_width, select(PT_FOG_NEAR, max(PT_FOG_NEAR, PT_FOG_FILL_NEAR * lamp.range), bare)));
    if held >= lamp.range {
        return out;
    }
    out.dir = to / d;
    out.reach = d;
    out.light = pt_lamp_light(lamp, lamp.position - out.dir * held) * pt_fog_phase(dot(out.dir, view));
    out.quick = (lamp.flags & PT_LAMP_QUICK) != 0u;
    return out;
}

// A prepared point of a glowing surface.
fn pt_fog_glow(point: PtGlow, p: vec3<f32>, view: vec3<f32>, half_width: f32) -> PtAirLight {
    var out: PtAirLight;
    let to = pt_to_glow(point, p, max(half_width, PT_FOG_GLOW_NEAR));
    out.dir = to.dir;
    out.reach = to.reach;
    out.light = to.light * (pt_fog.room * pt_fog_phase(dot(to.dir, view)));
    out.glow = true;
    return out;
}

// `blur`: as wide as what `p` stands for, so that its bars neither flicker nor crawl.
fn pt_fog_shaft(i: u32, s: PtShaft, p: vec3<f32>, view: vec3<f32>, blur: f32) -> PtAirLight {
    var out: PtAirLight;
    let rel = p - s.a;
    let across = vec2(dot(rel, s.u), dot(rel, s.v));
    let along = dot(rel, s.axis) - dot(across, vec2(s.lean_u, s.lean_v));
    let t = along / s.length;
    if t <= 0.0 || t >= PT_SHAFT_GONE {
        return out;
    }
    let size = max(mix(s.halves.xy, s.halves.zw, t), vec2(1e-2));
    let place = across / size;
    let share = pt_panes_open(i, place, length(vec2(along * pt_fog.panes.x, blur))) * (1.0 - smoothstep(PT_SHAFT_FADE, PT_SHAFT_GONE, t));
    if share <= 0.0 {
        return out;
    }
    let from_at = clamp(place, vec2(-1.0), vec2(1.0)) * s.halves.xy;
    let to = s.a + s.u * from_at.x + s.v * from_at.y + s.axis * dot(from_at, vec2(s.lean_u, s.lean_v)) - p;
    let d = max(length(to), 1e-3);
    out.dir = to / d;
    out.reach = d;
    // As wide as it gets, as thin.
    let spread = (s.halves.x * s.halves.y) / (size.x * size.y);
    out.light = s.light * (pt_fog.panes.w * share * min(spread, 1.0) * pt_fog_phase(dot(out.dir, view)));
    return out;
}

// `mean`: the light at the place from every side alike, a radiance: what a white puff there sends each way
// in the mean, whose light goes round in it until it has lost its way. No share of the air's (`room`).
// `clear`: whether the windows' light that is due there gets there, times `due`, 1 where any is; it is not in
// `light`.
struct PtAir { light: vec3<f32>, mean: vec3<f32>, quick: bool, clear: f32, due: f32 }

// The light a unit of scattering at `p` sends to the eye, `view` the way there from the eye.
fn pt_fog_gather(p: vec3<f32>, view: vec3<f32>, half_width: f32, room_ray: bool) -> PtAir {
    var out: PtAir;
    let sun = pt_luminance(pt_info.sun_light);
    let day = (pt_info.flags & PT_INFO_SKY) != 0u && sun > PT_FOG_DAY;
    // Lamps in reach and glowing surfaces: one kept of a few, by the light it would bring unshadowed (as `pt_direct`).
    let pick = pt_random2();
    let glow_at = pt_random2().x;
    var near = pt_lamps_near(p);
    let lamps = near.count;
    let tries = min(lamps, u32(pt_fog.rates.z));
    let every = f32(lamps) / f32(max(tries, 1u));
    let shafts = u32(pt_fog.rates.w);
    let glows = select(0u, PT_FOG_GLOWS, pt_glow_any());
    var choose = pick.y;
    var total = 0.0;
    var quick = 0.0;
    var kept: PtAirLight;
    var kept_target = 0.0;
    var kept_scale = 1.0;
    for (var i = 0u; i < tries + glows; i++) {
        var way: PtAirLight;
        var scale = 1.0;
        if i < tries {
            let index = min(select(u32((f32(i) + pick.x) * every), i, tries == lamps), lamps - 1u);
            way = pt_fog_lamp(pt_lamps[pt_lamp_nth(&near, index)], p, view, half_width);
            scale = every;
        } else {
            way = pt_fog_glow(pt_glow.points[pt_glow_at(i - tries, glows, glow_at)], p, view, half_width);
            scale = 1.0 / f32(glows);
        }
        let weight = pt_luminance(way.light) * scale;
        if !(weight > 0.0) {
            continue;
        }
        total += weight;
        quick += select(0.0, weight, way.quick);
        let chance = weight / total;
        if choose < chance {
            choose = choose / chance;
            kept = way;
            kept_target = weight;
            kept_scale = scale;
        } else {
            choose = (choose - chance) / (1.0 - chance);
        }
    }
    // By day no ray goes to lamps too dim to see beside the sky.
    if kept_target > 0.0 && (!day || total > PT_FOG_DIM * sun) {
        var through = vec3(0.0);
        if kept.glow {
            through = pt_glow_through(p, p + kept.dir * kept.reach, 0.01, 0u);
        } else {
            through = pt_lamp_through(p, kept.dir, 0.01, kept.reach, 0u);
        }
        var found = through * kept.light * (kept_scale * total / kept_target);
        if pt_fog.bank.y > 0.0 {
            // A fog bank keeps a lamp's light close to it.
            found *= exp(-kept.reach * pt_fog.bank.y);
        }
        out.light += found;
        let share = pt_fog_phase(dot(kept.dir, view)) * select(1.0, pt_fog.room, kept.glow);
        out.mean += found / (4.0 * PT_PI * max(share, 1e-4));
        out.quick = quick > 0.2 * total;
    }

    // The windows: one of those whose light falls here, by how much.
    if shafts > 0u {
        var choose_shaft = pt_random2().x;
        var due = 0.0;
        var from_window: PtAirLight;
        for (var i = 0u; i < shafts; i++) {
            let way = pt_fog_shaft(i, pt_shafts[i], p, view, half_width);
            let weight = pt_luminance(way.light);
            if !(weight > 0.0) {
                continue;
            }
            due += weight;
            let chance = weight / due;
            if choose_shaft < chance {
                choose_shaft = choose_shaft / chance;
                from_window = way;
            } else {
                choose_shaft = (choose_shaft - chance) / (1.0 - chance);
            }
        }
        if due > 0.0 {
            // Up to the window, whose own glass and frame are in the opening.
            let window = from_window.reach - PT_HOUSING;
            out.due = 1.0;
            out.clear = select(0.0, 1.0, window <= 0.01 || pt_visible(p, from_window.dir, 0.01, window, PT_MASK_ALL));
            let found = from_window.light * (out.clear * due / pt_luminance(from_window.light));
            out.mean += found / (4.0 * PT_PI * max(pt_fog.panes.w * pt_fog_phase(dot(from_window.dir, view)), 1e-4));
        }
    }

    if dot(pt_info.sun_to, pt_info.sun_to) > 0.0 {
        let to = normalize(pt_info.sun_to);
        let light = pt_sun_light(p);
        let dir = pt_cone_direction(to, 1.0 - pt_info.sun_cos, pt_random2());
        if pt_luminance(light) > 0.0 {
            let found = light * pt_light_through(p, dir, 0.01, PT_FOG_FAR, PT_MASK_ALL);
            out.light += found * pt_fog_phase(dot(to, view));
            out.mean += found / (4.0 * PT_PI);
        }
    }

    // The sky, the room's fill and glowing surfaces, by one ray any way.
    if room_ray {
        let any_way = pt_fog_any_way(view);
        let dir = any_way.dir;
        var found = vec3(0.0);
        // By day the sky outshines what glows and is not listed [design]: whether the ray gets there is all to
        // ask, and what it meets on the way is not shaded.
        var hit: PtHit;
        var through = vec3(0.0);
        var open = false;
        var sky_share = 1.0;
        if day {
            through = pt_light_through(p, dir, 0.01, PT_FOG_FAR, PT_MASK_ALL);
            open = any(through > vec3(0.0));
        } else {
            hit = pt_closest(p, dir, 0.01, PT_FOG_FAR, PT_MASK_ALL);
            through = hit.through;
            open = hit.t < 0.0;
        }
        if open {
            let sky = pt_miss(dir);
            // The red of the evening stays (light.wgsl `pt_miss`).
            found = mix(sky, vec3(pt_luminance(sky)), PT_FOG_SKY_GREY * (1.0 - saturate(abs(pt_info.ambient.z))));
            sky_share = pt_fog.panes.z;
        } else if !day {
            let s = pt_surface(hit, dir, 0.25 * hit.t);
            // What is listed is asked directly, above.
            if !s.has_lamp && pt_glow_density(hit.instance, hit.primitive) <= 0.0 {
                found = s.emissive * select(1.0, pt_frame.glow_gain, pt_frame.glow_gain > 0.0);
            }
            if (pt_info.flags & PT_INFO_SKY) == 0u {
                found += pt_info.ambient;
            }
        }
        let met = min(found * through, vec3(PT_FOG_MOST)) * (PT_FOG_ROOM_EVERY * any_way.weight);
        out.light += met * (4.0 * PT_PI * pt_fog_phase(dot(dir, view)) * pt_fog.room * sky_share);
        out.mean += met;
    }
    return out;
}

// The points a cell takes in the first frames after a reset. Cells that only come into view take one, so
// that a turn of the camera costs no more than standing still [design].
const PT_FOG_NEW_POINTS: u32 = 4u;
// Each cell asks for the room's light every so many frames, its neighbours in other ones.
const PT_FOG_ROOM_EVERY: f32 = 2.0;
// The sun's light from which on it is day enough for that ray to ask for the sky alone: the moon gives 0.8,
// a low sun 14 [observed].
const PT_FOG_DAY: f32 = 2.0;
// A new frame's share in the light of the smoke, of its share in the air's [design]: a card shows one cell's, where the air
// adds up a column of them, and what is uneven there boils in thick smoke [observed: McCarran].
const PT_FOG_MEAN_SLOWER: f32 = 0.25;
// The least light of lamps that counts then, as a share of the sun's: under a hundredth of the sky's in the
// air [design].
const PT_FOG_DIM: f32 = 0.0005;

// The frame's place in a cell: R2 (M. Roberts, 2018) [documented] over 16 frames, a shift of its own for
// each column, the same along it.
fn pt_fog_jitter(column: vec2<u32>) -> vec3<f32> {
    let h = pt_hash(column.x + pt_hash(column.y));
    let shift = vec3<f32>(vec3(h & 1023u, (h >> 10u) & 1023u, (h >> 20u) & 1023u)) / 1024.0;
    let n = f32(pt_frame.frame % 16u);
    return fract(shift + n * vec3(0.8191725134, 0.6710436067, 0.5497004779));
}

@compute @workgroup_size(4, 4, 4)
fn pt_fog_light(@builtin(global_invocation_id) id: vec3<u32>) {
    let at = vec3<i32>(id);
    var reach = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let near = clamp(at.xy + vec2(x, y), vec2(0), vec2<i32>(PT_FOG_CELLS.xy) - 1);
            reach = max(reach, textureLoad(pt_light_reach, near, 0).r);
        }
    }
    let first = pt_fog_depth(f32(id.z));
    if first >= reach {
        textureStore(pt_light_out, at, vec4(0.0));
        textureStore(pt_mean_out, at, vec4(0.0));
        textureStore(pt_clear_out, at, vec4(0.0));
        return;
    }
    // Over the frames before: the cell's middle, where it was in the last one's grid.
    var known = 0.0;
    var before = vec3(0.0);
    var mean_before = vec3(0.0);
    var clear = vec2(0.0);
    if (pt_fog.flags & PT_FOG_RESET) == 0u {
        let middle = pt_frame.eye + pt_fog_way((vec2<f32>(id.xy) + 0.5) / vec2<f32>(PT_FOG_CELLS.xy)) * pt_fog_depth(f32(id.z) + 0.5);
        let then = pt_project(pt_frame.prev_clip_from_world, middle);
        let cell = vec3(then.xy, pt_fog_slice(then.z) / f32(PT_FOG_CELLS.z));
        if then.z > 0.0 && all(cell >= vec3(0.0)) && all(cell <= vec3(1.0)) {
            clear = textureSampleLevel(pt_clear_before, pt_light_sampler, cell, 0.0).xw;
            let old = textureSampleLevel(pt_light_before, pt_light_sampler, cell, 0.0);
            if old.a > 0.0 {
                known = 16.0 * old.a;
                before = old.rgb / old.a;
                // Weighed as the light is: the same share is known of both.
                mean_before = textureSampleLevel(pt_mean_before, pt_light_sampler, cell, 0.0).rgb / old.a;
            }
        }
    }

    // One point of the cell; several after a reset, or it would show as a blotch.
    pt_random_start(vec2(id.x + id.z * PT_FOG_CELLS.x, id.y));
    let points = select(1u, PT_FOG_NEW_POINTS, (pt_fog.flags & PT_FOG_NEW) != 0u);
    let jitter = pt_fog_jitter(id.xy);
    var light = vec3(0.0);
    var mean = vec3(0.0);
    var quick = false;
    var windows = vec2(0.0);
    for (var i = 0u; i < points; i++) {
        // R2 again, for the points beside the first.
        let place = fract(jitter + f32(i) * vec3(0.8191725134, 0.6710436067, 0.5497004779) * 16.0);
        let way = pt_fog_way((vec2<f32>(id.xy) + place.xy) / vec2<f32>(PT_FOG_CELLS.xy));
        // Before what is seen there: not in the wall, nor in the room behind it.
        let depth = min(pt_fog_depth(f32(id.z) + place.z), max(reach - 1.0, 0.5 * reach));
        let side = pt_fog_way((vec2<f32>(id.xy) + place.xy + vec2(1.0, 0.0)) / vec2<f32>(PT_FOG_CELLS.xy));
        let half_width = 0.5 * max(length(side - way) * depth, pt_fog_depth(f32(id.z) + 1.0) - first);
        let room = f32((id.x + id.y + id.z + pt_frame.frame + i) % u32(PT_FOG_ROOM_EVERY)) == 0.0;
        let air = pt_fog_gather(pt_frame.eye + way * depth, normalize(way), half_width, room);
        light += min(pt_scrub(air.light), vec3(PT_FOG_MOST * 8.0)) / f32(points);
        mean += min(pt_scrub(air.mean), vec3(PT_FOG_MOST * 8.0)) / f32(points);
        quick |= air.quick;
        windows += vec2(air.clear, air.due);
    }

    var share = max(1.0 / (known + 1.0), pt_fog.rates.x);
    if quick {
        share = max(share, pt_fog.rates.y);
    }
    let now = mix(before, light, share);
    // The smoke's light once as much is known as is kept: over more frames still.
    let mean_share = select(share, share * PT_FOG_MEAN_SLOWER, known + 1.0 >= 1.0 / pt_fog.rates.x);
    known = min(known + 1.0, 1.0 / pt_fog.rates.x);
    textureStore(pt_light_out, at, vec4(pt_scrub(now), 1.0) * (known / 16.0));
    // Of a cell at a beam's border only some points say anything: the rest leave it as it is.
    if windows.y > 0.0 {
        let times = 16.0 * clear.y;
        let gets = mix(clear.x / max(clear.y, 1e-6), windows.x / windows.y, max(1.0 / (times + 1.0), pt_fog.rates.x));
        clear = vec2(gets, 1.0) * (min(times + 1.0, 1.0 / pt_fog.rates.x) / 16.0);
    }
    textureStore(pt_clear_out, at, vec4(clear.x, 0.0, 0.0, clear.y));
    textureStore(pt_mean_out, at, vec4(pt_scrub(mix(mean_before, mean, mean_share)), 1.0) * (known / 16.0));
}

// ---- from the eye outward ----

@group(0) @binding(5) var pt_sum_light: texture_3d<f32>;
@group(0) @binding(6) var pt_sum_clear: texture_3d<f32>;
@group(0) @binding(7) var pt_sum_out: texture_storage_3d<rgba16float, write>;

// The beams a column meets at most, and the places in a cell each is asked at.
const PT_SUM_BEAMS: u32 = 16u;
const PT_SUM_PLACES: u32 = 4u;

// What is left of the stretch `r` where `c0 + c1 depth` is above 0.
fn pt_sum_clip(r: vec2<f32>, c0: f32, c1: f32) -> vec2<f32> {
    if abs(c1) < 1e-7 {
        return select(vec2(1.0, 0.0), r, c0 > 0.0);
    }
    let at = -c0 / c1;
    return select(vec2(r.x, min(r.y, at)), vec2(max(r.x, at), r.y), c1 > 0.0);
}

// From what depth to what depth the way `way` runs in a shaft.
fn pt_sum_stretch(s: PtShaft, way: vec3<f32>) -> vec2<f32> {
    let rel = pt_frame.eye - s.a;
    let lean = vec2(s.lean_u, s.lean_v);
    let x0 = vec2(dot(rel, s.u), dot(rel, s.v));
    let x1 = vec2(dot(way, s.u), dot(way, s.v));
    let a0 = dot(rel, s.axis) - dot(x0, lean);
    let a1 = dot(way, s.axis) - dot(x1, lean);
    var r = vec2(0.0, pt_fog.curve.z);
    r = pt_sum_clip(r, a0, a1);
    r = pt_sum_clip(r, PT_SHAFT_GONE * s.length - a0, -a1);
    let grows = (s.halves.zw - s.halves.xy) / s.length;
    let h0 = PT_PANES_WIDE * (s.halves.xy + grows * a0);
    let h1 = PT_PANES_WIDE * grows * a1;
    r = pt_sum_clip(r, h0.x - x0.x, h1.x - x1.x);
    r = pt_sum_clip(r, h0.x + x0.x, h1.x + x1.x);
    r = pt_sum_clip(r, h0.y - x0.y, h1.y - x1.y);
    return pt_sum_clip(r, h0.y + x0.y, h1.y + x1.y);
}

fn pt_fog_lattice(cell: vec3<f32>) -> f32 {
    let c = vec3<u32>(vec3<i32>(cell));
    return f32(pt_hash(c.x + pt_hash(c.y + pt_hash(c.z))) >> 8u) * (1.0 / 16777216.0);
}

// Smooth noise in 0..1.
fn pt_fog_noise(at: vec3<f32>) -> f32 {
    let cell = floor(at);
    let f = at - cell;
    let w = f * f * (3.0 - 2.0 * f);
    var sum = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let corner = vec3(f32(i & 1u), f32((i >> 1u) & 1u), f32(i >> 2u));
        let part = mix(1.0 - w, w, corner);
        sum += part.x * part.y * part.z * pt_fog_lattice(cell + corner);
    }
    return sum;
}

// One octave, `wide` units across: its mean where a cell is too long to show it (it would boil as the
// eye moves).
fn pt_fog_octave(at: vec3<f32>, wide: f32, cell: f32) -> f32 {
    let shown = 1.0 - smoothstep(0.35, 0.8, cell / wide);
    if shown <= 0.0 {
        return 0.5;
    }
    return mix(0.5, pt_fog_noise(at / wide), shown);
}

struct PtAirThere { air: f32, dust: f32 }

// What the air and the dust in it take at `p` from a ray a unit of its way; `cell`: the cell's length.
fn pt_fog_extinction(p: vec3<f32>, depth: f32, cell: f32) -> PtAirThere {
    let world = p + pt_info.origin;
    let drift = pt_fog.drift.xyz;
    let above = max(p.y - pt_fog.drift.w, 0.0);
    var end = select(1.0, 1.0 - smoothstep(pt_fog.curve.w, pt_fog.curve.z, depth), pt_fog.curve.w < pt_fog.curve.z);
    if pt_fog.bank_light.w > 0.0 {
        end /= 1.0 + depth / pt_fog.bank_light.w;
    }
    let middle = pt_fog_octave(world + drift, 260.0, cell);
    let fine = pt_fog_octave(world + 1.7 * drift, 97.0, cell);
    // Clear before the eye [design]: what stands near keeps its blacks.
    let clear = depth / max(pt_fog.panes.y, 1e-3);
    let begun = 1.0 - exp(-clear * clear);
    var out: PtAirThere;
    out.air = pt_fog.air.y * (1.0 + pt_fog.wisps * (1.3 * middle + 0.7 * fine - 1.0)) * exp(-above * pt_fog.air.w) * end * begun;
    if pt_fog.dust.x > 0.0 {
        // Patches a street wide lie along the ground, with billows in them; both go with the wind, the
        // patches slower. The mean over a place stays 1.
        let flat = vec3(1.0, 2.5, 1.0);
        let patches = pt_fog_octave((world + 0.6 * drift) * flat, 2600.0, cell);
        let billows = pt_fog_octave((world + drift) * flat, 800.0, cell);
        let lies = smoothstep(0.25, 0.75, 0.65 * patches + 0.35 * billows);
        let uneven = mix(1.0, 2.0 * lies * (0.55 + 0.6 * middle + 0.3 * fine), pt_fog.dust.z);
        out.dust = pt_fog.dust.x * uneven * exp(-above * pt_fog.dust.y) * end * begun;
    }
    return out;
}

// What a fog bank takes of a ray at `p`, a unit of its way (`way`: how far from the eye; `cell`: the cell's length):
// in billows that go with the wind, their mean 1.
fn pt_fog_bank(p: vec3<f32>, way: f32, cell: f32) -> f32 {
    let world = p + pt_info.origin;
    let billows = pt_fog_octave(world + pt_fog.drift.xyz, 700.0, cell) + 0.6 * pt_fog_octave(world + 1.7 * pt_fog.drift.xyz, 230.0, cell);
    let above = max(p.y - pt_fog.drift.w, 0.0);
    let begun = saturate((way + 0.5 * cell - pt_fog.bank.x) / cell);
    return pt_fog.bank.y * begun * (0.4 + 0.75 * billows) * exp(-above * pt_fog.bank.z);
}

// How much sooner than the rest a bank swallows the colours it does not have [design].
const PT_FOG_BANK_TINTS: f32 = 1.5;

@compute @workgroup_size(8, 8)
fn pt_fog_sum(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= PT_FOG_SUM_CELLS.xy) {
        return;
    }
    let uv = (vec2<f32>(id.xy) + 0.5) / vec2<f32>(PT_FOG_SUM_CELLS.xy);
    let way = pt_fog_way(uv);
    let stretch = length(way);
    let view = way / stretch;
    // How wide the column gets a unit of depth, to each side.
    let widens = 0.5 * length(pt_fog_way(uv + vec2(1.0 / f32(PT_FOG_SUM_CELLS.x), 0.0)) - way);
    // The windows' light is reckoned here, place by place, and not in the cells: a bar is thinner than they are.
    // It is the same each frame, so it is as calm as the picture; what stands in its way is in the cells.
    var beams: array<u32, PT_SUM_BEAMS>;
    var runs: array<vec2<f32>, PT_SUM_BEAMS>;
    var count = 0u;
    for (var i = 0u; i < u32(pt_fog.rates.w) && count < PT_SUM_BEAMS; i++) {
        let run = pt_sum_stretch(pt_shafts[i], way);
        if run.y > run.x {
            beams[count] = i;
            runs[count] = run;
            count++;
        }
    }
    let half_cell = 0.5 / vec2<f32>(PT_FOG_CELLS.xy);
    var sum = vec3(0.0);
    var through = 1.0;
    var light = vec3(0.0);
    var clear = 1.0;
    var near = 0.0;
    let own = pt_fog.bank_light.rgb;
    let tint = own / max(max(own.r, max(own.g, own.b)), 1e-6);
    var banked = 0.0;
    for (var z = 0u; z < PT_FOG_SUM_CELLS.z; z++) {
        // Smoothed across, never along: a shaft's edge in depth is what shows it.
        let slice = (f32(z) + 0.5) / f32(PT_FOG_CELLS.z);
        var cells = vec4(0.0);
        var clears = vec4(0.0);
        for (var i = 0u; i < 4u; i++) {
            let at = vec3(uv + (vec2(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0) * half_cell, slice);
            cells += textureSampleLevel(pt_sum_light, pt_light_sampler, at, 0.0);
            if count > 0u {
                clears += textureSampleLevel(pt_sum_clear, pt_light_sampler, at, 0.0);
            }
        }
        if cells.a > 0.0 {
            light = cells.rgb / cells.a;
        }
        if clears.a > 0.0 {
            clear = clears.r / clears.a;
        }
        let far = pt_fog_depth(f32(z) + 1.0);
        let middle = pt_fog_depth(f32(z) + 0.5);
        var windows = vec3(0.0);
        for (var k = 0u; k < count; k++) {
            let from_at = max(near, runs[k].x);
            let step = (min(far, runs[k].y) - from_at) / f32(PT_SUM_PLACES);
            if step <= 0.0 {
                continue;
            }
            let s = pt_shafts[beams[k]];
            // How far a step goes across the beam.
            let across = way - s.axis * dot(way, s.axis);
            for (var i = 0u; i < PT_SUM_PLACES; i++) {
                let depth = from_at + (f32(i) + 0.5) * step;
                let blur = max(widens * depth, 0.3 * step * length(across));
                windows += pt_fog_shaft(beams[k], s, pt_frame.eye + way * depth, view, blur).light * step;
            }
        }
        var shines = light + windows * (clear / (far - near));
        let d = (far - near) * stretch;
        let there = pt_fog_extinction(pt_frame.eye + way * middle, middle, d);
        var bank = 0.0;
        if pt_fog.bank.y > 0.0 {
            bank = pt_fog_bank(pt_frame.eye + way * middle, middle * stretch, d);
            // What shines in it reaches the eye through so much of it: a red fog lets the red through.
            banked += 0.5 * bank * d;
            shines *= exp(-PT_FOG_BANK_TINTS * banked * (1.0 - tint));
            banked += 0.5 * bank * d;
        }
        let e = there.air + there.dust + bank;
        let kept = exp(-e * d);
        // The slice's own dimming of its light, exactly (Hillaire).
        let length_seen = select((1.0 - kept) / max(e, 1e-12), d, e * d < 1e-4);
        sum += through * length_seen * (there.air * pt_fog.air.x + there.dust * pt_fog.dust_albedo.rgb) * shines;
        if bank > 0.0 {
            // Its own light, and the lamps' in its tint.
            sum += through * length_seen * bank * (own + mix(vec3(1.0), tint, 0.6) * pt_fog.bank.w * shines);
        }
        through *= kept;
        near = far;
        textureStore(pt_sum_out, vec3<i32>(vec3(id.xy, z)), vec4(pt_scrub(sum), through));
    }
}
