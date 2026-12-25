use super::*;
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
    assert_eq!(rows(3).len(), KEYS.len());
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
        give("look-exposure", Some(0.5));
        give("look-contrast", Some(1.1));
        let more = look::given();
        assert_eq!(more.exposure_periods.day, own.exposure_periods.day.map(|v| v + 0.5));
        assert_eq!(more.exposure_periods.interior, own.exposure_periods.interior.map(|v| v + 0.5));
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
