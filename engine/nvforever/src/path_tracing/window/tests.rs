use super::*;
use crate::path_tracing::looks::LOOKS;
use crate::path_tracing::settings::version;
use crate::path_tracing::test_as;
use nvf_play::tool_kit::headless::Headless;
use nvf_play::tool_kit::RowKind;

/// The table is the process's: the tests that give numbers take turns, and leave none.
fn alone<R>(f: impl FnOnce() -> R) -> R {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _turn = TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let out = f();
    for (name, _) in pairs(&given_line()) {
        give(&name, None);
    }
    looks::act(0, &[]);
    out
}

fn all() -> impl Iterator<Item = Row> {
    (0..TABS.len()).flat_map(rows)
}

#[test]
fn every_row_starts_at_its_own_number_and_can_show_it() {
    let mut names = std::collections::HashSet::new();
    for row in all() {
        assert!(names.insert(row.name.clone()), "{} twice", row.name);
        let fits = match row.shown {
            Shown::Slider(most) => (0.0..=most).contains(&row.own),
            Shown::Between(least, most) => (least..=most).contains(&row.own),
            Shown::Switch => row.own == 0.0 || row.own == 1.0,
            Shown::Choice(options) => (row.own as usize) < options.len(),
            Shown::Of(options) => options.iter().any(|(_, v)| *v == row.own),
        };
        assert!(fits, "{row:?}");
    }
    assert_eq!(VIEWS.len(), nvf_pathtrace::trace::VIEWS.len() + 1);
    assert_eq!(BOUNCES.len(), frame::REFERENCE_BOUNCES as usize + 1);
    // The look's and the game's grade.
    assert_eq!(rows(3).len(), KEYS.len() + 1);
    assert!(rows(SCENE).is_empty());
}

