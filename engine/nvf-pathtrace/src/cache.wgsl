// THE LIGHT CACHE [design]: the light that arrives at the scene's surfaces, remembered in the world's space,
// so that a path may end at its first bounce and yet bring what came over all further ones. After
// contract.wgsl, common.wgsl and aim.wgsl; for the air too.
//
// A cell is a cube of the world, larger with the distance to the eye, and one of the six ways a surface can
// mostly face, found by a hash of the two (J. Pantaleoni, "Online path-space filtering by hashing", 2020;
// P. Gautron, "Real-time ray-traced ambient occlusion of complex scenes using spatial hashing", 2020). It
// holds the light that arrives over pi, WITHOUT the surface's colour or glow, so textures stay sharp: its
// reader multiplies by its own. cache_gather.wgsl finds that light, cache_resolve.wgsl keeps the mean.

const PT_CACHE_CELLS: u32 = 1048576u;    // a power of two
const PT_CACHE_WINDOW: u32 = 8u;         // places in a row a cell may lie at
const PT_CACHE_EDGE: f32 = 10.0;         // a cell's in game units, as far as PT_CACHE_NEAR; then it doubles
const PT_CACHE_NEAR: f32 = 512.0;        // with the distance
const PT_CACHE_LEAST: u32 = 5u;          // samples (one a frame, as PT_CACHE_FORGET leaves them),
const PT_CACHE_WARY: u32 = 16u;          // or so many after the light changed at once, and
const PT_CACHE_GROWN: u32 = 16u;         // frames with some before a cell is believed; a path goes on past
                                         // a younger one, and takes its word only where it would end anyway
// A frame's samples (cache_gather.wgsl): words a cell, the sums' unit, the brightest one counted.
const PT_CACHE_WORDS: u32 = 6u;
const PT_CACHE_UNIT: f32 = 4096.0;
const PT_CACHE_MOST: f32 = 64.0;
const PT_CACHE_FULL: u32 = 16383u;       // samples a cell takes in a frame: more of the brightest would pass 32 bits

struct PtCached {
    key: u32,                            // 0: free
    rg: u32, b: u32,                     // the light as halves; the bits above: frames without a sample (8),
                                         // frames with one since it was new or the light changed (8)
    samples: u32,                        // the mean's
    late: f32, spread: f32,              // the last few samples' mean brightness; one sample's variance
    rest: f32,                           // the mean's brightness without what the sun, the moon and the
}                                        // windows' daylight bring straight (shade.wgsl)

@group(3) @binding(4) var<storage, read> pt_cache: array<PtCached>;

fn pt_cache_edge(at: vec3<f32>) -> f32 {
    return PT_CACHE_EDGE * exp2(clamp(floor(log2(max(distance(at, pt_frame.eye) / PT_CACHE_NEAR, 1.0))), 0.0, 12.0));
}

// The first person's arms and weapon have cells of their own, which go with the eye: for their shadow contrast alone
// (shade.wgsl), as their rays pass the body that stands there.
var<private> pt_cache_arms: bool = false;

// Where a cell's window starts, and its key.
fn pt_cache_key(at: vec3<f32>, normal: vec3<f32>) -> vec2<u32> {
    let edge = pt_cache_edge(at);
    let cell = bitcast<vec3<u32>>(vec3<i32>(floor((at + select(pt_info.origin, -pt_frame.eye, pt_cache_arms)) / edge)));
    let size = abs(normal);
    var way = select(2u, 1u, size.y >= size.z);
    way = select(way, 0u, size.x >= size.y && size.x >= size.z);
    let last = 2u * way + u32(normal[way] < 0.0) + select(0u, 6u, pt_cache_arms) + 16u * u32(edge / PT_CACHE_EDGE);
    let place = pt_hash(cell.x + pt_hash(cell.y + pt_hash(cell.z + pt_hash(last))));
    let key = pt_hash(cell.z ^ pt_hash(cell.x ^ pt_hash(cell.y ^ pt_hash(last ^ 0x9e3779b9u))));
    return vec2(place & (PT_CACHE_CELLS - 1u), max(key, 1u));
}

