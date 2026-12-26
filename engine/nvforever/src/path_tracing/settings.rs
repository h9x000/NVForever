//! The row **Path tracing**, the run's choice of it, and what it switches off
//! (docs/design/path-tracing.md "What goes off") [design].
//!
//! - **The choice** ([`decide`]) is made once at the start, before the renderer: the command line's
//!   (`--graphics-only path-tracing`), then the INI's row, as the ray-traced rows (rt_settings.rs);
//!   the developer aid ([`AID`]) asks for it whatever they say.
//! - **What is fixed at the start** goes by [`at_start`] in main.rs: Physical lighting on;
//!   subsurface scattering, the ray-traced rows, the reflections on authored materials and the
//!   screen-space reflections off.
//! - **What is live** goes by [`effective`] where a [`Graphics`] field is read, by [`raster`] for
//!   the shadow switches kept elsewhere (the sun's, the flashlight's, photo mode's lamps) and by
//!   [`lamp_choice`] for the ALC shadows. All three ask [`super::on`] each time, so a refusal
//!   ([`refused`]) gives the player's own choices back in the same run.
//!
//! **Nothing here is written into [`Graphics`]** or the other rows' states: the INI is saved from
//! them, so the player's rows are as they were once path tracing is off again.

use crate::graphics::Graphics;
use crate::rt_settings::{answer, refused_note, refused_status, status_of, Answer, Feature, SWITCHES};
use bevy::prelude::*;
use nvf_play::settings::{add_setting, set_applies_at_start, set_disabled_status, set_note_now, GivenSwitches, Setting};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{OnceLock, PoisonError, RwLock};

/// The row's key (the known-crash rule refuses it too: nvf_settings_layout `known_crash::ROWS`).
pub(crate) const KEY: &str = nvf_play::settings_layout::known_crash::ROWS[4];
pub(crate) const LABEL: &str = "Path tracing";
pub(crate) const NOTE: &str = "On: all light is traced: soft shadows, bounces, reflections. The lighting rows it replaces are off meanwhile. Needs ray tracing and a fast GPU. Takes effect at the next start. Not in the original.";

/// The developer aid: `1` asks for path tracing whatever the row says (a build with the aids).
pub(crate) const AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING";

pub(crate) fn aid_asks() -> bool {
    crate::dev_aids::var(AID).is_some_and(|v| v.trim() == "1")
}

/// The developer aid: `name=number` pairs (`glow=3,sky=2`) in place of the tracer's own [design] numbers.
pub(crate) const TUNE_AID: &str = "NVF_PLAY_DEBUG_PATH_TRACING_TUNE";

/// The numbers in place of the tracer's own: the aid's, and what the window (window.rs) sets.
static GIVEN: RwLock<Option<Vec<(String, f32)>>> = RwLock::new(None);

fn given<R>(f: impl FnOnce(&[(String, f32)]) -> R) -> R {
    if let Some(given) = GIVEN.read().unwrap_or_else(PoisonError::into_inner).as_deref() {
        return f(given);
    }
    let mut given = GIVEN.write().unwrap_or_else(PoisonError::into_inner);
    f(given.get_or_insert_with(|| crate::dev_aids::var(TUNE_AID).map_or_else(Vec::new, |text| pairs(&text))))
}

/// The number `name`: the one given, else the chosen look's, else `own`. Ask it each time: it changes
/// while the game runs.
pub(crate) fn tuned(name: &str, own: f32) -> f32 {
    given(|g| number(g, name)).unwrap_or_else(|| laid(name, own))
}

fn number(list: &[(String, f32)], name: &str) -> Option<f32> {
    list.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
}

/// The chosen look's numbers (looks.rs), under the given ones.
static LAID: RwLock<Vec<(String, f32)>> = RwLock::new(Vec::new());

/// The chosen look's number `name`, else `own`.
pub(super) fn laid(name: &str, own: f32) -> f32 {
    number(&LAID.read().unwrap_or_else(PoisonError::into_inner), name).unwrap_or(own)
}

