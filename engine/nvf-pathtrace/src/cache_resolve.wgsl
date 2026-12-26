// Takes a frame's samples (cache_gather.wgsl) into the cells' means, and frees cells no path comes to. On the way
// it sums up the light in the shade for shade_settle.wgsl. After shade.wgsl.

@group(0) @binding(1) var<storage, read_write> pt_cache_new: array<u32>;
@group(0) @binding(2) var<storage, read_write> pt_cache_kept: array<PtCached>;
@group(0) @binding(3) var<storage, read_write> pt_shade_sums: array<atomic<u32>>;

var<workgroup> pt_shade_group: array<atomic<u32>, PT_SHADE_WORDS>;

// A mean goes back over this many samples, or some frames' worth where more come.
const PT_CACHE_KEEP: u32 = 128u;
const PT_CACHE_KEEP_FRAMES: u32 = 8u;
const PT_CACHE_IDLE: u32 = 120u;         // frames
const PT_CACHE_RIPE: u32 = 64u;          // frames
const PT_CACHE_FORGET: f32 = 2.0;
// The light changed where the last few samples' mean leaves the whole mean by this many of its standard
// deviations and this share of it.
const PT_CACHE_LATE: u32 = 16u;
const PT_CACHE_JUDGED: u32 = 6u;         // frames before a cell's variance says anything
const PT_CACHE_DOUBT: f32 = 9.0;          // squared
const PT_CACHE_LEAN: f32 = 2.0;           // squared: from here on the memory shortens
const PT_CACHE_DOUBT_SHARE: f32 = 0.1;

@compute @workgroup_size(64)
fn pt_cache_resolve(@builtin(global_invocation_id) id: vec3<u32>, @builtin(local_invocation_index) nth: u32) {
    if (pt_frame.flags & PT_FRAME_CACHE) != 0u {
        pt_cache_resolve_cell(id.x);
    }
    workgroupBarrier();
    if nth < PT_SHADE_WORDS {
        let sum = atomicLoad(&pt_shade_group[nth]);
        if sum != 0u {
            atomicAdd(&pt_shade_sums[nth], sum);
        }
    }
}

// A cell's part in the mean of the light in the shade: every cell counts alike, as they grow with the distance to
// the eye, and the less the more of its light is the sun's.
fn pt_shade_count(slot: u32, c: PtCached) {
    if !pt_shade_on() || c.key == 0u || c.samples == 0u {
        return;
    }
    let level = min(c.rest + pt_frame.shade_fill, PT_CACHE_MOST);
    if level <= 0.0 {
        return;
    }
    let all = pt_luminance(vec3(unpack2x16float(c.rg), unpack2x16float(c.b & 0xffffu).x)) + pt_frame.shade_fill;
    let share = saturate(level / max(all, 1e-6));
    // Daylit by what of its light is daylight, dark counting as light: neither a cell in a sunbeam nor a trace of sky
    // on a black one says more than one cell can.
    let day = max(all - level, 0.0);
    let daylit = day / max(day + level + pt_frame.shade_dark, 1e-6);
    // Its other light is known after some samples, daylight from the first; and cells few paths come to, as a daylit
    // room's next door, would else come to count one by one for many seconds, and the picture darken with them.
    let ripe = f32(c.samples >= PT_CACHE_LEAST);
    let made = array<f32, PT_SHADE_WORDS>(ripe * share * sqrt(level), ripe * share * pow(level, 0.5 * (1.0 - pt_frame.shade)), ripe * share, daylit, 1.0);
    // Rounded by chance, so that dim light is not lost.
    let by_chance = f32(pt_hash(slot ^ pt_hash(pt_frame.frame)) >> 8u) / 16777216.0;
    for (var i = 0u; i < PT_SHADE_WORDS; i++) {
        atomicAdd(&pt_shade_group[i], u32(made[i] * PT_SHADE_UNIT + by_chance));
    }
}

