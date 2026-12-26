// Feeds the light cache (cache.wgsl): of every 5 x 5 pixels one a frame sends a path over up to three
// surfaces, and at each, its cell gets a sample: what lamps, glow and the sun bring straight, and what a
// ray over the hemisphere finds, whose far end is lit by its own cell where that is known. So each frame
// carries light one bounce on, without end. After path.wgsl.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_2: texture_2d<f32>;
@group(0) @binding(4) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(5) var pt_depth: texture_depth_2d;
// This frame's samples: PT_CACHE_WORDS a cell, its key where it is new, the light's sum, their number, the
// sum of the brightness without the straight daylight.
@group(0) @binding(6) var<storage, read_write> pt_cache_new: array<atomic<u32>>;

// The windows' daylight (window.wgsl).
@group(0) @binding(7) var<storage, read> pt_shafts: array<PtShaft>;
@group(0) @binding(8) var pt_light_panes: texture_3d<f32>;
@group(0) @binding(9) var pt_light_sampler: sampler;

const PT_CACHE_BLOCK: u32 = 5u;
const PT_CACHE_WAY: u32 = 4u;            // the surfaces of a path; the last lights the one before alone
// What a surface sends on is held to this where PtFrame's `bounce_gain` raises it: the gain counts again at
// every one of the endless bounces.
const PT_CACHE_BRIGHT: f32 = 0.7;

// The cell a surface's samples go to: its own, or a free place taken for it.
fn pt_cache_claim(at: vec3<f32>, normal: vec3<f32>) -> u32 {
    let k = pt_cache_key(at, normal);
    let have = pt_cache_find(k);
    if have != PT_NONE {
        return have;
    }
    for (var i = 0u; i < PT_CACHE_WINDOW; i++) {
        let slot = (k.x + i) & (PT_CACHE_CELLS - 1u);
        if pt_cache[slot].key != 0u {
            continue;
        }
        // The exchange may fail for no reason: again, while the place is still free.
        for (var again = 0u; again < 4u; again++) {
            let was = atomicCompareExchangeWeak(&pt_cache_new[PT_CACHE_WORDS * slot], 0u, k.y);
            if was.exchanged || was.old_value == k.y {
                return slot;
            }
            if was.old_value != 0u {
                break;
            }
        }
    }
    return PT_NONE;
}

// `day`: the brightness of the light's part that `PtCached::rest` is without.
fn pt_cache_add(slot: u32, light: vec3<f32>, day: f32) {
    let held = pt_scrub(light);
    let scale = min(1.0, PT_CACHE_MOST / max(max(held.x, max(held.y, held.z)), 1e-6));
    let kept = held * scale;
    // Rounded by chance, so that dim light is not lost.
    let words = vec4<u32>(vec4(kept, max(pt_luminance(kept) - scale * day, 0.0)) * PT_CACHE_UNIT + pt_random2().x);
    if atomicAdd(&pt_cache_new[PT_CACHE_WORDS * slot + 4u], 1u) >= PT_CACHE_FULL {
        return;
    }
    for (var i = 0u; i < 3u; i++) {
        atomicAdd(&pt_cache_new[PT_CACHE_WORDS * slot + 1u + i], words[i]);
    }
    atomicAdd(&pt_cache_new[PT_CACHE_WORDS * slot + 5u], words.w);
}

