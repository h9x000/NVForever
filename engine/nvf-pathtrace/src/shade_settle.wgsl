// The mean of the light in the shade (shade.wgsl) from the sums cache_resolve.wgsl made of the cells.

@group(0) @binding(1) var<storage, read_write> pt_shade_sums: array<u32>;
@group(0) @binding(2) var<storage, read_write> pt_shade_kept: PtShade;

// Fewer cells than this say nothing of the place.
const PT_SHADE_CELLS: f32 = 256.0;
// So many daylit cells are few [design]: they come and go, and say less of the daylight than their share.
const PT_SHADE_FEW: f32 = 16.0;
// How far the daylight has to ask for another `raise` before it leaves its place, and how near it has to come to
// rest again [design]: cells come and go with the paths, and the picture would breathe with them.
const PT_SHADE_LEAVES: f32 = 0.1;
const PT_SHADE_ARRIVES: f32 = 0.01;

@compute @workgroup_size(1)
fn pt_shade_settle() {
    let of_light = f32(pt_shade_sums[0]);
    let of_made = f32(pt_shade_sums[1]);
    let count = f32(pt_shade_sums[2]) / PT_SHADE_UNIT;
    let of_day = f32(pt_shade_sums[3]) / PT_SHADE_UNIT;
    let cells = f32(pt_shade_sums[4]) / PT_SHADE_UNIT;
    for (var i = 0u; i < PT_SHADE_WORDS; i++) {
        pt_shade_sums[i] = 0u;
    }
    if (pt_frame.flags & PT_FRAME_FRESH) != 0u || !pt_shade_on() {
        pt_shade_kept.frames = 0u;
    }
    if !(count >= PT_SHADE_CELLS && of_light > 0.0 && of_made > 0.0) {
        return;
    }
    // Both sums are of square roots: the light's now, and what it would be with nothing lifted.
    let lift = 2.0 * log2(of_light / of_made);
    let root = of_light / (PT_SHADE_UNIT * count);
    // A room with daylight in it has its contrast from that, and its beams stand before the dark.
    let day = of_day / cells;
    var raise = 1.0;
    if pt_frame.shade_day > 0.0 {
        let few = PT_SHADE_FEW / cells;
        raise = mix(1.0, pt_frame.shade_by_day, day * day / (day * day + pt_frame.shade_day * pt_frame.shade_day + few * few));
    }
    pt_shade_kept.frames = min(pt_shade_kept.frames + 1u, 65535u);
    // At once in a new place, then slowly.
    let share = max(pt_frame.shade_rate, 1.0 / f32(pt_shade_kept.frames));
    pt_shade_kept.lift = mix(pt_shade_kept.lift, lift, share);
    // It settles after coming in, and then stands until the room's daylight is another.
    let off = abs(raise - pt_shade_kept.raise);
    if f32(pt_shade_kept.frames) * pt_frame.shade_rate < 1.0 || off > PT_SHADE_LEAVES {
        pt_shade_kept.moving = 1u;
    } else if off < PT_SHADE_ARRIVES {
        pt_shade_kept.moving = 0u;
    }
    if pt_shade_kept.moving != 0u {
        pt_shade_kept.raise = mix(pt_shade_kept.raise, raise, share);
    }
    pt_shade_kept.mean = mix(pt_shade_kept.mean, root * root, share);
}