/// A row nobody asks for moves nothing but its own slider. The look's rows are read as a group
/// (look.rs, by [`PREFIX`]).
#[test]
fn every_row_has_a_reader() {
    fn sources(folder: &std::path::Path, out: &mut String) {
        for entry in std::fs::read_dir(folder).expect("the sources").flatten() {
            let path = entry.path();
            if path.is_dir() {
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("path_tracing/window.rs") {
                out.push_str(&std::fs::read_to_string(&path).expect("a source file"));
            }
        }
    }
    let mut text = String::new();
    sources(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut text);
    let unread: Vec<String> = all().map(|r| r.name).filter(|n| !n.starts_with(PREFIX) && !text.contains(&format!("tuned(\"{n}\""))).collect();
    assert!(unread.is_empty(), "rows without a reader: {unread:?}");
}

/// A window on a headless egui: what a click asks is done, as between two frames.
struct Bench(Headless, Window, LiveTool, ToolPanel);

impl Bench {
    fn new(tab: usize) -> Bench {
        Bench(Headless::new(), Window { open: true, tab, ..default() }, LiveTool::default(), ToolPanel::default())
    }

    fn rows(&mut self) -> Vec<RowInfo> {
        let Bench(h, w, ..) = self;
        let rows = h.settle(|ctx| ui(ctx, w));
        w.asks.clear();
        rows
    }

    /// Click the `k`th target of the row `label`; how many asks that made.
    fn click(&mut self, label: &str, k: usize) -> usize {
        let at = self.rows().iter().find(|r| r.label == label).and_then(|r| r.target(k)).unwrap_or_else(|| panic!("no {label}")).center();
        let Bench(h, w, live, panel) = self;
        h.click(at, |ctx| ui(ctx, w));
        let asks = std::mem::take(&mut w.asks);
        for ask in &asks {
            w.answer(ask.clone(), live, panel);
        }
        asks.len()
    }
}

#[test]
fn every_tab_draws_its_rows() {
    alone(|| {
        test_as(false, || {
            for tab in 0..TABS.len() {
                let drawn = Bench::new(tab).rows();
                for row in rows(tab) {
                    assert!(drawn.iter().any(|r| r.label == row.label), "{}", row.label);
                }
            }
        });
    });
}

#[test]
fn a_switch_gives_a_number_and_its_own_takes_it_back() {
    alone(|| {
        test_as(false, || {
            let mut bench = Bench::new(4);
            assert_eq!(tuned("cache", 1.0), 1.0);
            let before = version();
            assert!(bench.click("Light cache", 0) > 0);
            assert_eq!((tuned("cache", 1.0), given_line().as_str()), (0.0, "cache=0"));
            assert_ne!(version(), before, "a mean over frames begins anew");
            bench.click("Light cache", 0);
            assert_eq!(given_line(), "", "its own number is not given");
        });
    });
}

#[test]
fn ones_own_numbers_are_laid_aside_and_come_back() {
    alone(|| {
        let (mut w, mut live, mut panel) = (Window::default(), LiveTool::default(), ToolPanel::default());
        let mut ask = |w: &mut Window, a| w.answer(a, &mut live, &mut panel);
        ask(&mut w, Ask::Give("lamp".into(), Some(3.0)));
        ask(&mut w, Ask::Give("look-exposure".into(), Some(-0.5)));
        assert!(w.look);
        ask(&mut w, Ask::Aside(true));
        assert_eq!((tuned("lamp", 2.0), given_line().as_str()), (2.0, ""));
        ask(&mut w, Ask::Aside(false));
        assert_eq!((tuned("lamp", 2.0), tuned("look-exposure", 0.0)), (3.0, -0.5), "a look's number may be below 0");
        // A change while they are aside takes them back first.
        ask(&mut w, Ask::Aside(true));
        ask(&mut w, Ask::Give("sky".into(), Some(1.0)));
        assert_eq!(given_line(), "lamp=3,look-exposure=-0.5,sky=1");
        ask(&mut w, Ask::Reset);
        assert_eq!(given_line(), "");
    });
}

#[test]
fn the_looks_exposure_counts_on_top_of_each_hours() {
    alone(|| {
        let own = look::given();
        give("look-exposure", Some(look::look().exposure + 0.5));
        give("look-contrast", Some(1.1));
        let more = look::given();
        for (more, own) in [(more.exposure_periods.day, own.exposure_periods.day), (more.exposure_periods.interior, own.exposure_periods.interior)] {
            assert!((more.expect("a stop") - own.expect("a stop") - 0.5).abs() < 1e-6);
        }
        assert_eq!(more.contrast, 1.1);
    });
}

#[test]
fn open_holds_the_controls_and_close_lets_go() {
    let (mut w, mut live, mut panel) = (Window::default(), LiveTool::default(), ToolPanel::default());
    w.answer(Ask::Open, &mut live, &mut panel);
    assert!(w.open && live.who() == Some(WHO) && panel.any_open() && !panel.open);
    w.answer(Ask::Close, &mut live, &mut panel);
    assert!(!w.open && live.who().is_none() && !panel.any_open());
}

#[test]
fn the_aid_reads_its_asks() {
    let asks = asked_later("8:open,9:tab=2,10:lamp=0.5,11:look-exposure=-1,12:off,x:on,13:nothing");
    let want = [(8.0, Ask::Open), (9.0, Ask::Tab(2)), (10.0, Ask::Give("lamp".into(), Some(0.5))), (11.0, Ask::Give("look-exposure".into(), Some(-1.0))), (12.0, Ask::Switch(false))];
    assert_eq!(asks, want);
    let asks = asked_later("1:look=witcher,2:look=none,3:against=off,4:against=my-2,5:compare=1,6:keep=3,6:keep=4,7:hour=18.5,8:hour=game,9:weather=W,10:weather=game,11:picture");
    let want = [Ask::Look(Chosen::Look(3)), Ask::Against(None), Ask::Against(Some(Chosen::Mine(1))), Ask::Hold(true), Ask::Keep(2), Ask::Hour(Some(18.5)), Ask::Hour(None), Ask::Weather(Some("W".into())), Ask::Weather(None), Ask::Picture];
    assert_eq!(asks.into_iter().map(|(_, ask)| ask).collect::<Vec<_>>(), want);
}

/// A window without a screen, and what it is asked.
fn asked(w: &mut Window, asks: impl IntoIterator<Item = Ask>) {
    let (mut live, mut panel) = (LiveTool::default(), ToolPanel::default());
    for ask in asks {
        w.answer(ask, &mut live, &mut panel);
    }
}

const CYBERPUNK: Chosen = Chosen::Look(2);

/// Neutral is the owner's look of 2026-12-26 with a softer contrast, and the others stay as they were made over the
/// numbers before it.
#[test]
fn neutral_is_the_owners_look_and_the_others_stay() {
    let owners = "look-post_saturation=1,softness=2,rays=1.8,night-sky=0.3,night-eyes=0.3,look-exposure=-0.2,sun=1.8,look-grade.shadows.gamma=1.05,ao-reach=200,ao=1.6,\
        moonlight=0.7,look-night-dome=0.01,sky=0.3,fake-lights=1,air-indoors=2.5,air-window=5,air-panes=0.02,dust=1.4,air=1.4,air-begins=180";
    alone(|| {
        let own = |name: &str| all().find(|r| r.name == name).unwrap_or_else(|| panic!("a row for {name}")).own;
        for (name, value) in pairs(owners) {
            assert!((own(&name) - value).abs() < 1e-6, "{name}: {}", own(&name));
        }
        // What the row's reset goes back to.
        assert_eq!((own("look-contrast"), look::given().contrast), (0.9, 0.9));
        for (k, l) in LOOKS.iter().enumerate().skip(1) {
            looks::act(k, &[]);
            assert_eq!((own("look-contrast"), look::given().contrast), (1.0, 1.0), "{}", l.id);
        }
        // GTA 6 has a sun and a sky of its own, and neither fog nor contact shade.
        looks::act(5, &[]);
        assert_eq!([own("sun"), own("sky"), own("air"), own("air-window"), own("ao"), own("ao-reach"), own("moonlight")], [1.25, 3.2, 1.0, 45.0, 1.0, 70.0, 0.25]);
        looks::act(3, &[("night-eyes".into(), 2.0)]);
        assert_eq!((own("night-eyes"), own("softness"), look::given().shadows.gamma, look::given().exposure), (2.0, 1.0, 1.2, 0.0));
    });
}

#[test]
fn neutral_changes_no_number() {
    alone(|| {
        let designed: Vec<_> = (0..TABS.len()).flat_map(designed).map(|r| (r.name, r.own)).collect();
        let picture = look::given();
        let mut w = Window::default();
        asked(&mut w, [Ask::Look(CYBERPUNK)]);
        assert_ne!(look::given(), picture);
        assert_ne!(all().map(|r| (r.name, r.own)).collect::<Vec<_>>(), designed);
        asked(&mut w, [Ask::Look(Chosen::default())]);
        assert_eq!((look::given(), look::settled(look::look())), (picture.clone(), picture));
        assert_eq!(all().map(|r| (r.name, r.own)).collect::<Vec<_>>(), designed);
        assert!(merged().is_empty() && given_line().is_empty());
    });
}

#[test]
fn ones_own_numbers_lie_over_a_look_and_reset_leaves_it() {
    alone(|| {
        let mut w = Window::default();
        let own = LOOKS[2].numbers.iter().find(|(n, _)| *n == "lamp").expect("its lamps").1;
        asked(&mut w, [Ask::Look(CYBERPUNK), Ask::Give("lamp".into(), Some(3.0))]);
        assert_eq!((tuned("lamp", 2.0), rows(0)[0].own), (3.0, own), "the row goes back to the look's");
        asked(&mut w, [Ask::Aside(true)]);
        assert_eq!(tuned("lamp", 2.0), own);
        asked(&mut w, [Ask::Look(Chosen::Look(3))]);
        assert_eq!((tuned("lamp", 2.0), w.aside.is_some()), (2.0, true), "aside stays aside");
        asked(&mut w, [Ask::Aside(false), Ask::Look(CYBERPUNK), Ask::Reset]);
        assert_eq!((tuned("lamp", 2.0), given_line().as_str(), w.kept.chosen), (own, "", CYBERPUNK));
    });
}

#[test]
fn the_held_key_shows_the_other_look_and_goes_back() {
    alone(|| {
        let mut w = Window::default();
        asked(&mut w, [Ask::Look(CYBERPUNK), Ask::Give("lamp".into(), Some(3.0)), Ask::Against(Some(Chosen::Look(0)))]);
        let before = (merged(), look::given(), w.kept.chosen);
        asked(&mut w, [Ask::Hold(true), Ask::Hold(true)]);
        assert!(merged().is_empty() && w.kept.chosen == Chosen::default(), "the plain look, without one's own numbers");
        asked(&mut w, [Ask::Hold(false), Ask::Hold(false)]);
        assert_eq!((merged(), look::given(), w.kept.chosen), before);
        // A change meanwhile is for what was seen before.
        asked(&mut w, [Ask::Hold(true), Ask::Give("sky".into(), Some(1.0))]);
        assert!(w.held.is_none());
        assert_eq!((tuned("lamp", 2.0), tuned("sky", lights::SKY_GAIN), w.kept.chosen), (3.0, 1.0, CYBERPUNK));
        // Path tracing off: the numbers stay.
        asked(&mut w, [Ask::Against(None), Ask::Hold(true)]);
        assert_eq!((given_line().as_str(), w.kept.chosen), ("lamp=3,sky=1", CYBERPUNK));
        asked(&mut w, [Ask::Hold(false)]);
        assert_eq!(w.next(), Chosen::Look(3));
    });
}

#[test]
fn ones_own_look_is_the_look_with_the_numbers() {
    alone(|| {
        let mut w = Window::default();
        asked(&mut w, [Ask::Look(CYBERPUNK), Ask::Give("lamp".into(), Some(3.0)), Ask::Give("look-contrast".into(), Some(0.9))]);
        let (seen, picture) = (tuned("glow", 1.0), look::given());
        w.kept.mine[0] = Some(Mine { look: looks::acting(), numbers: merged() });
        w.clear();
        w.choose(Chosen::Mine(0));
        assert_eq!((given_line().as_str(), tuned("lamp", 2.0), tuned("glow", 1.0), look::given()), ("", 3.0, seen, picture));
        // Over it, and back to it.
        asked(&mut w, [Ask::Give("lamp".into(), Some(1.0)), Ask::Reset]);
        assert_eq!(tuned("lamp", 2.0), 3.0);
        // From the file at the next start.
        let kept = Kept::read(&w.kept.text());
        looks::act(0, &[]);
        kept.act();
        assert_eq!((kept.chosen, tuned("lamp", 2.0), tuned("glow", 1.0)), (Chosen::Mine(0), 3.0, seen));
    });
}

#[test]
fn the_switcher_is_on_every_tab() {
    alone(|| {
        test_as(false, || {
            for tab in 0..TABS.len() {
                let mut bench = Bench::new(tab);
                assert!(bench.rows().iter().any(|r| r.label == "Look" && r.kind == RowKind::Choice), "{tab}");
                // Its `>`: the next one.
                bench.click("Look", 2);
                assert_eq!(bench.1.kept.chosen, Chosen::Look(1), "{tab}");
                looks::act(0, &[]);
            }
        });
    });
}

#[test]
fn the_window_shows_a_row_as_what_it_is() {
    alone(|| {
        test_as(false, || {
            let drawn = Bench::new(1).rows();
            let kind = |label: &str| drawn.iter().find(|r| r.label == label).map(|r| r.kind);
            assert_eq!((kind("Shadow strength"), kind("Path tracing")), (Some(RowKind::Slider), Some(RowKind::Toggle)));
        });
    });
}
