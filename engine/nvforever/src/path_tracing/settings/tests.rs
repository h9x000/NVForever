use super::*;
use crate::graphics::Preset;
use crate::path_tracing::test_as;

fn given(names: &[&str], win: bool) -> GivenSwitches {
    GivenSwitches { given: names.iter().map(|n| (*n).to_string()).collect(), win }
}

/// Every row path tracing replaces, on.
fn everything() -> Graphics {
    let mut g = Graphics::only(&crate::graphics::KEYS.map(String::from)).expect("keys");
    g.path_tracing = false;
    g
}

/// The command line's alone without a settings page; else the INI's stored row, but in a test run
/// (`win`) that was given `--graphics-only` the command line's: the ray-traced rows' precedence.
#[test]
fn the_choice_is_the_command_lines_then_the_inis() {
    let stored = |v: &str| Some(v.to_string());
    for line in [false, true] {
        assert_eq!(decide_of(line, None, || panic!("no page: the INI is not read")), line);
        assert_eq!(decide_of(line, Some(&given(&[], false)), || None), line, "nothing stored");
        assert_eq!(decide_of(line, Some(&given(&[], false)), || stored("nonsense")), line);
        assert!(decide_of(line, Some(&given(&[], false)), || stored("1")));
        assert!(!decide_of(line, Some(&given(&[], false)), || stored("0")));
        assert!(decide_of(line, Some(&given(&["--graphics-only"], false)), || stored("on")), "a player's run: the INI");
        assert_eq!(decide_of(line, Some(&given(&["--graphics-only"], true)), || stored("1")), line, "a test run keeps its switch");
        assert_eq!(decide_of(line, Some(&given(&["--graphics-only"], true)), || stored("0")), line);
    }
    let named = Graphics::only(&[KEY.to_string()]).expect("the key");
    assert!(named.path_tracing && decide(&named, None) && named.describe().contains("path tracing"));
}

#[test]
fn every_preset_keeps_it_off() {
    for p in [Preset::Vanilla, Preset::Enhanced] {
        assert!(!Graphics::preset(p).path_tracing && !decide(&Graphics::preset(p), None), "{p:?}");
    }
}

/// Off, or not asked in this run, nothing changes: the rows, the start's choices, the switches.
#[test]
fn off_changes_nothing() {
    for g in [Graphics::preset(Preset::Vanilla), Graphics::preset(Preset::Enhanced), everything()] {
        assert_eq!(effective(&g), g);
        assert_eq!(effective_of(&g, false), g);
    }
    assert_eq!((at_start(1, 2), at_start(false, true)), (1, false));
    assert_eq!([raster(true), raster(false)], [true, false]);
    assert_eq!([0, 1, 2].map(lamp_choice), [0, 1, 2]);
    // The row turned on in a run without it: at the next start.
    let on = Graphics { path_tracing: true, ..everything() };
    assert_eq!(effective(&on), everything());
}

/// On: each row of the list off (Physical lighting on), every other row as the player has it.
#[test]
fn on_replaces_the_list_and_nothing_else() {
    let g = everything();
    let e = effective_of(&g, true);
    assert!(e.path_tracing && e.physical_pbr);
    assert!(![e.ambient_occlusion, e.ssgi, e.light_shafts, e.cloud_shadows, e.terrain_shadows, e.volumetric_light, e.water_mirror].contains(&true));
    assert!(![e.subsurface_scattering, e.screen_space_reflections, e.rt_bounce_light, e.rt_bounce_outdoors, e.rt_lamp_shadows].contains(&true));
    assert_eq!(e.reflections(), crate::graphics::Reflections::Off);
    // Put back, it is the player's again: nothing else differs.
    let back = Graphics {
        path_tracing: false,
        ambient_occlusion: g.ambient_occlusion,
        ssgi: g.ssgi,
        light_shafts: g.light_shafts,
        cloud_shadows: g.cloud_shadows,
        terrain_shadows: g.terrain_shadows,
        volumetric_light: g.volumetric_light,
        water_mirror: g.water_mirror,
        physical_pbr: g.physical_pbr,
        subsurface_scattering: g.subsurface_scattering,
        authored_reflections: g.authored_reflections,
        scene_reflections: g.scene_reflections,
        screen_space_reflections: g.screen_space_reflections,
        rt_bounce_light: g.rt_bounce_light,
        rt_bounce_outdoors: g.rt_bounce_outdoors,
        rt_lamp_shadows: g.rt_lamp_shadows,
        ..e
    };
    assert_eq!(back, g);
    assert_eq!(effective_of(&e, true), e, "applied twice, the same");
}

