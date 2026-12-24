// Takes a frame's samples (cache_gather.wgsl) into the cells' means, and frees cells no path comes to.

@group(0) @binding(1) var<storage, read_write> pt_cache_new: array<u32>;
@group(0) @binding(2) var<storage, read_write> pt_cache_kept: array<PtCached>;

// A mean goes back over this many samples, or some frames' worth where more come: light that changes shows
// within a second or two.
const PT_CACHE_KEEP: u32 = 128u;
const PT_CACHE_KEEP_FRAMES: u32 = 8u;
const PT_CACHE_IDLE: u32 = 120u;         // frames

@compute @workgroup_size(64)
fn pt_cache_resolve(@builtin(global_invocation_id) id: vec3<u32>) {
    if (pt_frame.flags & PT_FRAME_CACHE) == 0u {
        return;
    }
    let slot = id.x;
    let row = PT_CACHE_WORDS * slot;
    let key = pt_cache_new[row];
    let count = pt_cache_new[row + 4u];
    var c = pt_cache_kept[slot];
    if key != 0u {
        c = PtCached(key, 0u, 0u, 0u);
    }
    if (pt_frame.flags & PT_FRAME_FRESH) != 0u {
        c = PtCached(0u, 0u, 0u, 0u);
    }
    if c.key != 0u {
        if count == 0u {
            c.b_idle += 0x10000u;
            if (c.b_idle >> 16u) > PT_CACHE_IDLE {
                c = PtCached(0u, 0u, 0u, 0u);
            }
        } else {
            let light = vec3(f32(pt_cache_new[row + 1u]), f32(pt_cache_new[row + 2u]), f32(pt_cache_new[row + 3u])) / (PT_CACHE_UNIT * f32(count));
            let before = min(c.samples, max(PT_CACHE_KEEP, PT_CACHE_KEEP_FRAMES * count));
            let old = vec3(unpack2x16float(c.rg), unpack2x16float(c.b_idle & 0xffffu).x);
            let mean = mix(old, light, f32(count) / f32(before + count));
            c = PtCached(c.key, pack2x16float(mean.xy), pack2x16float(vec2(mean.z, 0.0)), before + count);
        }
    }
    pt_cache_kept[slot] = c;
    if key != 0u || count != 0u {
        for (var i = 0u; i < PT_CACHE_WORDS; i++) {
            pt_cache_new[row + i] = 0u;
        }
    }
}
