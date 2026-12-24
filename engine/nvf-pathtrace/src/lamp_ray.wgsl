// The shadow ray toward a lamp, of a surface (trace.wgsl) and of the air (fog.wgsl): needs the scene's
// library (`pt_visible`).

// How near its lamp a fixture is the lamp's own housing, and how near anything is what the lamp is set
// into, in game units [design]: the game hangs its lights a little below their models, or in them.
const PT_HOUSING: f32 = 48.0;
const PT_SOCKET: f32 = 12.0;

// Whether a lamp's light gets from `reach` along the ray to its start. Every object stands in its way,
// a lamp post or another lamp's housing too; only what holds this lamp does not.
fn pt_lamp_open(start: vec3<f32>, dir: vec3<f32>, tmin: f32, reach: f32, skip: u32) -> bool {
    let housing = reach - PT_HOUSING;
    if housing > tmin && !pt_visible(start, dir, tmin, housing, PT_MASK_ALL & ~skip) {
        return false;
    }
    let from_t = max(housing, tmin);
    let socket = reach - PT_SOCKET;
    return socket <= from_t || pt_visible(start, dir, from_t, socket, PT_MASK_LAMP & ~skip);
}
