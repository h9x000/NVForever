// SHADOW CONTRAST [design]: where no direct sun, moon or daylight arrives, the other light's range is drawn
// together round its own mean: the darkest places rise a little, the brightest sink. What is judged is the
// light of a cell of the cache (cache.wgsl `rest`), not the pixel's, so textures and small shade keep their
// contrast and no noise is raised. After cache.wgsl; before it comes `pt_shade`, one row for the scene.

// The scene's: the mean of the cells about the eye, however it looks, so that turning changes nothing.
struct PtShade {
    lift: f32,       // log2 of what all of it is times, so that the mean stays
    mean: f32,       // of the light, as the eye takes it (by its square root)
    frames: u32,     // since the place was entered
    raise: f32,      // of the stops the darkest rises: less where daylight falls in
    moving: u32,     // 1 while `raise` is on its way
}

// The sums of a frame: of the light's square roots, of those of what the contrast makes of it, of the cells of both,
// of how far each cell is a daylit one, and of all the cells.
const PT_SHADE_WORDS: u32 = 5u;
const PT_SHADE_UNIT: f32 = 256.0;

fn pt_shade_on() -> bool {
    return pt_frame.shade > 0.0 || pt_frame.shade_lift > 0.0;
}

// How dark a place with light of `level` is, 0 to 1: how much of the stops, and of the grey, it takes.
fn pt_shade_dark(level: f32) -> f32 {
    return pt_frame.shade_dark / max(pt_frame.shade_dark + level, 1e-6);
}

// How many times as bright light of `level` becomes in a place as `dark`.
fn pt_shade_times(level: f32, dark: f32, scene: PtShade) -> f32 {
    // Blackness itself does not become grey.
    let light = level + pt_frame.shade_foot * scene.mean;
    // `dark` is the place's, not the scene's: a bright hall next door makes no corner darker.
    return exp2(scene.lift - pt_frame.shade * log2(max(light, 1e-6)) + pt_frame.shade_lift * scene.raise * dark);
}