/// Put another look's numbers under the given ones.
pub(super) fn lay(numbers: Vec<(String, f32)>) {
    *LAID.write().unwrap_or_else(PoisonError::into_inner) = numbers;
    VERSION.fetch_add(1, Ordering::Relaxed);
    super::steps::tell();
}

/// The chosen look's numbers with the given ones over them, as [`pairs`].
pub(super) fn merged() -> Vec<(String, f32)> {
    let mut all = LAID.read().unwrap_or_else(PoisonError::into_inner).clone();
    given(|g| {
        all.retain(|(name, _)| number(g, name).is_none());
        all.extend_from_slice(g);
    });
    all
}

/// How far the game's Colour grade may work on the picture, 0 to 1: not at all while path tracing acts, but for a
/// look that asks for it.
pub(crate) fn game_grade() -> f32 {
    if super::on() { tuned("grade", 0.0).clamp(0.0, 1.0) } else { 1.0 }
}

/// All numbers given, as [`TUNE_AID`] takes them.
pub(super) fn given_line() -> String {
    given(line_of)
}

pub(super) fn line_of(numbers: &[(String, f32)]) -> String {
    numbers.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(",")
}

/// Goes up with each [`give`]: a mean over frames begins anew.
static VERSION: AtomicU32 = AtomicU32::new(0);

pub(super) fn version() -> u32 {
    VERSION.load(Ordering::Relaxed)
}

/// Give `name` another number, or its own again.
pub(super) fn give(name: &str, value: Option<f32>) {
    given(|_| ());
    if let Some(given) = GIVEN.write().unwrap_or_else(PoisonError::into_inner).as_mut() {
        given.retain(|(n, _)| n != name);
        given.extend(value.map(|v| (name.to_string(), v)));
    }
    VERSION.fetch_add(1, Ordering::Relaxed);
    // The picture's and the air's numbers leave the light on the surfaces as it is.
    if !name.starts_with(super::look::PREFIX) && !name.starts_with("air-") {
        super::steps::tell();
    }
}

pub(super) fn pairs(text: &str) -> Vec<(String, f32)> {
    text.split(',').filter_map(|p| p.split_once('=')).filter_map(|(n, v)| Some((n.trim().to_string(), v.trim().parse().ok().filter(|v: &f32| v.is_finite() && (*v >= 0.0 || n.trim().starts_with(super::look::PREFIX)))?))).collect()
}

/// The run's choice by the row: the command line's value (`g`), then the INI's stored one, by the
/// settings' own precedence (`rt_settings::decide`). `given`: the switches a `--play` run was given
/// (`None`: no settings page, the INI is not read).
pub(crate) fn decide(g: &Graphics, given: Option<&GivenSwitches>) -> bool {
    decide_of(g.path_tracing, given, || crate::settings::stored_at_start(KEY))
}

fn decide_of(line: bool, given: Option<&GivenSwitches>, stored: impl FnOnce() -> Option<String>) -> bool {
    let Some(given) = given else { return line };
    nvf_play::settings::switch_after_ini(line, stored().and_then(|v| nvf_play::settings::parse_switch(&v)), given, SWITCHES)
}

/// A choice fixed at the start (main.rs): the row's, or `traced` where the run asked for path
/// tracing. It goes by [`super::asked`]: the device's refusal comes after these are fixed, so they
/// stay for the run.
pub(crate) fn at_start<T>(row: T, traced: T) -> T {
    at_start_of(super::asked(), row, traced)
}

fn at_start_of<T>(asked: bool, row: T, traced: T) -> T {
    if asked { traced } else { row }
}

/// What the renderer uses for the rows in `g` now: `g` itself but for what path tracing replaces
/// while it acts. Read it wherever a field of [`effective_of`]'s list decides what is drawn.
pub(crate) fn effective(g: &Graphics) -> Graphics {
    effective_of(g, super::on())
}