@compute @workgroup_size(8, 8)
fn pt_cache_gather(@builtin(global_invocation_id) id: vec3<u32>) {
    if (pt_frame.flags & (PT_FRAME_CACHE | PT_FRAME_FRESH)) != PT_FRAME_CACHE {
        return;
    }
    let at_random = pt_hash(id.x + pt_hash(id.y + pt_hash(pt_frame.frame)));
    let pixel = PT_CACHE_BLOCK * id.xy + vec2(at_random % PT_CACHE_BLOCK, (at_random / 8192u) % PT_CACHE_BLOCK);
    if any(pixel >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(pixel);
    let p = pt_primary(pixel, textureLoad(pt_depth, at, 0), textureLoad(pt_surface_0, at, 0), textureLoad(pt_surface_1, at, 0), textureLoad(pt_surface_2, at, 0), textureLoad(pt_surface_3, at, 0));
    if p.kind == PT_KIND_NONE {
        return;
    }
    pt_random_start(pixel);
    let indoors = (pt_info.flags & PT_INFO_SKY) == 0u;

    // Every surface as if of white paint: its cell keeps what arrives, not what it makes of it.
    var v: PtVertex;
    v.position = p.position;
    v.lift = pt_lift(p.position, p.distance) + select(0.0, 1.0, p.kind == PT_KIND_FOLIAGE);
    v.skip = select(0u, PT_MASK_PLAYER, p.kind == PT_KIND_FIRST_PERSON);
    v.diffuse_color = vec3(1.0);
    v.bsdf = pt_bsdf(p.ns, p.ng, p.view, vec3(0.0), 0.0, 1.0, 0.0, p.transmission);

    var slots: array<u32, PT_CACHE_WAY>;
    var found: array<vec3<f32>, PT_CACHE_WAY>;
    var day: array<f32, PT_CACHE_WAY>;             // the brightness of the straight daylight in it
    var sent_on: array<vec3<f32>, PT_CACHE_WAY>;   // of the next surface's light, where its cell did not say
    var count = 0u;
    var end = vec4(0.0);
    var width = pt_frame.pixel_cone * p.distance;
    let points = pt_points(max(pt_frame.candidates / 2u, 1u));
    for (var i = 0u; i < PT_CACHE_WAY; i++) {
        count = i + 1u;
        let last = count == PT_CACHE_WAY;
        slots[i] = PT_NONE;
        sent_on[i] = vec3(0.0);
        let direct = pt_direct(v, 0.0, !last, pt_frame.candidates, points, 1u);
        found[i] = direct.diffuse / v.bsdf.diffuse;
        day[i] = pt_luminance(direct.day) / v.bsdf.diffuse;
        if last {
            // Better a young cell's word than none of the light beyond.
            if (v.skip == 0u) && end.w > 0.0 {
                found[i] = end.rgb;
            }
            break;
        }
        if v.skip == 0u || pt_shade_on() {
            pt_cache_arms = v.skip != 0u;
            slots[i] = pt_cache_claim(v.position, v.bsdf.ng);
            pt_cache_arms = false;
        }
        let next = pt_next(v, 0.0);
        let hit = pt_closest(pt_start(v, next.dir), next.dir, 0.5 * v.lift, PT_FAR, pt_rays(PT_MASK_ALL, v.skip));
        if hit.t < 0.0 {
            // Indoors the room's ambient light is its reader's to add.
            if !indoors {
                found[i] += hit.through * pt_escape(next.dir);
            }
            break;
        }
        width += PT_DIFFUSE_CONE * hit.t;
        var s = pt_surface(hit, next.dir, width);
        s.ng = select(s.ng, -s.ng, dot(s.ng, next.dir) > 0.0);
        s.ns = select(s.ns, -s.ns, dot(s.ns, s.ng) < 0.0);
        if !s.has_lamp {
            found[i] += hit.through * s.emissive * (pt_path_part(v, s, hit, next, points) * pt_glow_gain());
        }
        if s.unlit {
            break;
        }
        let made = pt_bsdf(s.ns, s.ng, -next.dir, s.base, s.metallic, s.roughness, s.reflectance, s.transmission);
        let color = hit.through * (pt_sent_on(s.base, PT_CACHE_BRIGHT) * (1.0 - s.metallic) * made.diffuse + made.weight);
        let known = pt_cache_light_near(s.position, s.ng, pt_random2());
        end = known;
        if known.w == 1.0 {
            found[i] += color * known.rgb;
            // On to feed that cell too, but not on and on.
            if i > 0u {
                break;
            }
        } else {
            sent_on[i] = color;
        }
        v.position = s.position;
        v.lift = pt_lift(s.position, width);
        v.skip = 0u;
        v.bsdf = pt_bsdf(s.ns, s.ng, -next.dir, vec3(0.0), 0.0, 1.0, 0.0, s.transmission);
    }

    var light = vec3(0.0);
    for (var i = count; i > 0u; i--) {
        light = found[i - 1u] + sent_on[i - 1u] * light;
        if slots[i - 1u] != PT_NONE {
            pt_cache_add(slots[i - 1u], light, day[i - 1u]);
        }
    }
}