/// The device's refusal lifts what is live and leaves what the start fixed.
#[test]
fn a_refusal_lifts_the_live_group_alone() {
    let g = Graphics { path_tracing: true, ..everything() };
    test_as(false, || {
        assert!(!effective(&g).ambient_occlusion && !raster(true) && lamp_choice(2) == 0);
        assert!(at_start(false, true));
    });
    test_as(true, || {
        assert_eq!(effective(&g), everything());
        assert!(raster(true) && lamp_choice(2) == 2);
        assert!(at_start(false, true), "fixed before the device was known");
    });
    // What follows Graphics by change detection is told once, whenever the refusal came.
    assert!(!turned(None, true) && !turned(Some(true), true));
    assert!(turned(Some(true), false) && turned(None, false) && !turned(Some(false), false));
    assert!(turned(Some(false), true), "switched on again");
}

/// The rows are marked changed at the refusal and not written.
#[test]
fn the_refusal_wakes_the_rows_readers() {
    let mut world = World::new();
    let g = everything();
    world.insert_resource(g);
    world.insert_resource(crate::sky::SkyState::default());
    let follow = world.register_system(follow);
    let changed = |world: &mut World| {
        world.clear_trackers();
        world.run_system(follow).unwrap();
        let changed = world.is_resource_changed::<Graphics>();
        // The sky sets a room's fog and clear colour again, which are others while it acts.
        assert_eq!(world.is_resource_changed::<crate::sky::SkyState>(), changed);
        changed
    };
    test_as(false, || {
        assert!(!changed(&mut world));
        assert!(!changed(&mut world));
    });
    test_as(true, || {
        assert!(changed(&mut world), "refused");
        assert!(!changed(&mut world), "once");
    });
    assert_eq!(*world.resource::<Graphics>(), g);
}

/// The row greys only while off and refused, and says why while on, within the notes' budget.
#[test]
fn a_refused_row_says_why() {
    assert_eq!(answer_of(Answer::Unknown, false), Answer::Unknown);
    assert_eq!(answer_of(Answer::Unknown, true), Answer::Short);
    assert_eq!(answer_of(Answer::NoRayTracing, true), Answer::NoRayTracing, "the plainer answer wins");
    assert_eq!(answer_of(Answer::KnownCrash, true), Answer::KnownCrash);
    let on = |a, why| note_of(a, why, true).expect("a note");
    assert!(on(Answer::NoRayTracing, Some("no ray queries")).starts_with("No ray tracing on this GPU, so this does nothing."));
    assert!(on(Answer::Short, Some("Too few bindings on this GPU")).starts_with("Too few bindings on this GPU, so this does nothing."));
    let long = "x".repeat(200);
    assert!(on(Answer::Short, Some(&long)).starts_with("Not supported on this GPU, so"), "a reason too long for the note is in the log alone");
    assert!(on(Answer::KnownCrash, None).contains(crate::rtgi_volume::KNOWN_CRASH_KEY));
    for a in [Answer::NoRayTracing, Answer::Short, Answer::KnownCrash] {
        assert_eq!(nvf_play::settings::note_over_budget(&on(a, None)), None);
    }
    assert_eq!(note_of(Answer::Short, Some("why"), false), None, "off: its own note, greyed");
    assert_eq!(note_of(Answer::Unknown, None, true), None);
}

#[test]
fn the_row_registers_with_its_note() {
    let _held = crate::rt_settings::tests::ANSWERS_HELD.lock().unwrap_or_else(|e| e.into_inner());
    let mut app = App::new();
    app.insert_resource(Graphics::preset(Preset::Vanilla));
    add_row(&mut app, "Graphics");
    let s = app.world().resource::<nvf_play::settings::Settings>();
    let i = s.index(KEY).expect("the row");
    let row = s.list()[i];
    assert_eq!((KEY, row.label, row.note, row.switches), ("path-tracing", LABEL, NOTE, SWITCHES));
    for note in [NOTE, AA_NOTE] {
        assert_eq!(nvf_play::settings::note_over_budget(note), None, "{note}");
    }
    assert!(s.applies_at_start(KEY));
    let status = |app: &App| app.world().resource::<nvf_play::settings::Settings>().disabled_status(app.world(), i);
    assert_eq!(status(&app), None, "live before an answer");
    crate::rt_settings::heard(Feature::Paths, Answer::NoRayTracing);
    let refused = status(&app);
    assert_eq!(nvf_play::settings::flip(app.world_mut(), i), None, "greyed: not turned on");
    app.world_mut().resource_mut::<Graphics>().path_tracing = true;
    let on = status(&app);
    crate::rt_settings::heard(Feature::Paths, Answer::Unknown);
    assert_eq!((refused, on), (Some("No ray tracing on this GPU"), None), "on, it can be turned off");
}

