//! The picture's look while path tracing acts and the visual preset is Default [design]
//! (tone_presets.rs `traced_static`): a film curve that holds the bright windows and the dark corners
//! of traced light. The game's own Colour grade rests meanwhile (sky.rs `graded`). A preset the player
//! picked is left as it is, and Toggle Visual Preset still shows the plain picture.

use super::settings::tuned;
use crate::preset_editor::draft::field_mut;
use crate::tone_presets::{AtmosphereOverride, AtmospherePreset, BloomPreset, ExposurePeriods, LightingPreset, LightingSlot, PresetCurve, SectionGrading, TonePreset};

/// The developer aid: a preset file (docs/design/tonemapping-presets.md) in the look's place.
const LOOK_AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_LOOK";

/// The picture's look of the look that acts (looks.rs).
pub(super) fn look() -> TonePreset {
    let mut look = neutral();
    super::looks::paint(&mut look);
    look
}

/// The design's own.
pub(crate) fn neutral() -> TonePreset {
    let Some(path) = crate::dev_aids::var(LOOK_AID) else { return own() };
    match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| TonePreset::from_toml(&text, "look")) {
        Ok(look) => look,
        Err(e) => {
            bevy::log::warn!("path tracing: {LOOK_AID}={path}: {e}");
            own()
        }
    }
}

/// How bright the sky is at night to the eye [design]: nearly black, as over a desert far from any town.
/// What it sheds on the ground is lights.rs's own number.
pub(super) const NIGHT_DOME: f32 = 0.08;
/// Its name in the window's table, after [`PREFIX`].
pub(super) const DOME: &str = "night-dome";

/// Before the look's numbers in the window's table: `look-contrast` is the preset's `contrast`.
pub(super) const PREFIX: &str = "look-";
/// The numbers of the look the window has, by their key in a preset file. `exposure` counts on top of the
/// look's own of the hour.
pub(super) const KEYS: [&str; 9] = ["exposure", "contrast", "grade.shadows.gamma", "highlights", "post_saturation", "temperature", "bloom.intensity", "bloom.halation", "post.vignette"];

/// Round sunrise and sunset, at the whole of the red (lights.rs `sunset`): stops darker, since the film curve
/// pales a bright red, and more colour in the picture [design, by eye].
const EVENING_DARKER: f32 = 1.0;
const EVENING_COLOUR: f32 = 0.12;

/// How the evening changes the picture's exposure, in stops, and its colour: not at all by day or night, in a
/// room, or unless path tracing acts.
pub(crate) fn evening(interior: bool, degrees: f32) -> (f32, f32) {
    if interior || !super::on() {
        return (0.0, 0.0);
    }
    let share = super::lights::dusk_share(degrees);
    (-EVENING_DARKER * share, EVENING_COLOUR * share)
}

/// The look with the numbers given (settings.rs `tuned`).
pub(super) fn given() -> TonePreset {
    let mut look = look();
    for key in KEYS {
        let Some((value, (least, most))) = field_mut(&mut look, key) else { continue };
        *value = tuned(&format!("{PREFIX}{key}"), *value).clamp(least, most);
    }
    let more = look.exposure;
    let by = &mut look.exposure_periods;
    for period in [&mut by.day, &mut by.sunset, &mut by.night, &mut by.interior].into_iter().flatten() {
        *period += more;
    }
    let dome = &mut look.lighting.night.sky;
    *dome = tuned(&format!("{PREFIX}{DOME}"), *dome).clamp(0.0, 4.0);
    look
}

/// The interior's exposure, in stops, keeps rooms moody at every hour; at -0.6 about a fifth of the General Store
/// at night lies below 8 of 255 [measured].
fn own() -> TonePreset {
    TonePreset {
        // Its own: a file may not take the name Default.
        name: "Path tracing".into(),
        description: Some("The look of path-traced light.".into()),
        curve: PresetCurve::AgX,
        exposure: 0.0,
        exposure_periods: ExposurePeriods { day: Some(-0.25), sunset: Some(0.4), night: Some(0.1), interior: Some(-0.4) },
        // AgX pales what is lit well; more dyes rooms and the Strip yellow. No contrast on top: 1.03 already
        // sinks a dark corner to black.
        post_saturation: 1.1,
        // Above 1 opens the shadows: no part of the picture is to sink to black.
        shadows: SectionGrading { gamma: 1.2, ..Default::default() },
        bloom: BloomPreset { intensity: 1.4, halation: 0.15, ..Default::default() },
        // The game's night sky is violet; a camera sees it nearly black and grey.
        atmosphere: AtmospherePreset { night: AtmosphereOverride { sky_saturation: Some(0.4), ..AtmosphereOverride::NONE }, ..Default::default() },
        lighting: LightingPreset { night: LightingSlot { sky: NIGHT_DOME, ..Default::default() }, ..Default::default() },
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
    fn the_evening_is_darker_and_redder_only_outdoors_with_path_tracing() {
        assert_eq!(evening(false, 3.0), (0.0, 0.0));
        test_as(false, || {
            for (interior, height) in [(true, 3.0), (false, 40.0), (false, -20.0)] {
                let (stops, colour) = evening(interior, height);
                assert!(stops.abs() + colour.abs() < 1e-6, "{interior} {height}");
            }
            let (stops, colour) = evening(false, 3.0);
            assert!(stops < -0.5 && colour > 0.05);
            let look = TonePreset::default_preset();
            assert!(look.grading_at(false, 3.0).global.exposure < look.grading_at(false, 40.0).global.exposure);
            assert!(look.grading_at(false, 3.0).global.post_saturation > look.grading_at(false, 40.0).global.post_saturation);
        });
    }

    #[test]
    fn the_look_opens_the_shadows() {
        assert!(own().shadows.gamma > 1.0 && own().contrast <= 1.0);
    }

    #[test]
    fn the_night_sky_is_seen_dark_and_the_day_s_as_it_is() {
        let at = |height| own().lighting.resolve(false, height).sky;
        assert_eq!((at(-40.0), at(40.0)), (NIGHT_DOME, 1.0));
        let presets = TonePresets::default();
        assert!(presets.traced_ref().is_none(), "off: the picture's own");
        test_as(false, || assert_eq!(presets.traced_ref().map(|l| l.lighting.night.sky), Some(NIGHT_DOME)));
    }

    #[test]
    fn the_look_is_a_preset_a_file_can_hold() {
        let again = TonePreset::from_toml(&own().to_toml(), "look").unwrap();
        assert_eq!((again.curve, again.exposure_periods, again.bloom), (own().curve, own().exposure_periods, own().bloom));
    }
}
