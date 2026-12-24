// What aims rays at light [design], for every kernel that asks lamps for light, of a surface
// (trace.wgsl) or of the air (fog): group 3, made anew each frame ahead of them (aim.rs). After
// contract.wgsl.
//
// THE LAMP GRID (lamp_grid.wgsl; clustered culling, as O. Olsson et al., "Clustered Deferred and Forward
// Shading", 2012, in boxes of the world's axes rather than the view's): two boxes of cells about the
// eye. A cell holds a bit for every lamp whose range touches it, so a place is only offered lamps that
// can reach it. No lamp's light is lost: it is 0 from its range on. Past both boxes: the whole list.

const PT_GRID: vec3<u32> = vec3<u32>(32u, 16u, 32u);
const PT_GRID_CELLS: u32 = 16384u;       // of one box
const PT_GRID_WORDS: u32 = 16u;          // of a cell: a bit for each of 512 lamps
const PT_GRID_NEAR: f32 = 128.0;         // a cell's edge in game units, of the inner box
const PT_GRID_FAR: f32 = 512.0;          // and of the outer

struct PtGrid {
    near_from: vec3<f32>, spare_0: u32,  // each box's least corner, scene space
    far_from: vec3<f32>, spare_1: u32,
    masks: array<u32>,                   // the inner box's cells, then the outer's
}

@group(3) @binding(0) var<storage, read> pt_grid: PtGrid;

// THE GLOWING TRIANGLES (emitters.wgsl): neon tubes, windows, screens, all that glows without a placed
// lamp to stand for it (`PT_FLAG_HAS_LAMP`). Of the listed ones each frame draws PT_GLOW_POINTS points,
// by area x glow x nearness to the eye; every surface tries some of those points beside its lamps. A
// path's ray may meet the same triangle, so the two share its light by their densities (E. Veach's
// balance heuristic), for which a triangle's density is kept (`pt_glow_density`). What is not listed has
// none, and the path's rays have all of its light.
const PT_GLOW_TRIANGLES: u32 = 262144u;  // the most listed
const PT_GLOW_POINTS: u32 = 4096u;

struct PtGlow {
    position: vec3<f32>, density: f32,   // scene space; its triangle's density to a unit of area
    normal: vec3<f32>, weight: f32,      // over how likely the point itself was drawn; 0: no point
    light: vec3<f32>, sides: u32,        // radiance, without PtFrame's `glow_gain`; 1: toward `normal` alone
}
struct PtGlowPoints { scale: f32, spare_0: u32, spare_1: u32, spare_2: u32, points: array<PtGlow> }

@group(3) @binding(1) var<storage, read> pt_glow_first: array<u32>;   // an instance's first triangle, or PT_NONE
@group(3) @binding(2) var<storage, read> pt_glow_share: array<f32>;   // x `scale`: a triangle's density
@group(3) @binding(3) var<storage, read> pt_glow: PtGlowPoints;

// Whether there are points at all.
fn pt_glow_any() -> bool {
    return pt_glow.scale > 0.0;
}

// The density to a unit of area a point of a triangle is drawn with, before the resampling; 0: not listed.
fn pt_glow_density(instance: u32, primitive: u32) -> f32 {
    if !pt_glow_any() || instance >= arrayLength(&pt_glow_first) || pt_glow_first[instance] == PT_NONE {
        return 0.0;
    }
    return pt_glow_share[pt_glow_first[instance] + primitive] * pt_glow.scale;
}

// The point to try as the `i`th of `count`, `u` in [0, 1) the same for all: evenly over the pool.
fn pt_glow_at(i: u32, count: u32, u: f32) -> u32 {
    return min(u32((f32(i) + u) * (f32(PT_GLOW_POINTS) / f32(count))), PT_GLOW_POINTS - 1u);
}

// The least corner of a box of `size` cells about `eye`.
fn pt_grid_from(eye: vec3<f32>, size: f32) -> vec3<f32> {
    return (floor(eye / size) - vec3<f32>(PT_GRID / 2u)) * size;
}

// The first word of the cell `at` lies in; PT_NONE past both boxes.
fn pt_grid_cell(at: vec3<f32>) -> u32 {
    let near = floor((at - pt_grid.near_from) / PT_GRID_NEAR);
    let far = floor((at - pt_grid.far_from) / PT_GRID_FAR);
    let most = vec3<f32>(PT_GRID);
    let in_near = all(near >= vec3(0.0)) && all(near < most);
    if !in_near && !(all(far >= vec3(0.0)) && all(far < most)) {
        return PT_NONE;
    }
    let c = vec3<u32>(select(far, near, in_near));
    return PT_GRID_WORDS * (select(PT_GRID_CELLS, 0u, in_near) + c.x + PT_GRID.x * (c.y + PT_GRID.y * c.z));
}

// The lamps that may reach a place, in the list's order.
struct PtLampWalk { cell: u32, count: u32, word: u32, bits: u32, passed: u32 }

fn pt_lamps_near(at: vec3<f32>) -> PtLampWalk {
    var w = PtLampWalk(pt_grid_cell(at), pt_info.lamp_count, 0u, 0u, 0u);
    if w.cell != PT_NONE {
        w.count = 0u;
        for (var i = 0u; i < PT_GRID_WORDS; i++) {
            w.count += countOneBits(pt_grid.masks[w.cell + i]);
        }
        w.bits = pt_grid.masks[w.cell];
    }
    return w;
}

// The row of the `n`th of them (below `count`). From call to call `n` may not fall.
fn pt_lamp_nth(w: ptr<function, PtLampWalk>, n: u32) -> u32 {
    if (*w).cell == PT_NONE {
        return n;
    }
    for (var here = countOneBits((*w).bits); (*w).passed + here <= n && (*w).word + 1u < PT_GRID_WORDS; here = countOneBits((*w).bits)) {
        (*w).passed += here;
        (*w).word += 1u;
        (*w).bits = pt_grid.masks[(*w).cell + (*w).word];
    }
    for (; (*w).passed < n; (*w).passed += 1u) {
        (*w).bits &= (*w).bits - 1u;
    }
    return 32u * (*w).word + firstTrailingBit((*w).bits);
}
