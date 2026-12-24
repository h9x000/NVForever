//! The picture's look while path tracing acts and the visual preset is Default [design]
//! (tone_presets.rs `traced_static`): a film curve that holds the bright windows and the dark corners
//! of traced light. The game's own Colour grade rests meanwhile (sky.rs `graded`). A preset the player picked is
//! left as it is, and Toggle Visual Preset still shows the plain picture.

use crate::tone_presets::{AtmospherePreset, BloomPreset, ExposurePeriods, PresetCurve, SectionGrading, TonePreset};

/// The developer aid: a preset file (docs/design/tonemapping-presets.md) in the look's place.
const LOOK_AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_LOOK";

pub(crate) fn look() -> TonePreset {
    let Some(path) = crate::dev_aids::var(LOOK_AID) else { return own() };
    match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| TonePreset::from_toml(&text, "look")) {
        Ok(look) => look,
        Err(e) => {
            bevy::log::warn!("path tracing: {LOOK_AID}={path}: {e}");
            own()
        }
    }
}

fn own() -> TonePreset {
    TonePreset {
        description: Some("The look of path-traced light.".into()),
        curve: PresetCurve::AgX,
        exposure: 0.0,
        exposure_periods: ExposurePeriods { day: Some(-0.25), sunset: Some(0.3), night: Some(1.0), interior: Some(1.2) },
        post_saturation: 1.05,
        shadows: SectionGrading { saturation: 1.0, gamma: 0.96, ..Default::default() },
        bloom: BloomPreset { intensity: 0.8, halation: 0.1, ..Default::default() },
        atmosphere: AtmospherePreset { fog_density: 1.0, haze: 1.0, ..Default::default() },
        ..TonePreset::default_preset()
    }
}