/// The start's line names what the player had on and loses, not what stays.
#[test]
fn the_starts_line_names_what_went_off() {
    let off = taken_away(&everything());
    for name in ["ambient occlusion", "sun shafts", "cloud shadows", "terrain shadows", "volumetric light", "subsurface scattering", "screen-space global illumination", "ray-traced bounce light", "scene reflections"] {
        assert!(off.iter().any(|n| n == name), "{name}: {off:?}");
    }
    for name in ["bloom", "light glow", "volumetric clouds", "physical PBR lighting", "path tracing", "heat haze"] {
        assert!(!off.iter().any(|n| n == name), "{name}: {off:?}");
    }
    assert!(taken_away(&Graphics::preset(Preset::Vanilla)).is_empty());
    assert!(line(&[]).starts_with("path tracing: on") && line(&off).contains("switched off while it acts: ambient occlusion"));
}

/// Each row the renderer reads through this module is greyed by the shared rules, and the shared
/// rules grey no row that stays.
#[test]
fn the_greyed_rows_are_the_replaced_ones() {
    let greyed: Vec<&str> = nvf_play::settings_layout::NEEDS_CHOICE.iter().filter(|(_, parent, ..)| *parent == KEY).map(|(row, ..)| *row).collect();
    let mut g = everything();
    let mut e = effective_of(&g, true);
    for key in crate::graphics::KEYS {
        let (Some(was), Some(is)) = (g.switch(key).map(|b| *b), e.switch(key).map(|b| *b)) else { continue };
        if key != KEY && was != is {
            assert!(greyed.contains(&key), "{key} is replaced but not greyed");
        }
    }
    for key in ["water-mirror", "authored-reflections", "physical-pbr", "sun-shadows", "light-shadows", "flashlight-shadows"] {
        assert!(greyed.contains(&key), "{key}");
    }
    for key in ["shadow-resolution", "volumetric-clouds", "bloom", "glow", "eye-adaptation", "tonemap-preset", "water-reflections", "authored-materials", "upscaler", "anti-aliasing"] {
        assert!(!greyed.contains(&key), "{key} stays");
    }
}

/// No reader of a replaced field looks at the row itself: a new one must go by [`effective`]. The
/// files that hold the rows (graphics.rs, settings.rs, the features' own rows) are not among them.
#[test]
fn the_readers_go_by_effective() {
    for (name, text) in [
        ("cloud_shadows.rs", include_str!("../../cloud_shadows.rs")),
        ("cloud_archetypes.rs", include_str!("../../cloud_archetypes.rs")),
        ("terrain_shadows.rs", include_str!("../../terrain_shadows.rs")),
        ("medium_air_demand.rs", include_str!("../../medium_air_demand.rs")),
        ("reflection.rs", include_str!("../../reflection.rs")),
    ] {
        let code = text.split("mod tests").next().unwrap_or(text);
        for field in ["g.cloud_shadows", "g.terrain_shadows", "g.volumetric_light)", "g.water_mirror"] {
            assert!(!code.contains(field), "{name}: {field} read past path_tracing::settings::effective");
        }
        assert!(code.contains("path_tracing::settings::effective("), "{name}");
    }
    for (name, text) in [
        ("light_shadows.rs", include_str!("../../light_shadows.rs")),
        ("light_shadow_detail.rs", include_str!("../../light_shadow_detail.rs")),
        ("light_shadow_casters.rs", include_str!("../../light_shadow_casters.rs")),
    ] {
        assert!(!text.contains(&["settings", ".choice"].concat()), "{name}: LightShadows::drawn");
    }
}

#[test]
fn the_aids_numbers_are_pairs_and_the_rest_is_dropped() {
    let one = |n: &str, v: f32| (n.to_string(), v);
    assert_eq!(pairs("glow=3, sky = 2.5"), [one("glow", 3.0), one("sky", 2.5)]);
    assert_eq!(pairs("glow=x,sky,lamp=-1,bounce=inf,=,ambient=0"), [one("ambient", 0.0)]);
    assert!(pairs("").is_empty());
    assert_eq!(tuned("no such name", 1.5), 1.5);
}
