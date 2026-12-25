// The shadow ray toward a lamp, of a surface (trace.wgsl) and of the air (fog.wgsl): needs the scene's
// library (`pt_visible`) and common.wgsl.

// How near its lamp a fixture is the lamp's own housing, and how near anything is what the lamp is set
// into, in game units [design]: the game hangs its lights a little below their models, or in them.
const PT_HOUSING: f32 = 48.0;
const PT_SOCKET: f32 = 12.0;

// The share of a lamp's light that gets from `reach` along the ray to its start. Every object stands in
// its way, a lamp post or another lamp's housing too; only what holds this lamp does not. Glass dims it.
fn pt_lamp_through(start: vec3<f32>, dir: vec3<f32>, tmin: f32, reach: f32, skip: u32) -> vec3<f32> {
    // Glass nearer the lamp than this is its own shade or bulb.
    let housing = reach - PT_HOUSING;
    var through = vec3(1.0);
    if housing > tmin {
        through = pt_light_through(start, dir, tmin, housing, pt_rays(PT_MASK_ALL, skip));
        if all(through <= vec3(0.0)) {
            return through;
        }
    }
    return select(vec3(0.0), through, pt_lamp_open_near(start, dir, tmin, reach, skip));
}

// The same as yes or no, for which glass is not there.
fn pt_lamp_open(start: vec3<f32>, dir: vec3<f32>, tmin: f32, reach: f32, skip: u32) -> bool {
    let housing = reach - PT_HOUSING;
    if housing > tmin && !pt_visible(start, dir, tmin, housing, pt_rays(PT_MASK_ALL, skip)) {
        return false;
    }
    return pt_lamp_open_near(start, dir, tmin, reach, skip);
}

// Past what holds the lamp.
fn pt_lamp_open_near(start: vec3<f32>, dir: vec3<f32>, tmin: f32, reach: f32, skip: u32) -> bool {
    let from_t = max(reach - PT_HOUSING, tmin);
    let socket = reach - PT_SOCKET;
    return socket <= from_t || pt_visible(start, dir, from_t, socket, pt_rays(PT_MASK_LAMP, skip));
}
