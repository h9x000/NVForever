//! The window's tab **Scene** [design]: one's own looks, another hour and weather, a picture with a title,
//! and what the passes cost the GPU. All of it asks what the engine has: the sky's previews (sky.rs
//! `set_preview_hour`, sky_try_weather.rs), the Screenshot key's folder and the GPU times of the frame
//! split (perf_overlay/split.rs). The hour and the weather are the sky's alone: the game's clock, its
//! scripts and its saves know nothing of them.

use super::super::{on, reconstructing};
use super::{info, warn, Ask, Rows, Tone, Window, MINE, WHO};
use crate::perf_overlay::readings::GPU_STALE_SECS;
use crate::perf_overlay::split::SplitClock;
use crate::sky::SkyState;
use bevy::diagnostic::DiagnosticsStore;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::render::view::screenshot::Screenshot;
use bevy_egui::egui;
use nvf_play::free_cam::MenusHidden;
use std::path::PathBuf;

/// The slider's end, as the visual preset editor's: 24:00 is 0:00.
const LAST_HOUR: f32 = 23.95;
const GAMES: &str = "As the game has it";

#[derive(Default)]
pub(super) struct Scene {
    /// The hour in the sky is this window's.
    pub(super) hour: bool,
    seen: Seen,
    /// A picture without the HUD.
    bare: bool,
    picture: Option<Picture>,
    cost: bool,
    /// Milliseconds by the pass's name.
    costs: Vec<(&'static str, f64)>,
}

/// The sky as the tab shows it.
#[derive(Default)]
struct Seen {
    outdoors: bool,
    hour: f32,
    weathers: Vec<String>,
    /// The one tried, by its place in the list.
    tried: Option<usize>,
}

/// A picture under way.
struct Picture {
    frame: u8,
    file: PathBuf,
    title: String,
    /// Whether the HUD was hidden before.
    hidden: bool,
}

impl Scene {
    pub(super) fn taking(&self) -> bool {
        self.picture.is_some()
    }

    pub(super) fn title(&self) -> Option<&str> {
        self.picture.as_ref().map(|p| p.title.as_str())
    }

    pub(super) fn cost_line(&self) -> Option<String> {
        if !self.cost {
            return None;
        }
        if self.costs.is_empty() {
            return Some("GPU: no times yet".into());
        }
        let passes: Vec<String> = self.costs.iter().map(|(name, ms)| format!("{name} {ms:.1}")).collect();
        Some(format!("GPU: {:.1} ms ({})", self.costs.iter().map(|(_, ms)| ms).sum::<f64>(), passes.join(", ")))
    }
}

/// What the tab's asks need of the world.
#[derive(SystemParam)]
pub(super) struct Around<'w> {
    sky: Option<ResMut<'w, SkyState>>,
    world: Option<Res<'w, nvf_play::PlayWorld>>,
    at: Option<Res<'w, nvf_play::Location>>,
}

