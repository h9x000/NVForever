// The integrator [design]: one path a pixel from the raster's surface, up to `pt_frame.bounces` rays
// long. At every surface of it one lamp or glowing point (two at the first) and the sun are asked for
// directly; sky and the light that bounces are found by the path's own rays. After path.wgsl and scatter.wgsl.

@group(0) @binding(1) var pt_surface_0: texture_2d<f32>;
@group(0) @binding(2) var pt_surface_1: texture_2d<f32>;
@group(0) @binding(3) var pt_surface_2: texture_2d<f32>;
@group(0) @binding(4) var pt_surface_3: texture_2d<f32>;
@group(0) @binding(5) var pt_depth: texture_depth_2d;
@group(0) @binding(6) var pt_out_diffuse: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var pt_out_specular: texture_storage_2d<rgba16float, write>;

// The windows' daylight (window.wgsl).
@group(0) @binding(8) var<storage, read> pt_shafts: array<PtShaft>;
@group(0) @binding(9) var pt_light_panes: texture_3d<f32>;
@group(0) @binding(10) var pt_light_sampler: sampler;
@group(0) @binding(11) var<storage, read> pt_shade_of: PtShade;

@compute @workgroup_size(8, 8)
fn pt_trace(@builtin(global_invocation_id) id: vec3<u32>) {
    let pixel = id.xy;
    if any(pixel >= pt_frame.size) {
        return;
    }
    let at = vec2<i32>(pixel);
    let depth = textureLoad(pt_depth, at, 0);
    let p = pt_primary(pixel, depth, textureLoad(pt_surface_0, at, 0), textureLoad(pt_surface_1, at, 0), textureLoad(pt_surface_2, at, 0), textureLoad(pt_surface_3, at, 0));
    if pt_frame.view >= PT_VIEW_TRACED_NORMAL && pt_frame.view != PT_VIEW_SHADE {
        textureStore(pt_out_diffuse, at, vec4(pt_traced_view(pixel), 0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        return;
    }
    if p.kind == PT_KIND_NONE {
        textureStore(pt_out_diffuse, at, vec4(0.0));
        textureStore(pt_out_specular, at, vec4(0.0));
        return;
    }
    pt_random_start(pixel);
    let reference = pt_reference();
    let indoors = (pt_info.flags & PT_INFO_SKY) == 0u && !reference;

    var v: PtVertex;
    v.position = p.position;
    v.lift = pt_lift(p.position, p.distance);
    if p.kind == PT_KIND_FOLIAGE {
        // Leaves sway in the picture and stand still in the structure.
        v.lift += 1.0;
        pt_from_plant = true;
    }
    v.skip = select(0u, PT_MASK_PLAYER, p.kind == PT_KIND_FIRST_PERSON);
    v.diffuse_color = p.base * (1.0 - p.metallic);
    v.bsdf = pt_bsdf(p.ns, p.ng, p.view, p.base, p.metallic, p.roughness, p.reflectance, p.transmission);

    var chance = pt_specular_chance(v);
    var points = pt_points(pt_frame.candidates);
    // Skin (scatter.wgsl): the diffuse light is gathered where it went in, the highlight here.
    let scale = select(0.0, pt_skin_scale(pt_frame.pixel_cone * p.distance), p.skin && pt_frame.skin > 0.0);
    let scatters = scale > 0.0;
    var under = PtScattered(v, vec3(1.0));
    if scatters {
        under = pt_scatter(v, scale);
        // A few millimetres off, most often on the same triangle.
        v.raise = under.v.raise;
        v.bsdf.round = under.v.bsdf.round;
    } else if p.skin || p.worn {
        v = pt_rounded(v);
        under.v = v;
    }
    var direct = pt_direct(under.v, chance, pt_frame.bounces > 0u, pt_frame.candidates, points, 2u);
    if scatters {
        var shine = v;
        shine.diffuse_color = vec3(0.0);
        shine.bsdf.diffuse = 0.0;
        let here = pt_direct(shine, chance, pt_frame.bounces > 0u, pt_frame.candidates, points, 1u);
        direct = PtDirect(direct.diffuse * under.weight, here.specular, here.reach, direct.day * under.weight, here.day_shine);
    }
    var diffuse = direct.diffuse;
    var specular = direct.specular / v.bsdf.weight;
    let first_weight = v.bsdf.weight;
    let first_diffuse = v.bsdf.diffuse;

    // The path. `carried`: what light found now becomes in the first lobe's signal.
    var carried = vec3(1.0);
    var seen = vec3(0.0);        // by the first ray itself: as sharp as direct light
    var bounced = vec3(0.0);     // the rest, clamped
    var first_distance = 0.0;
    var first_specular = false;
    var wide = false;            // a diffuse bounce lies behind
    // Light without a source: a room's ambient, or outdoors what a place the sky does not reach has.
    let fill = select(pt_info.shelter, pt_info.ambient, indoors);
    var ambient = !reference;    // it is still to be taken
    var cone = pt_frame.pixel_cone;
    var width = cone * p.distance;
    for (var bounce = 0u; bounce < pt_frame.bounces; bounce++) {
        var next = pt_next(v, chance);
        if bounce == 0u && scatters && !next.specular {
            v = under.v;
            next = pt_scattered_ray(v, chance);
            next.weight *= under.weight;
        }
        carried *= next.weight;
        if bounce == 0u {
            first_specular = next.specular;
            if first_specular {
                carried /= v.bsdf.weight;
            }
        } else if !next.specular {
            carried *= v.diffuse_color;
        }
        if !(max(carried.x, max(carried.y, carried.z)) > 0.0) {
            break;
        }
        if bounce >= 2u {
            // Russian roulette.
            let live = clamp(max(carried.x, max(carried.y, carried.z)), 0.05, 1.0);
            if pt_random2().x >= live {
                break;
            }
            carried /= live;
        }
        let start = pt_start(v, next.dir);
        let hit = pt_closest(start, next.dir, 0.5 * v.lift, PT_FAR, pt_rays(PT_MASK_ALL, v.skip));
        let missed = hit.t < 0.0;
        let way = select(hit.t, PT_FAR, missed);
        if bounce == 0u {
            first_distance = clamp(way, 0.01, PT_FAR_HIT);
        }
        if next.specular && next.density > 0.0 && pt_shares(v.bsdf.alpha) {
            // Each less the glass before it, which need not be all the ray passed.
            let met = carried * pt_met_lights(v, start, next.dir, next.density, way, hit.through);
            if bounce == 0u { seen += met; } else { bounced += met; }
        }
        carried *= hit.through;
        // The seen surface's contact shade: on what surfaces send it, not on a glowing one's own light,
        // which the direct rays bring too. The light cache's cells, which others read, are without it.
        let contact = select(1.0, pt_contact(way), bounce == 0u && !missed && !next.specular);
        var found = vec3(0.0);
        if missed {
            if ambient || !indoors {
                found += pt_escape(next.dir);
            }
            if bounce == 0u { seen += carried * found; } else { bounced += carried * found; }
            break;
        }
        if ambient && !next.specular {
            // Indoors the authored ambient light stands for all the light a room's fill has no
            // source for. A path takes it once, at its first diffuse ray, the more the farther that
            // ray went: corners darken, and what a mirror shows is lit as it is seen.
            // Outdoors every ray that does not leave takes it: open ground has none, a cave's floor all.
            found += fill * select(1.0, 1.0 - exp(-way / PT_AMBIENT_REACH), indoors) * contact;
            ambient = false;
        }

        cone += select(PT_DIFFUSE_CONE, v.bsdf.alpha * 0.5, next.specular);
        width += cone * way;
        var s = pt_surface(hit, next.dir, width);
        s.ng = select(s.ng, -s.ng, dot(s.ng, next.dir) > 0.0);
        s.ns = select(s.ns, -s.ns, dot(s.ns, s.ng) < 0.0);
        let shape = select(1.0, select(0.0, pt_lamps_shape(v.bsdf.alpha), next.specular), s.has_lamp);
        if shape > 0.0 {
            found += s.emissive * (shape * pt_path_part(v, s, hit, next, points) * pt_glow_gain());
        }
        if bounce == 0u { seen += carried * found; } else { bounced += carried * found; }
        if s.unlit {
            break;
        }
        carried *= contact;

        wide = wide || !next.specular;
        let alpha = v.bsdf.alpha;
        let rough = select(s.roughness, max(s.roughness, PT_ROUGH_AFTER_DIFFUSE), wide && !reference);
        v.position = s.position;
        v.lift = pt_lift(s.position, width);
        v.skip = 0u;
        v.raise = vec3(0.0);
        v.diffuse_color = pt_sent_on(s.base, 0.9) * (1.0 - s.metallic);
        v.bsdf = pt_bsdf(s.ns, s.ng, -next.dir, s.base, s.metallic, rough, s.reflectance, s.transmission);
        // A cell of the light cache knows what arrives here over all further bounces, straight light too: the
        // path ends, but where it would show: in a mirror, or in a corner nearer than a cell's edge.
        let spread = 2.0 * way * sqrt(0.5 * alpha * alpha / max(1.0 - alpha * alpha, 1e-4));
        let edge = pt_cache_edge(s.position);
        if way > edge && (wide || spread > edge) {
            let known = pt_cache_light_near(s.position, s.ng, pt_random2());
            if known.w == 1.0 || (known.w > 0.0 && bounce + 1u == pt_frame.bounces) {
                let light = known.rgb + select(vec3(0.0), fill * select(PT_SHELTERED, 1.0, indoors), ambient);
                bounced += carried * light * (v.diffuse_color * v.bsdf.diffuse + v.bsdf.weight);
                break;
            }
        }
        let last = bounce + 1u == pt_frame.bounces;
        chance = pt_specular_chance(v);
        // The last surface sends no ray of its own: its direct rays share with none.
        points = pt_points(max(pt_frame.candidates / 4u, 1u));
        let light = pt_direct(v, chance, !last, max(pt_frame.candidates / 2u, 1u), points, 1u);
        bounced += carried * (light.diffuse * v.diffuse_color + light.specular);
        if last && ambient {
            bounced += carried * fill * select(PT_SHELTERED, 1.0, indoors) * (v.diffuse_color * v.bsdf.diffuse + v.bsdf.weight);
        }
    }

    if !reference {
        // Against single bright pixels: only what came over a bounce, and by its brightness.
        let most = pt_frame.clamp_indirect;
        bounced *= min(1.0, most / max(pt_luminance(bounced), 1e-6));
    }
    // A highlight moves over the picture as the lamp's mirror image does, not as what lies behind.
    var reach = select(0.0, first_distance, first_specular);
    let highlight = pt_luminance(specular);
    if highlight > 0.0 && highlight > select(0.0, pt_luminance(seen + bounced), first_specular) {
        reach = direct.reach;
    }
    if first_specular {
        specular += seen + bounced;
    } else {
        diffuse += seen + bounced;
    }
    let shade = pt_shade_here(p, direct.day, first_diffuse);
    let times = shade.x;
    let rest = (diffuse - direct.day) * times;
    // The eye sees little colour in the dark.
    diffuse = direct.day + mix(rest, vec3(pt_luminance(rest)), shade.y);
    // A mirror shows other places, whose light is not this one's.
    let shine = direct.day_shine / first_weight;
    specular = shine + (specular - shine) * mix(1.0, times, smoothstep(0.15, 0.4, p.roughness));
    if pt_frame.view == PT_VIEW_SHADE {
        diffuse = vec3(0.25 * times);
        specular = vec3(0.0);
    }
    textureStore(pt_out_diffuse, at, vec4(pt_scrub(diffuse), select(first_distance, 0.0, first_specular)));
    textureStore(pt_out_specular, at, vec4(pt_scrub(specular), reach));
}

// Shadow contrast (shade.wgsl): how many times as bright the seen surface's light is made, but for the straight
// daylight `day` on it, and how far that light goes to grey. By this frame's rays, sunlit or not: their mean goes
// evenly over a shadow's soft edge.
fn pt_shade_here(p: PtPrimary, day: vec3<f32>, diffuse: f32) -> vec2<f32> {
    if !pt_shade_on() || pt_shade_of.frames == 0u {
        return vec2(1.0, 0.0);
    }
    pt_cache_arms = p.kind == PT_KIND_FIRST_PERSON;
    let rest = pt_cache_rest(p.position, p.ng, pt_random2(), pt_random2().x);
    pt_cache_arms = false;
    if rest < 0.0 {
        return vec2(1.0, 0.0);
    }
    let level = rest + pt_frame.shade_fill;
    // Outdoors the fill lies on everything: counted, it kept half of the stops from the darkest places.
    let dark = pt_shade_dark(select(level, rest, (pt_info.flags & PT_INFO_SKY) != 0u));
    var times = pt_shade_times(level, dark, pt_shade_of);
    // The sun or the moon stays the brightest: light in its shadow bends toward a share of its own.
    let most = max(pt_frame.shade_sun * pt_luminance(pt_sun_light(p.position)) / PT_PI, pt_frame.shade_most * pt_shade_of.mean);
    let over = level * times / max(most, 1e-6);
    times *= pow(1.0 + over * over, -0.5 * min(2.5 * pt_frame.shade, 1.0));
    let straight = pt_luminance(day) / max(diffuse, 1e-3);
    return vec2(mix(times, 1.0, straight / max(straight + level * times, 1e-6)), saturate(pt_frame.shade_grey) * dark);
}

// ---- the developer's views of the traced scene ----

// The scene as rays from the eye find it, to hold against the raster's picture.
fn pt_traced_view(pixel: vec2<u32>) -> vec3<f32> {
    let through = pt_unproject(pt_frame.world_from_clip, vec2<f32>(pixel) + 0.5, 1.0);
    let dir = normalize(through - pt_frame.eye);
    let hit = pt_closest(pt_frame.eye, dir, 0.1, PT_FAR, PT_MASK_ALL & ~PT_MASK_PLAYER);
    if hit.t < 0.0 {
        return vec3(0.0);
    }
    if pt_frame.view == PT_VIEW_TRACED_INSTANCE {
        let h = pt_hash(hit.instance);
        return vec3(f32(h & 255u), f32((h >> 8u) & 255u), f32((h >> 16u) & 255u)) / 255.0;
    }
    let s = pt_surface(hit, dir, pt_frame.pixel_cone * hit.t);
    if pt_frame.view == PT_VIEW_LIGHT_CACHE {
        // Magenta: no cell a path could end at.
        let known = pt_cache_light(s.position, select(s.ng, -s.ng, dot(s.ng, dir) > 0.0));
        return select(vec3(1.0, 0.0, 1.0), known.rgb, known.w == 1.0);
    }
    return select(s.base, s.ns * 0.5 + 0.5, pt_frame.view == PT_VIEW_TRACED_NORMAL);
}
