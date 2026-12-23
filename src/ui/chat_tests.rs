use super::*;
use crate::link;
use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, Entity<Chat>, &mut VisualTestContext) {
    cx.update(|cx| {
        crate::ui::input::bind_keys(cx);
        crate::ui::workspace::bind_keys(cx);
    });
    let (view, cx) = cx.add_window_view(Workspace::new);
    cx.run_until_parked();
    let chat = view.read_with(cx, |w, _| w.chat().clone());
    (view, chat, cx)
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

fn ask(chat: &Entity<Chat>, cx: &mut VisualTestContext, text: &str) {
    click(cx, "chat-field");
    cx.simulate_input(text);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(chat.read_with(cx, |c, _| c.last.clone()), text);
}

#[gpui::test]
fn the_bar_is_along_the_foot_in_every_shape_of_window(cx: &mut TestAppContext) {
    let (view, chat, cx) = open(cx);
    for (w, h) in [(1180., 760.), (380., 760.), (700., 500.)] {
        cx.simulate_resize(size(px(w), px(h)));
        cx.run_until_parked();
        let bar = cx.debug_bounds("chat-bar").unwrap();
        assert_eq!((bar.left(), bar.right()), (px(0.), px(w)));
        assert_eq!(bar.bottom(), px(h));
        let field = cx.debug_bounds("chat-field").unwrap();
        assert!(field.size.width > px(180.), "{w}: {:?}", field.size);
        // With something said, the thread stands on the bar, and leaves
        // the view most of the window.
        chat.update(cx, |c, cx| {
            c.open = true;
            c.lines = vec![Line::Asked("one".into())];
            cx.notify();
        });
        cx.run_until_parked();
        let thread = cx.debug_bounds("chat-thread").unwrap();
        let bar = cx.debug_bounds("chat-bar").unwrap();
        assert!((thread.bottom() - bar.top()).abs() <= px(1.));
        assert!(thread.size.height <= px(h * 0.41));
        chat.update(cx, |c, cx| c.new_chat(cx));
    }
    // It is the window's, whichever tab is in front.
    cx.simulate_keystrokes("secondary-t");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |w, _| w.tabs().0.len()), 2);
    assert!(cx.debug_bounds("chat-bar").is_some());
}

#[gpui::test]
fn the_bar_is_put_away_and_called_back(cx: &mut TestAppContext) {
    let (view, chat, cx) = open(cx);
    let hidden = |cx: &mut VisualTestContext| chat.read_with(cx, |c, _| c.kept.hidden);
    let typing =
        |cx: &mut VisualTestContext| cx.update(|window, cx| chat.read(cx).is_typed_in(window, cx));
    // The first press goes to it, the next puts it away.
    assert!(!typing(cx));
    cx.simulate_keystrokes("secondary-j");
    assert!(typing(cx) && !hidden(cx));
    cx.simulate_keystrokes("secondary-j");
    assert!(hidden(cx) && !typing(cx));
    // The keys go on working with it away.
    cx.simulate_keystrokes("secondary-t");
    assert_eq!(view.read_with(cx, |w, _| w.tabs().0.len()), 2);
    cx.simulate_keystrokes("secondary-j");
    assert!(typing(cx) && !hidden(cx));
    cx.run_until_parked();
    click(cx, "chat-agent");
    chat.update(cx, |c, cx| c.hide(cx));
    cx.run_until_parked();
    assert!(hidden(cx) && !typing(cx));
}

#[test]
fn what_is_chosen_is_remembered() {
    let kept = Kept {
        agent: Agent::Claude,
        hidden: true,
        model: Some("gpt-9-luna".into()),
        welcomed: true,
    };
    assert_eq!(Kept::from_json(&kept.to_json()), kept);
    assert_eq!(Kept::from_json(&json!({})), Kept::default());
    assert_eq!(Kept::from_json(&json!({ "agent": 3 })), Kept::default());
}

