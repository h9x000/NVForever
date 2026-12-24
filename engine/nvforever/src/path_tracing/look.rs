//! The picture's look while path tracing acts and the visual preset is Default [design]
//! (tone_presets.rs `traced_static`): a film curve that holds the bright windows and the dark corners
//! of traced light. The game's own Colour grade rests meanwhile (sky.rs `graded`). A preset the player
//! picked is left as it is, and Toggle Visual Preset still shows the plain picture.

use crate::tone_presets::{AtmosphereOverride, AtmospherePreset, BloomPreset, ExposurePeriods, PresetCurve, SectionGrading, TonePreset};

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
        // Its own: a file may not take the name Default.
        name: "Path tracing".into(),
        description: Some("The look of path-traced light.".into()),
        curve: PresetCurve::AgX,
        exposure: 0.0,
        exposure_periods: ExposurePeriods { day: Some(-0.25), sunset: Some(0.4), night: Some(0.1), interior: Some(-0.2) },
        post_saturation: 1.0,
        // Above 1 opens the shadows: no part of the picture is to sink to black.
        shadows: SectionGrading { gamma: 1.2, ..Default::default() },
        bloom: BloomPreset { intensity: 1.4, halation: 0.15, ..Default::default() },
        // The game's night sky is violet; a camera sees it nearly black and grey.
        atmosphere: AtmospherePreset { night: AtmosphereOverride { sky_saturation: Some(0.4), ..AtmosphereOverride::NONE }, ..Default::default() },
        ..TonePreset::default_preset()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_tracing::test_as;
    use crate::tone_presets::TonePresets;

    #[test]
    fn default_is_the_traced_look_only_while_path_tracing_acts() {
        let presets = TonePresets::default();
        assert_eq!(presets.effective_preset(), TonePreset::default_preset());
        test_as(false, || assert_eq!(presets.effective_preset(), own()));
        test_as(true, || assert_eq!(presets.effective_preset(), TonePreset::default_preset(), "refused: the raster picture's"));
    }

    #[test]
    fn the_look_opens_the_shadows() {
        assert!(own().shadows.gamma > 1.0 && own().contrast <= 1.0);
    }

    #[test]
    fn the_look_is_a_preset_a_file_can_hold() {
        let again = TonePreset::from_toml(&own().to_toml(), "look").unwrap();
        assert_eq!((again.curve, again.exposure_periods, again.bloom), (own().curve, own().exposure_periods, own().bloom));
    }
}
