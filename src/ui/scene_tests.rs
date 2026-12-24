//! Scenes played, paused, gone through and stopped as a user would, without
//! a screen; and the film of one against what the viewport shows.

use super::*;
use crate::render::Coloring;
use crate::samples::SAMPLES;
use gpui::{point, Modifiers, TestAppContext, VisualTestContext};

const SCENE: &str = r#"
reset()
show("cartoon", "color chain")
orbit(90, 2, ease="linear")
show("color rainbow", "sticks resi 10-12", "label resi 10")
caption("Near")
focus("resi 10-12", 1)
hold(1)
"#;

fn open(file: &str, cx: &mut TestAppContext) -> (Entity<Viewer>, &'static mut VisualTestContext) {
    cx.update(|cx| {
        crate::ui::input::bind_keys(cx);
        crate::ui::code::bind_keys(cx);
    });
    let sample = SAMPLES.iter().find(|s| s.file == file).unwrap();
    let s = formats::load_bytes(sample.file, sample.bytes.to_vec()).unwrap();
    let (view, cx) = cx.add_window_view(|window, cx| Viewer::new(Mode::View, window, cx));
    cx.simulate_resize(gpui::size(px(1300.), px(900.)));
    view.update(cx, |this, cx| this.show(s, cx));
    cx.run_until_parked();
    (view, Box::leak(Box::new(cx.clone())))
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn command(view: &Entity<Viewer>, cx: &mut VisualTestContext, line: &str) -> String {
    let said = view
        .update(cx, |this, cx| this.run_command(line, cx))
        .unwrap_or_else(|e| panic!("{line}: {e}"));
    cx.run_until_parked();
    said
}

fn hold_at(view: &Entity<Viewer>, cx: &mut VisualTestContext, text: &str, t: f64) {
    view.update(cx, |this, cx| {
        this.take_script(text, None, cx);
        this.run_scene(text.to_string(), After::At(t), true, cx)
    });
    cx.run_until_parked();
    view.update(cx, |this, _| {
        assert!(this.scenes.is_up(), "{:?}", this.scenes.fault)
    });
}

#[gpui::test]
fn a_scene_is_shown_and_the_users_view_comes_back(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    let before = view.update(cx, |this, cx| {
        this.camera.zoom = 1.7;
        this.set_coloring(Coloring::Element, cx);
        (this.camera, this.worn().unwrap(), this.history.len())
    });
    hold_at(&view, cx, SCENE, 0.5);
    view.update(cx, |this, _| {
        assert_eq!(this.coloring, Coloring::Chain);
        assert!(this.layers.is_empty() && this.scene_caption().is_none());
        assert!(this.camera != before.0);
    });
    command(&view, cx, "scene at 2.5");
    assert!(cx.debug_bounds("scene-caption").is_some());
    view.update(cx, |this, _| {
        assert_eq!(this.coloring, Coloring::Rainbow);
        assert_eq!((this.layers.len(), this.labels.len()), (1, 1));
    });
    // Back again, and the look goes back with it.
    command(&view, cx, "scene at 1");
    view.update(cx, |this, _| {
        assert_eq!(this.coloring, Coloring::Chain);
        assert!(this.layers.is_empty() && this.labels.is_empty());
    });
    click(cx, "scene-stop");
    view.update(cx, |this, _| {
        assert!(!this.scenes.is_up());
        assert!(this.camera == before.0, "the view did not come back");
        assert!(this.worn().unwrap() == before.1, "nor how it was shown");
        // Nothing of the scene is a step of the user's.
        assert_eq!(this.history.len(), before.2);
    });
    // (The bounds of what has gone stay with the test window.)
    assert!(view.update(cx, |this, cx| this.scene_bar(cx).is_none()));
}

#[gpui::test]
fn only_the_camera_moves_while_the_look_stays(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    hold_at(&view, cx, SCENE, 0.0);
    let at = |view: &Entity<Viewer>, cx: &mut VisualTestContext, t: f64| {
        view.update(cx, |this, cx| {
            this.scene_to(t, false, cx);
            (this.base.clone(), this.camera)
        })
    };
    let (first, a) = at(&view, cx, 0.0);
    let (same, b) = at(&view, cx, 1.0);
    assert!(Arc::ptr_eq(&first, &same), "the scene was built again");
    assert!(a != b);
    let (other, _) = at(&view, cx, 2.5);
    assert!(!Arc::ptr_eq(&first, &other));
    // One built before is kept for going back to.
    let (again, _) = at(&view, cx, 0.2);
    assert!(Arc::ptr_eq(&first, &again));
}

#[gpui::test]
fn it_plays_to_its_end_and_a_hand_on_the_view_pauses_it(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    let run = |view: &Entity<Viewer>, cx: &mut VisualTestContext, text: &str| {
        view.update(cx, |this, cx| {
            this.take_script(text, None, cx);
            this.play_script(cx);
        });
        cx.run_until_parked();
    };
    run(&view, cx, "orbit(90, 0.1)\n");
    assert!(view.update(cx, |this, _| this.scenes.is_playing()));
    std::thread::sleep(Duration::from_millis(120));
    cx.executor().advance_clock(Duration::from_millis(10));
    cx.run_until_parked();
    view.update(cx, |this, _| {
        assert!(!this.scenes.is_playing() && this.scenes.is_up());
        assert_eq!(this.scenes.when(), Some((0.1, 0.1)));
    });

    run(&view, cx, "orbit(360, 600)\n");
    let middle = view.update(cx, |this, _| this.cache.borrow().bounds.center());
    cx.simulate_mouse_down(middle, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(
        middle + point(px(40.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        middle + point(px(40.), px(0.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let turned = view.update(cx, |this, _| {
        assert!(!this.scenes.is_playing() && this.scenes.is_up());
        this.camera
    });
    // Its button takes it up again where it was, and the scrubber goes to
    // a place in it.
    click(cx, "scene-play");
    view.update(cx, |this, _| {
        assert!(this.scenes.is_playing() && this.camera != turned)
    });
    click(cx, "scene-scrubber");
    view.update(cx, |this, _| {
        let (now, length) = this.scenes.when().unwrap();
        assert!(!this.scenes.is_playing());
        assert!((now / length - 0.5).abs() < 0.01, "{now} of {length}");
    });
}

#[gpui::test]
fn a_script_is_written_run_and_mended_beside_the_view(cx: &mut TestAppContext) {
    let (view, cx) = open("4hhb.pdb.gz", cx);
    click(cx, "tab-film");
    click(cx, "scene-menu");
    click(cx, "scene-code");
    cx.simulate_keystrokes("secondary-a");
    cx.simulate_input("orbit(90, 2)");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("focus('chain Z')");
    cx.simulate_keystrokes("secondary-enter");
    cx.run_until_parked();
    assert!(cx.debug_bounds("scene-fault").is_some());
    view.update(cx, |this, _| {
        assert_eq!(this.scenes.fault.as_ref().unwrap().line, 2);
        assert!(!this.scenes.is_up() && this.error.is_none());
    });
    // The caret is on the line, and writing there takes the fault away.
    cx.simulate_keystrokes("end backspace backspace backspace");
    cx.simulate_input("D')");
    assert!(view.update(cx, |this, _| this.scenes.fault.is_none()));
    click(cx, "scene-run");
    assert!(view.update(cx, |this, _| this.scenes.is_playing()));
    assert!(cx.debug_bounds("scene-bar").is_some());

    // Every example runs on what each is for.
    for i in 0..script::EXAMPLES.len() {
        click(cx, "scene-examples");
        let selector: &'static str = format!("scene-example-{i}").leak();
        click(cx, selector);
        click(cx, "scene-run");
        view.update(cx, |this, _| {
            assert!(this.scenes.is_up(), "{i}: {:?}", this.scenes.fault)
        });
    }
    click(cx, "scene-close");
    assert!(view.update(cx, |this, cx| this.script_card(cx).is_none()));
}

#[gpui::test]
fn an_endless_script_is_stopped_by_hand(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    // Asked to stop before it has begun, or on its way: either will do.
    view.update(cx, |this, cx| {
        this.take_script("while True:\n    pass\n", None, cx);
        this.play_script(cx);
        assert!(this.scenes.is_running());
        this.cancel_script();
        assert!(!this.scenes.is_running());
    });
    cx.run_until_parked();
    assert!(view.update(cx, |this, _| !this.scenes.is_up()));
}

#[gpui::test]
fn opening_something_else_ends_the_scene(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    hold_at(&view, cx, SCENE, 2.5);
    view.update(cx, |this, cx| {
        let s = formats::load_bytes("1crn.pdb.gz", sample("1crn.pdb.gz")).unwrap();
        this.show(s, cx);
        assert!(!this.scenes.is_up() && this.scenes.ready.is_none());
        // It is still there to be run on this one.
        assert!(this.scenes.has_script());
    });
}

fn sample(file: &str) -> Vec<u8> {
    let sample = SAMPLES.iter().find(|s| s.file == file).unwrap();
    sample.bytes.to_vec()
}

#[gpui::test]
fn a_session_keeps_the_script_and_runs_nothing(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    let json = view.update(cx, |this, cx| {
        this.take_script(SCENE, None, cx);
        this.session_json().unwrap()
    });
    view.update(cx, |this, cx| {
        this.take_script("", None, cx);
        this.open_session(&json, cx).unwrap();
        assert_eq!(this.scenes.text, SCENE);
        assert_eq!(this.scenes.code.read(cx).text(), SCENE);
        assert!(!this.scenes.is_running() && !this.scenes.is_up());
        // One from before there were scenes.
        let mut v: serde_json::Value = serde_json::from_str(&json).unwrap();
        v.as_object_mut().unwrap().remove("script");
        v["camera"].as_object_mut().unwrap().remove("near");
        this.open_session(&v.to_string(), cx).unwrap();
        assert_eq!(this.camera.near, 0.0);
    });
}

#[gpui::test]
fn the_film_dialog_takes_the_scene_and_its_rate(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    let before = view.update(cx, |this, cx| {
        this.take_script("fps(12)\norbit(90, 2)\n", None, cx);
        this.open_script(cx);
        this.camera
    });
    cx.run_until_parked();
    click(cx, "scene-film");
    // The preview waits a moment for more changes.
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    view.update(cx, |this, _| {
        let o = this.options();
        assert_eq!((o.motion, o.fps), (movie::Motion::Scene, 12));
        assert_eq!(this.movie_length(&o).0, 25);
        // Nothing is put on screen for it.
        assert!(!this.scenes.is_up() && this.camera == before);
    });
}

/// The same script, by the player and by the film: the same camera, frame,
/// look and words at each of the film's times.
#[gpui::test]
fn the_film_is_of_what_the_viewport_shows(cx: &mut TestAppContext) {
    let (view, cx) = open("lj-melt.lammpstrj.gz", cx);
    let text = "reset()\nshow('spheres', 'color element')\nwith together():\n    \
                orbit(200, 1)\n    frames(1, 20, 1)\nshow('color rainbow')\n\
                shake(2, 0.5)\nzoom(2, 0.5)\nlook(center('all') + vec(0, 0, 90), 'all')\nhold(0.25)\n";
    hold_at(&view, cx, text, 0.0);
    let options = movie::Options {
        motion: movie::Motion::Scene,
        fps: 8,
        ..Default::default()
    };
    view.update(cx, |this, cx| {
        let job = this.film_job(&options).unwrap();
        assert_eq!(
            job.shots.len(),
            19,
            "2.25 seconds at 8 to the second, and the end"
        );
        let acted = job.scene.as_ref().unwrap();
        assert_eq!(acted.looks.len(), 2);
        for shot in &job.shots {
            this.scene_to(shot.at.unwrap(), false, cx);
            assert!(shot.camera == this.camera, "at {:?}", shot.at);
            assert_eq!(shot.nearest(), this.structure.as_ref().unwrap().frame);
            // What it is built as is what is on screen.
            let look = acted.timeline.look(shot.at.unwrap());
            let build = match look {
                0 => &job.build,
                n => &acted.looks[n - 1].build,
            };
            let mut s = Structure::clone(&job.structure);
            s.set_frame(shot.nearest());
            let (film, shown) = (build(&s), &this.base);
            assert_eq!(film.spheres.len(), shown.spheres.len());
            assert!(film
                .spheres
                .iter()
                .zip(&shown.spheres)
                .all(|(a, b)| a.color == b.color && a.c == b.c));
        }
    });
}

/// Going through it backwards or by leaps shows what playing it does.
#[gpui::test]
fn a_moment_is_the_same_however_it_is_come_by(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    hold_at(&view, cx, SCENE, 0.0);
    view.update(cx, |this, cx| {
        let times: Vec<f64> = (0..=40).map(|i| i as f64 / 10.0).collect();
        let on: Vec<Camera> = times
            .iter()
            .map(|t| {
                this.scene_to(*t, false, cx);
                this.camera
            })
            .collect();
        for (t, c) in times.iter().zip(&on).rev() {
            this.scene_to(*t, false, cx);
            assert!(this.camera == *c, "at {t}");
        }
    });
}

#[gpui::test]
fn a_change_of_colour_reaches_the_film(cx: &mut TestAppContext) {
    let (view, cx) = open("1ubq.pdb.gz", cx);
    hold_at(
        &view,
        cx,
        "show('color chain')\nhold(1)\nshow('color b')\nhold(1)\n",
        1.5,
    );
    view.update(cx, |this, _| {
        let options = movie::Options {
            motion: movie::Motion::Scene,
            ..Default::default()
        };
        let job = this.film_job(&options).unwrap();
        let looks = &job.scene.as_ref().unwrap().looks;
        let colours = |b: &movie::Build| {
            let mut all: Vec<_> = b(&job.structure)
                .tris
                .iter()
                .map(|t| t.c.map(|x| (x * 255.0) as u8))
                .collect();
            all.sort();
            all.dedup();
            all.len()
        };
        assert_eq!(colours(&job.build), 1, "one chain, one colour");
        assert!(colours(&looks[1].build) > 5, "B-factors are many");
    });
}