#[gpui::test]
fn claude_is_opened_elsewhere_with_the_window_for_it_alone(cx: &mut TestAppContext) {
    let (_, chat, cx) = open(cx);
    chat.update(cx, |c, cx| c.choose(Agent::Claude, cx));
    ask(&chat, cx, "open 4HHB");
    chat.read_with(cx, |c, _| {
        assert!(c.claude.is_some() && c.free());
        assert!(c.talk.is_none() && c.codex.is_none());
        assert!(matches!(&c.lines[1], Line::Note { wrong: false, acts, .. }
            if acts == &[Act::EndClaude]));
    });
    // The user can take the window back.
    click(cx, "chat-End its access");
    assert!(chat.read_with(cx, |c, _| c.claude.is_none()));

    // With no terminal, the question is there to paste.
    ask(&chat, cx, "no terminal");
    chat.read_with(cx, |c, _| assert!(c.claude.is_none()));
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("In profold: no terminal"));
}

#[gpui::test]
fn without_codex_it_says_where_to_get_it(cx: &mut TestAppContext) {
    let (_, chat, cx) = open(cx);
    ask(&chat, cx, "open 4HHB");
    chat.read_with(cx, |c, _| {
        assert!(c.free());
        let Line::Note { text, wrong, acts } = &c.lines[1] else {
            panic!("{:?}", c.lines)
        };
        assert!(*wrong && text.contains("installed"));
        assert_eq!(acts, &[Act::GetCodex, Act::Again]);
    });
    assert!(cx.debug_bounds("chat-Try again").is_some());
}

#[gpui::test]
fn an_answer_is_shown_as_it_comes(cx: &mut TestAppContext) {
    let (_, chat, cx) = open(cx);
    let step = |went| Event::Step {
        id: "c".into(),
        text: "open 4HHB".into(),
        went,
    };
    let text = |text: &str, whole| Event::Text {
        id: "m".into(),
        text: text.into(),
        whole,
    };
    chat.update(cx, |c, cx| {
        c.open = true;
        c.state = State::Working("Thinking", false);
        for e in [step(Went::Going), text("Haem", false), text("oglob", false)] {
            c.hear(e, cx);
        }
        assert_eq!(c.lines.len(), 2);
        assert!(matches!(&c.lines[1], Line::Said { text, .. } if text == "Haemoglob"));
        c.hear(text("**Haemoglobin.**", true), cx);
        assert!(matches!(&c.lines[1], Line::Said { text, .. } if bare(text) == "Haemoglobin."));
        // Nothing more is taken while it works, and what is typed stays.
        c.input.update(cx, |i, cx| i.set_text("and then", cx));
        c.submit(cx);
        assert_eq!(c.input.read(cx).text(), "and then");
        assert_eq!(c.lines.len(), 2);
        // Cut short, a step did not come off.
        c.hear(Event::Stopped, cx);
        assert!(matches!(
            &c.lines[0],
            Line::Step {
                went: Went::Badly,
                ..
            }
        ));
        assert!(c.free());
        cx.notify();
    });
    cx.run_until_parked();

    for (trouble, act) in [
        (Trouble::Limit, Act::Usage),
        (Trouble::Offline, Act::Again),
        (Trouble::Died(String::new()), Act::Again),
        (Trouble::SignedOut, Act::SignIn),
        (Trouble::TooLong, Act::NewChat),
    ] {
        chat.update(cx, |c, cx| {
            c.hear(Event::Failed(trouble.clone()), cx);
            let Some(Line::Note { text, wrong, acts }) = c.lines.last() else {
                panic!()
            };
            assert!(*wrong && *text == trouble.words() && acts[0] == act);
        });
    }
}