impl Around<'_> {
    pub(super) fn answer(&mut self, ask: Ask, window: &mut Window) {
        match ask {
            Ask::Hour(hour) => {
                let Some(sky) = self.sky.as_deref_mut() else { return };
                let known = window.scene.hour;
                window.scene.hour = match hour {
                    Some(hour) => sky.set_preview_hour(hour.clamp(0.0, LAST_HOUR)),
                    None => {
                        sky.clear_preview_hour();
                        false
                    }
                };
                if known != window.scene.hour {
                    info!("{WHO}: the sky's hour {}", if window.scene.hour { "is held" } else { "is the game's" });
                }
            }
            Ask::Weather(name) => {
                let Some(sky) = self.sky.as_deref_mut() else { return };
                let found = name.as_ref().and_then(|name| sky.listed_weathers().into_iter().find(|(_, have)| have.eq_ignore_ascii_case(name)));
                match (&name, found) {
                    (None, _) => {
                        sky.clear_preview_weather();
                    }
                    (Some(_), Some((id, _))) if sky.set_preview_weather(id) => {}
                    (Some(name), _) => {
                        let names: Vec<String> = sky.listed_weathers().into_iter().map(|(_, name)| name).collect();
                        return warn!("{WHO}: no weather {name} here, but: {}", names.join(", "));
                    }
                }
                info!("{WHO}: weather {}", name.as_deref().unwrap_or("the game's"));
            }
            Ask::Hud(shown) => window.scene.bare = !shown,
            Ask::Picture if window.open && window.scene.picture.is_none() => match crate::screenshot_file() {
                Ok(file) => window.scene.picture = Some(Picture { frame: 0, file, title: self.title(window), hidden: false }),
                Err(why) => window.status = Some(format!("No picture: {why}")),
            },
            Ask::Cost(on) => window.scene.cost = on,
            _ => {}
        }
    }

    /// The sky as it is now. An hour held ends with a load, a door or another tool too.
    pub(super) fn look(&self, window: &mut Window) {
        let Some(sky) = self.sky.as_deref() else { return };
        window.scene.hour &= sky.is_previewing_hour();
        if !window.open || window.tab != super::SCENE {
            return;
        }
        let weathers = sky.listed_weathers();
        window.scene.seen = Seen {
            outdoors: sky.interior.is_none(),
            hour: sky.hour,
            tried: sky.is_previewing_weather().then(|| weathers.iter().position(|(id, _)| *id == sky.weather.form_id)).flatten(),
            weathers: weathers.into_iter().map(|(_, name)| name).collect(),
        };
    }

    /// The strip under a picture: what is seen, where and when.
    fn title(&self, window: &Window) -> String {
        let mut parts = vec![window.shown()];
        if on() {
            let fakes = super::FAKE_LIGHTS[(super::tuned("fake-lights", 1.0) as usize).min(super::FAKE_LIGHTS.len() - 1)];
            parts.push(format!("fake lights: {}", fakes.to_lowercase()));
        }
        if let (Some(world), Some(at)) = (self.world.as_deref(), self.at.as_deref()) {
            parts.extend(nvf_play::photo_mode::place_name(world, at));
        }
        if let Some(sky) = self.sky.as_deref() {
            parts.push(clock(sky.hour));
            if sky.interior.is_none() {
                parts.extend(sky.weather.edid.clone());
            }
        }
        parts.join("  |  ")
    }
}

fn clock(hour: f32) -> String {
    let minutes = (hour.rem_euclid(24.0) * 60.0) as u32;
    format!("{:02}:{:02}", minutes / 60 % 24, minutes % 60)
}

/// The tab's rows.
pub(super) fn rows(r: &mut Rows, window: &Window, asks: &mut Vec<Ask>) {
    let scene = &window.scene;
    r.heading("Keep what is seen");
    let names = MINE.map(|name| (name, true));
    if let Some(n) = r.buttons(&names) {
        asks.push(Ask::Keep(n));
    }
    r.heading("Time and weather");
    let seen = &scene.seen;
    r.enabled(seen.outdoors, Some("Outdoors only."), |r| {
        // To the hundredth, which the box has room for.
        let mut hour = ((seen.hour * 100.0).round() / 100.0).clamp(0.0, LAST_HOUR);
        if r.slider("Time of day", &mut hour, 0.0..=LAST_HOUR) {
            asks.push(Ask::Hour(Some(hour)));
        }
        let mut frozen = scene.hour;
        if r.toggle("Freeze time", &mut frozen) {
            asks.push(Ask::Hour(frozen.then_some(seen.hour)));
        }
        let names: Vec<&str> = std::iter::once(GAMES).chain(seen.weathers.iter().map(String::as_str)).collect();
        if let Some(k) = r.choice("Weather", &names, seen.tried.map_or(0, |k| k + 1)) {
            asks.push(Ask::Weather(k.checked_sub(1).map(|k| seen.weathers[k].clone())));
        }
    });
    r.line(&format!("{} in the sky alone: the game's clock, scripts and saves go on.", clock(seen.hour)), Tone::Dim);
    r.heading("Picture");
    let mut hud = !scene.bare;
    if r.toggle("With the HUD", &mut hud) {
        asks.push(Ask::Hud(hud));
    }
    if r.button("Take a picture", true) {
        asks.push(Ask::Picture);
    }
    r.heading("Cost");
    let mut cost = scene.cost;
    if r.toggle("GPU time of the passes", &mut cost) {
        asks.push(Ask::Cost(cost));
    }
}

/// The title of a picture, alone on the screen in the window's place.
pub(super) fn strip(ctx: &egui::Context, title: &str) {
    egui::Area::new(egui::Id::new("nvf-path-tracing-title")).order(egui::Order::Foreground).anchor(egui::Align2::LEFT_BOTTOM, egui::Vec2::ZERO).show(ctx, |ui| {
        egui::Frame::NONE.fill(egui::Color32::from_black_alpha(200)).inner_margin(egui::Margin::symmetric(10, 4)).show(ui, |ui| {
            ui.set_width(ui.ctx().content_rect().width() - 20.0);
            ui.label(egui::RichText::new(title).size(15.0).color(egui::Color32::WHITE));
        });
    });
}