/// [`effective`] with path tracing acting or not (`on`). The start-time rows stand in the list for
/// the log's words; main.rs fixes them ([`at_start`]).
fn effective_of(g: &Graphics, on: bool) -> Graphics {
    if !on {
        // Its own row on while it does not act (until the next start, or refused): not named.
        return Graphics { path_tracing: false, ..*g };
    }
    Graphics {
        path_tracing: true,
        // Live.
        ambient_occlusion: false,
        ssgi: false,
        light_shafts: false,
        cloud_shadows: false,
        terrain_shadows: false,
        volumetric_light: false,
        water_mirror: false,
        // At the start.
        physical_pbr: true,
        subsurface_scattering: false,
        authored_reflections: false,
        scene_reflections: false,
        screen_space_reflections: false,
        rt_bounce_light: false,
        rt_bounce_outdoors: false,
        rt_lamp_shadows: false,
        ..*g
    }
}

/// A switch of raster shadow maps kept outside [`Graphics`], as it acts now: off while path tracing
/// traces the shadows.
pub(crate) fn raster(on: bool) -> bool {
    on && !super::on()
}

/// The ALC shadows row's choice as it acts now: Off (0) while path tracing acts.
pub(crate) fn lamp_choice(choice: usize) -> usize {
    if super::on() { 0 } else { choice }
}

/// Why the device refused path tracing in this run ([`refused`]).
static REASON: OnceLock<String> = OnceLock::new();

/// The device cannot trace paths (scene.rs, once, as the renderer is made; trace.rs, where a kernel is not
/// made), with why in a few plain words (`this GPU has no ray queries`): said in the log and on the row, and the live switch-offs
/// are lifted ([`super::refuse`]). What the start fixed ([`at_start`]) stays for this run.
pub(crate) fn refused(reason: String) {
    if !super::kept() {
        return;
    }
    warn!("path tracing: refused: {reason}. The rows' own lighting draws instead; Physical lighting stays on and the reflections on authored materials stay off until the next start");
    let _ = REASON.set(reason);
    super::refuse();
}

/// The row's device answer: what was heard at the start for every ray-traced row (no ray queries,
/// the known-crash rule: rt_settings.rs `hear_at_start`), else [`refused`]'s.
fn answer_of(heard: Answer, refused: bool) -> Answer {
    match heard {
        Answer::Unknown | Answer::Admitted if refused => Answer::Short,
        _ => heard,
    }
}

fn answer_now() -> Answer {
    answer_of(answer(Feature::Paths), REASON.get().is_some())
}

/// The note of the row while it is on and the device refused it: the rows it greys follow its
/// stored value (nvf_settings_layout `NEEDS_CHOICE`), so it says how to get them back.
pub(crate) const REFUSED_NOTE: &str = "{why}, so this does nothing. Turn it off to change the rows it greys; it cannot be turned on again.";

/// The row's note now, in place of its own: the known-crash rule's as on the other ray-traced rows,
/// [`REFUSED_NOTE`] while on and refused (with [`refused`]'s reason where it fits the notes'
/// budget), else none.
fn note_of(answer: Answer, reason: Option<&str>, on: bool) -> Option<String> {
    if answer == Answer::KnownCrash {
        return refused_note(answer, on);
    }
    let words = status_of(answer).filter(|_| on)?;
    let note = |why: &str| fnv_util::words::trf(REFUSED_NOTE, &[("why", &why)]);
    reason
        .filter(|_| answer == Answer::Short)
        .map(note)
        .filter(|n| nvf_play::settings::note_over_budget(n).is_none())
        .or_else(|| Some(note(fnv_util::words::tr(words))))
}

fn row_on(w: &World) -> bool {
    w.get_resource::<Graphics>().is_some_and(|g| g.path_tracing)
}

/// Whether the row Sun shafts is greyed for path tracing (settings.rs, whose own rule on that row
/// stands before the shared ones), with the shared rule's words.
pub(crate) fn greys_shafts(w: &World) -> Option<&'static str> {
    row_on(w).then_some(nvf_play::settings_layout::NOT_WITH_PATH_TRACING)
}

/// The Anti-aliasing row's note while path tracing acts: of its choices only multisampling is
/// replaced, so the row stays live.
pub(crate) const AA_NOTE: &str = "Path tracing takes one sample a pixel, so the MSAA choices do nothing while it is on. FXAA, SMAA and TAA work.";