/// Ask the window something as the chat's Codex does, from another thread.
fn call(key: &str, tool: &str, args: Value) -> mpsc::Receiver<Value> {
    let (tx, rx) = mpsc::channel();
    let ask = json!({ "tool": tool, "args": args });
    let key = key.to_string();
    std::thread::spawn(move || {
        let said = link::reach(&key).unwrap().ask(&ask, |_| {});
        let _ = tx.send(said.unwrap_or_else(|e| json!({ "hung up": e.to_string() })));
    });
    rx
}

fn until<T>(
    cx: &mut VisualTestContext,
    mut done: impl FnMut(&mut VisualTestContext) -> Option<T>,
) -> T {
    let started = Instant::now();
    loop {
        if let Some(t) = done(cx) {
            return t;
        }
        assert!(started.elapsed() < Duration::from_secs(30), "never came");
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(50));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[gpui::test]
fn codex_may_use_the_window_while_it_answers_and_files_are_the_users_to_allow(
    cx: &mut TestAppContext,
) {
    let dir = link::tests::Scratch::new();
    let sample = &crate::samples::SAMPLES[0];
    let molecule = dir.0.join(sample.file);
    std::fs::write(&molecule, sample.bytes).unwrap();
    let (_, chat, cx) = open(cx);

    let inbox = Arc::<Inbox>::default();
    let (listener, key) = Listener::private(inbox.clone()).unwrap();
    let window = chat.read_with(cx, |c, _| c.window);
    let gate = chat.downgrade();
    let work = cx.update(|_, cx| {
        cx.spawn(async move |cx| remote::serve(window, inbox, Some(gate), cx).await)
    });
    let open = format!("open {}", molecule.display());

    // Nothing has been asked in the bar, so nothing is done for it.
    let said = call(&key, "run_command", json!({ "commands": [open] }));
    let said = until(cx, |_| said.try_recv().ok());
    assert_eq!(said["failed"], true);
    assert!(said["text"]
        .as_str()
        .unwrap()
        .contains("nothing is being asked"));

    chat.update(cx, |c, _| c.state = State::Working("Thinking", false));
    let said = call(&key, "run_command", json!({ "commands": [open] }));
    let said = until(cx, |_| said.try_recv().ok());
    assert!(said["failed"].is_null(), "{said}");

    // A file waits for the user, who may say no,
    let file = dir.0.join("out.pdb");
    let save = json!({ "commands": [format!("save {}", file.display())], "overwrite": true });
    let asked = |cx: &mut VisualTestContext| {
        chat.read_with(cx, |c, _| {
            c.saving.as_ref().map(|s| (s.path.clone(), s.over))
        })
    };
    let said = call(&key, "save_files", save.clone());
    assert_eq!(until(cx, asked), (file.clone(), false));
    assert!(!file.exists() && said.try_recv().is_err());
    cx.run_until_parked();
    click(cx, "chat-Don't save");
    let said = until(cx, |_| said.try_recv().ok());
    assert_eq!(said["failed"], true);
    assert!(said["text"].as_str().unwrap().contains("did not allow"));
    assert!(!file.exists());

    // or yes,
    let said = call(&key, "save_files", save.clone());
    until(cx, asked);
    cx.run_until_parked();
    click(cx, "chat-Save");
    let said = until(cx, |_| said.try_recv().ok());
    assert!(said["failed"].is_null(), "{said}");
    assert!(file.exists());

    // and is asked again before one is replaced, whatever Codex claims.
    std::fs::write(&file, "mine").unwrap();
    let said = call(&key, "save_files", save.clone());
    assert_eq!(until(cx, asked), (file.clone(), true));
    // Told to stop instead, it is a no.
    chat.update(cx, |c, cx| c.stop(cx));
    let said = until(cx, |_| said.try_recv().ok());
    assert_eq!(said["failed"], true);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine");
    let said = call(&key, "describe", json!({}));
    assert_eq!(until(cx, |_| said.try_recv().ok())["failed"], true);

    // The chat over, there is no way in left.
    drop((listener, work));
    assert!(link::reach(&key).is_none());
}