fn pt_cache_find(k: vec2<u32>) -> u32 {
    // All of the window, always: a cell that is freed must not hide the ones behind it.
    for (var i = 0u; i < PT_CACHE_WINDOW; i++) {
        let slot = (k.x + i) & (PT_CACHE_CELLS - 1u);
        if pt_cache[slot].key == k.y {
            return slot;
        }
    }
    return PT_NONE;
}

// The light arriving at a surface over pi; w 1: known, 0.5: by a cell still young, 0: not at all.
fn pt_cache_light(at: vec3<f32>, normal: vec3<f32>) -> vec4<f32> {
    if (pt_frame.flags & (PT_FRAME_CACHE | PT_FRAME_FRESH)) != PT_FRAME_CACHE {
        return vec4(0.0);
    }
    let slot = pt_cache_find(pt_cache_key(at, normal));
    if slot == PT_NONE || pt_cache[slot].samples == 0u {
        return vec4(0.0);
    }
    let c = pt_cache[slot];
    let least = select(PT_CACHE_LEAST, PT_CACHE_WARY, (pt_frame.flags & PT_FRAME_WARY) != 0u);
    let grown = c.samples >= least && (c.b >> 24u) >= PT_CACHE_GROWN && (pt_frame.flags & PT_FRAME_HURRY) == 0u;
    return vec4(unpack2x16float(c.rg), unpack2x16float(c.b & 0xffffu).x, select(0.5, 1.0, grown));
}

// The same from a place up to half a cell off along the surface: the cells' edges become noise.
fn pt_cache_light_near(at: vec3<f32>, normal: vec3<f32>, u: vec2<f32>) -> vec4<f32> {
    let side = normalize(select(cross(normal, vec3(0.0, 1.0, 0.0)), vec3(1.0, 0.0, 0.0), abs(normal.y) > 0.99));
    let off = (u - 0.5) * pt_cache_edge(at);
    return pt_cache_light(at + side * off.x + cross(normal, side) * off.y, normal);
}

// The light at a place in the shade (`PtCached::rest`), of a cell drawn by `u` from those about it; below 0: unknown.
// A slanted surface asks the cells of all ways it partly faces, each as often as it does: no edge where that turns.
fn pt_cache_rest(at: vec3<f32>, normal: vec3<f32>, u: vec2<f32>, choose: f32) -> f32 {
    if (pt_frame.flags & (PT_FRAME_CACHE | PT_FRAME_FRESH)) != PT_FRAME_CACHE {
        return -1.0;
    }
    let side = normalize(select(cross(normal, vec3(0.0, 1.0, 0.0)), vec3(1.0, 0.0, 0.0), abs(normal.y) > 0.99));
    let off = (u - 0.5) * (2.0 * pt_cache_edge(at));
    let near = at + side * off.x + cross(normal, side) * off.y;
    let n2 = normal * normal;
    var way = vec3(sign(normal.x), 0.0, 0.0);
    if choose >= n2.x + n2.y {
        way = vec3(0.0, 0.0, sign(normal.z));
    } else if choose >= n2.x {
        way = vec3(0.0, sign(normal.y), 0.0);
    }
    var slot = pt_cache_find(pt_cache_key(near, way));
    if slot == PT_NONE || pt_cache[slot].samples == 0u {
        slot = pt_cache_find(pt_cache_key(near, normal));
    }
    if slot == PT_NONE || pt_cache[slot].samples == 0u {
        slot = pt_cache_find(pt_cache_key(at, normal));
    }
    if slot == PT_NONE || pt_cache[slot].samples == 0u {
        return -1.0;
    }
    return pt_cache[slot].rest;
}