/// The window and, if asked, the HUD go for a few frames; the picture is taken in the fourth, as the
/// Screenshot key's (main.rs `keys`).
pub(super) fn take(mut window: ResMut<Window>, mut hidden: Option<ResMut<MenusHidden>>, mut commands: Commands) {
    if !window.scene.taking() {
        return;
    }
    let window = &mut *window;
    let bare = window.scene.bare;
    let Some(picture) = window.scene.picture.as_mut() else { return };
    picture.frame += 1;
    match picture.frame {
        1 => {
            if let Some(h) = hidden.as_mut() {
                picture.hidden = h.0;
                h.0 |= bare;
            }
        }
        4 => {
            info!("{WHO}: picture {}: {}", picture.file.display(), picture.title);
            commands.spawn(Screenshot::primary_window()).observe(nvf_play::window_shot::save_to_disk(picture.file.clone()));
        }
        7.. => {
            if let Some(h) = hidden.as_mut() {
                h.0 = picture.hidden;
            }
            window.status = Some(format!("Picture: {}", picture.file.display()));
            window.scene.picture = None;
        }
        _ => {}
    }
}

/// The spans of the path tracer's passes and their names. The rays' holds the light cache's.
const PASSES: [(&str, &str); 5] = [("nvf_path_cache", "light cache"), ("nvf_path_trace", "rays"), ("nvf_path_fog", "air"), ("nvf_path_denoise", "denoiser"), ("nvf_path_composite", "composite")];
const RECONSTRUCTION: (&str, &str) = ("nvf_dlss", "Ray Reconstruction");

/// Reads the GPU's times while the box is ticked and the window open; else nobody takes them.
pub(super) fn measure(mut window: ResMut<Window>, clock: Option<Res<SplitClock>>, store: Option<Res<DiagnosticsStore>>) {
    let wanted = window.open && window.scene.cost;
    if let Some(clock) = clock {
        clock.0.ask_gpu(wanted);
    }
    if !wanted {
        return;
    }
    let Some(store) = store else { return };
    let time = |span: &str| {
        let end = format!("/{span}/elapsed_gpu");
        let found = store.iter().find(|d| d.path().as_str().ends_with(&end))?;
        let fresh = found.measurement().is_some_and(|m| m.time.elapsed().as_secs_f64() < GPU_STALE_SECS);
        found.average().filter(|_| fresh)
    };
    // Dividing the frame's time by them would mislead: the raster passes and the display are not here.
    window.scene.costs = costs(time, reconstructing());
}

fn costs(time: impl Fn(&str) -> Option<f64>, reconstructing: bool) -> Vec<(&'static str, f64)> {
    let cache = time(PASSES[0].0).unwrap_or(0.0);
    let passes = PASSES.into_iter().chain(reconstructing.then_some(RECONSTRUCTION));
    passes.filter_map(|(span, name)| Some((name, time(span)? - if name == "rays" { cache } else { 0.0 }))).map(|(name, ms)| (name, ms.max(0.0))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rays_time_is_without_the_caches() {
        let time = |span: &str| match span {
            "nvf_path_cache" => Some(1.0),
            "nvf_path_trace" => Some(6.0),
            "nvf_dlss" => Some(3.0),
            _ => None,
        };
        assert_eq!(costs(time, true), [("light cache", 1.0), ("rays", 5.0), ("Ray Reconstruction", 3.0)]);
        assert_eq!(costs(time, false).len(), 2, "plain DLSS is not the path tracer's");
        let mut scene = Scene { costs: costs(time, true), ..Default::default() };
        assert_eq!(scene.cost_line(), None);
        scene.cost = true;
        assert_eq!(scene.cost_line().as_deref(), Some("GPU: 9.0 ms (light cache 1.0, rays 5.0, Ray Reconstruction 3.0)"));
    }

    #[test]
    fn an_hour_reads_as_a_clock() {
        assert_eq!([clock(0.0), clock(18.5), clock(23.95), clock(24.0)], ["00:00", "18:30", "23:57", "00:00"]);
    }
}
