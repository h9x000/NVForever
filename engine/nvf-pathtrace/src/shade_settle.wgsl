// The mean of the light in the shade (shade.wgsl) from the sums cache_resolve.wgsl made of the cells.

@group(0) @binding(1) var<storage, read_write> pt_shade_sums: array<u32>;
@group(0) @binding(2) var<storage, read_write> pt_shade_kept: PtShade;

// Fewer cells than this say nothing of the place.
const PT_SHADE_CELLS: f32 = 256.0;

@compute @workgroup_size(1)
fn pt_shade_settle() {
    let of_light = f32(pt_shade_sums[0]);
    let of_made = f32(pt_shade_sums[1]);
    let count = f32(pt_shade_sums[2]) / PT_SHADE_UNIT;
    let of_day = f32(pt_shade_sums[3]) / PT_SHADE_UNIT;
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
    let day = of_day / count;
    var raise = 1.0;
    if pt_frame.shade_day > 0.0 {
        raise = mix(1.0, pt_frame.shade_by_day, day * day / (day * day + pt_frame.shade_day * pt_frame.shade_day));
    }
    pt_shade_kept.frames = min(pt_shade_kept.frames + 1u, 65535u);
    // At once in a new place, then slowly.
    let share = max(pt_frame.shade_rate, 1.0 / f32(pt_shade_kept.frames));
    pt_shade_kept.lift = mix(pt_shade_kept.lift, lift, share);
    pt_shade_kept.raise = mix(pt_shade_kept.raise, raise, share);
    pt_shade_kept.mean = mix(pt_shade_kept.mean, root * root, share);
}
