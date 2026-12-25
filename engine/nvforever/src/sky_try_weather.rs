//! Another weather shown for a while by a live tool (the path tracing window) [design]: the sky draws it
//! at once and keeps it, as the hour preview keeps an hour. The game's own weather waits beside it, rolls
//! on, and is what saves and scripts are told of meanwhile. Code Mods read the one shown.

use super::{Look, ScriptWeather, SkyState};
use fnv_world::sky::Weather;

/// The game's weather while another is shown.
#[derive(Clone)]
pub(super) struct Waiting {
    weather: Weather,
    prev: Option<Weather>,
    fade: f32,
    look: Look,
    script: Option<ScriptWeather>,
}

impl SkyState {
    /// The weathers of the region or climate followed, then the climate's others: FormID and name.
    pub(crate) fn listed_weathers(&self) -> Vec<(u32, String)> {
        let mut found: Vec<(u32, String)> = Vec::new();
        for choice in self.list().0.iter().chain(&self.choices) {
            let id = choice.weather.form_id;
            if !found.iter().any(|(have, _)| *have == id) {
                found.push((id, choice.weather.edid.clone().unwrap_or_else(|| format!("{id:08X}"))));
            }
        }
        found
    }

    /// Show a weather of the lists at once. False indoors and for one that is in none.
    pub(crate) fn set_preview_weather(&mut self, id: u32) -> bool {
        let Some(weather) = self.weather_by_id(id).filter(|_| self.interior.is_none()) else { return false };
        if self.preview_weather.is_none() {
            let (weather, prev, look) = (self.weather.clone(), self.prev.clone(), self.look.clone());
            self.preview_weather = Some(Box::new(Waiting { weather, prev, fade: self.fade, look, script: self.script }));
            // Held against the rolls, which go on.
            self.script = Some(ScriptWeather { hold: true, roll: self.rolls });
        }
        self.fade_to(weather, true);
        self.changed = true;
        true
    }

    /// The game's weather again, or what it has become meanwhile. False when none was tried.
    pub(crate) fn clear_preview_weather(&mut self) -> bool {
        let Some(own) = self.preview_weather.take() else { return false };
        (self.weather, self.prev, self.fade, self.look, self.script) = (own.weather, own.prev, own.fade, own.look, own.script);
        // At once: the clouds snap with the sky.
        self.instant_changes = self.instant_changes.wrapping_add(1);
        self.changed = true;
        self.follow_climate(true);
        true
    }

    pub(crate) fn is_previewing_weather(&self) -> bool {
        self.preview_weather.is_some()
    }

    /// The game's weather, whatever a tool shows.
    pub(crate) fn real_weather(&self) -> &Weather {
        self.preview_weather.as_deref().map_or(&self.weather, |own| &own.weather)
    }

    /// Whether a script holds the game's weather, whatever a tool shows.
    pub(super) fn really_held(&self) -> bool {
        self.preview_weather.as_deref().map_or(self.script, |own| own.script).is_some_and(|s| s.hold)
    }

    /// This sky with the game's weather in it, for one made anew from it.
    pub(super) fn without_preview_weather(&self) -> Option<SkyState> {
        self.is_previewing_weather().then(|| {
            let mut own = self.clone();
            own.clear_preview_weather();
            own
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Choice, SAVE_HOOK};
    use super::*;
    use bevy::prelude::World;

    fn weather(form_id: u32) -> Weather {
        Weather { form_id, edid: Some(format!("W{form_id}")), ..Default::default() }
    }

    fn sky() -> SkyState {
        let choices = [1, 2].map(|id| Choice { weather: weather(id), chance: if id == 1 { 100 } else { 0 }, global: None });
        SkyState { weather: weather(1), choices: choices.to_vec(), pick: 1, ..Default::default() }
    }

    fn saved(sky: &SkyState) -> serde_json::Value {
        let mut world = World::new();
        world.insert_resource(sky.clone());
        (SAVE_HOOK.save)(&world).expect("a sky saves")
    }

    #[test]
    fn a_tried_weather_shows_and_no_save_knows_it() {
        let mut sky = sky();
        let before = saved(&sky);
        assert_eq!(sky.listed_weathers(), [(1, "W1".to_string()), (2, "W2".to_string())]);
        assert!(!sky.set_preview_weather(9), "in no list");
        assert!(sky.set_preview_weather(2));
        assert_eq!((sky.weather.form_id, sky.real_weather().form_id, sky.prev.is_none()), (2, 1, true));
        assert_eq!(saved(&sky), before);
        assert!(sky.clear_preview_weather());
        assert_eq!((sky.weather.form_id, sky.script.is_some(), sky.is_previewing_weather()), (1, false, false));
        assert!(!sky.clear_preview_weather());
    }

    #[test]
    fn a_new_sky_and_a_script_take_the_games_weather() {
        let mut sky = sky();
        sky.script_weather(weather(1), Default::default(), true, true);
        assert!(sky.set_preview_weather(2));
        assert_eq!(saved(&sky)["held"], true);
        let mut anew = SkyState::default();
        anew.carry_weather_from(&sky);
        assert_eq!((anew.weather.form_id, anew.really_held(), anew.is_previewing_weather()), (1, true, false));
        sky.release_script_weather();
        assert_eq!((sky.weather.form_id, sky.script.is_some(), sky.is_previewing_weather()), (1, false, false));
    }

    #[test]
    fn indoors_the_game_has_its_weather() {
        let mut sky = sky();
        assert!(sky.set_preview_weather(2));
        sky.set_interior(Some(Default::default()));
        assert!(!sky.is_previewing_weather() && !sky.set_preview_weather(2));
        assert_eq!(sky.weather.form_id, 1);
    }
}