fn pt_cache_resolve_cell(slot: u32) {
    let row = PT_CACHE_WORDS * slot;
    let key = pt_cache_new[row];
    let count = min(pt_cache_new[row + 4u], PT_CACHE_FULL);   // the others came too late for the sum
    var c = pt_cache_kept[slot];
    if key != 0u {
        c = PtCached(key, 0u, 0u, 0u, 0.0, 0.0, 0.0);
    }
    if (pt_frame.flags & PT_FRAME_FRESH) != 0u {
        c = PtCached(0u, 0u, 0u, 0u, 0.0, 0.0, 0.0);
    }
    if c.key != 0u {
        if (pt_frame.flags & PT_FRAME_HURRY) != 0u {
            // What it held serves where a path would end, until its first sample.
            c.samples = min(c.samples, 1u);
            c.b &= 0xffffffu;
        }
        if count == 0u {
            c.b += 0x10000u;
            if ((c.b >> 16u) & 255u) > PT_CACHE_IDLE {
                c = PtCached(0u, 0u, 0u, 0u, 0.0, 0.0, 0.0);
            }
        } else {
            let light = vec3(f32(pt_cache_new[row + 1u]), f32(pt_cache_new[row + 2u]), f32(pt_cache_new[row + 3u])) / (PT_CACHE_UNIT * f32(count));
            var old = vec3(unpack2x16float(c.rg), unpack2x16float(c.b & 0xffffu).x);
            let rest = f32(pt_cache_new[row + 5u]) / (PT_CACHE_UNIT * f32(count));
            var old_rest = c.rest;
            let n = f32(count);
            let now = pt_luminance(light);
            var age = min((c.b >> 24u) + 1u, 255u);
            // The first samples of a cell saw its neighbours before those had their light: a frame's weight
            // grows with the cell's age until the mean is full.
            var before = min(c.samples, max(PT_CACHE_KEEP, PT_CACHE_KEEP_FRAMES * count));
            if age < PT_CACHE_RIPE {
                // Rounded, or a cell with one sample a frame keeps none of those before; but cut where those saw
                // light that is gone, which is forgotten the sooner.
                let up = select(0.5, 0.0, (pt_frame.flags & PT_FRAME_WARY) != 0u);
                before = u32(f32(before) * pow(f32(age - 1u) / f32(age), PT_CACHE_FORGET) + up);
            }
            let few = f32(min(c.samples, PT_CACHE_LATE));
            let late = mix(c.late, now, n / (few + n));
            let off = abs(late - pt_luminance(old));
            // How many standard deviations, squared: by the variance before this frame, as the change itself
            // must not excuse it.
            let doubt = off * off * f32(PT_CACHE_LATE) / max(c.spread, 1e-12);
            if age > PT_CACHE_JUDGED {
                // Held to what is likely, or a change would raise it before it is seen as one.
                let far = (now - c.late) * (now - c.late) * n;
                c.spread = mix(c.spread, min(far, 6.0 * c.spread), n / (f32(before) + n));
                // While they keep to one side the mean's memory shortens toward theirs; past doubt it goes to
                // where they are. The cell stays believed: paths past it would cost more than its noise.
                before = max(min(before, PT_CACHE_LATE), u32(f32(before) * min(1.0, PT_CACHE_LEAN / max(doubt, 1e-6))));
                if off > PT_CACHE_DOUBT_SHARE * pt_luminance(old) && doubt > PT_CACHE_DOUBT {
                    let to_late = late / max(pt_luminance(old), 1e-6);
                    old *= to_late;
                    old_rest *= to_late;
                    before = min(before, PT_CACHE_LATE);
                    age = min(age, PT_CACHE_GROWN);
                }
            } else {
                c.spread = mix(c.spread, (now - c.late) * (now - c.late) * n, n / (f32(before) + n));
            }
            c.late = late;
            let mean = mix(old, light, n / (f32(before) + n));
            c = PtCached(c.key, pack2x16float(mean.xy), pack2x16float(vec2(mean.z, 0.0)) | (age << 24u), before + count, c.late, c.spread, mix(old_rest, rest, n / (f32(before) + n)));
        }
    }
    pt_cache_kept[slot] = c;
    pt_shade_count(slot, c);
    if key != 0u || count != 0u {
        for (var i = 0u; i < PT_CACHE_WORDS; i++) {
            pt_cache_new[row + i] = 0u;
        }
    }
}