/// The row, in the Graphics group (settings.rs), and its words while the device refused it.
pub(crate) fn add_row(app: &mut App, group: &'static str) {
    add_setting(
        app,
        Setting {
            key: KEY,
            group,
            label: LABEL,
            note: NOTE,
            switches: SWITCHES,
            get: |w| w.resource::<Graphics>().path_tracing,
            set: |w, on| w.resource_mut::<Graphics>().path_tracing = on,
            slider: None,
        },
    );
    set_applies_at_start(app, KEY);
    set_disabled_status(app, KEY, |w| refused_status(answer_now(), row_on(w)));
    set_note_now(app, KEY, |w| note_of(answer_now(), REASON.get().map(String::as_str), row_on(w)));
    set_note_now(app, "anti-aliasing", |_| super::on().then(|| fnv_util::words::tr(AA_NOTE).to_string()));
}

/// The start's line: on, and what the player had on that rests meanwhile (`off`).
fn line(off: &[String]) -> String {
    let off = if off.is_empty() { "nothing that was on".to_string() } else { off.join(", ") };
    format!("path tracing: on (Physical lighting with it); switched off while it acts: {off}")
}

/// What `g` names in the log (`Graphics::describe`) that [`effective_of`] takes away.
fn taken_away(g: &Graphics) -> Vec<String> {
    let kept = effective_of(g, true).describe();
    let kept: Vec<&str> = kept.split(", ").collect();
    // "no ..." is a row off, not an effect; a player's own path tracing row is not taken away.
    g.describe().split(", ").filter(|n| !kept.contains(n) && !n.starts_with("no ") && !n.starts_with("vanilla")).map(str::to_string).collect()
}

/// Whether the rows' readers must look again: path tracing was `was` and is `on` now. The first
/// look counts as a change only where it is refused already.
fn turned(was: Option<bool>, on: bool) -> bool {
    was.unwrap_or(true) != on
}

/// Say the start's line once the rows are read, and when it stops or starts to act mark [`Graphics`] changed (its
/// values untouched), so what follows it by change detection reads [`effective`] again; and have the sky
/// set a room's fog and clear colour again (lights.rs `indoor_air`), as it must when a number of theirs moves.
fn follow(
    graphics: Option<ResMut<Graphics>>,
    sky: Option<ResMut<crate::sky::SkyState>>,
    lamps: Option<Res<crate::light_shadows::LightShadows>>,
    msaa: Option<Res<crate::graphics::MsaaSetting>>,
    mut was: Local<Option<bool>>,
    mut air: Local<Option<([f32; 3], f32)>>,
) {
    let Some(mut graphics) = graphics else { return };
    let on = super::on();
    // Any fog that is not violet tells all the numbers, in a room with a tint.
    let grade = fnv_world::imagespace::Cinematic { tint: [0.5, 0.2, 0.1], tint_amount: 0.5, ..Default::default() };
    let now = (super::lights::indoor_air([0.1, 0.3, 0.2], Some(&grade)), super::fog::room_share());
    let other = air.replace(now).is_some_and(|before| before != now);
    if turned(*was, on) {
        graphics.set_changed();
        if let Some(mut sky) = sky {
            sky.refresh();
        }
    } else if other {
        if let Some(mut sky) = sky {
            sky.refresh();
        }
    } else if on && was.is_none() {
        let mut off = taken_away(&graphics);
        let others = [
            (graphics.water_mirror, "mirrored water"),
            (graphics.authored_reflections, "reflections on authored materials"),
            (sky.is_some_and(|s| s.shadows), "sun shadow maps"),
            (lamps.is_some_and(|l| l.choice != 0), "ALC shadows"),
            (graphics.screen_aa == crate::graphics::ScreenAa::Off && msaa.is_some_and(|m| m.0 != Msaa::Off), "multisampling"),
        ];
        off.extend(others.iter().filter(|(on, _)| *on).map(|(_, n)| (*n).to_string()));
        info!("{}", line(&off));
    }
    *was = Some(on);
}

/// Only where the run asked for path tracing (`PathTracingPlugin`).
pub(super) fn build(app: &mut App) {
    app.add_systems(PreUpdate, follow);
}

#[cfg(test)]
mod tests;
