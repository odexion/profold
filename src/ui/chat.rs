//! The chat bar along the foot of the window: a line to say in plain words
//! what the window should do, and over it, once something has been asked,
//! what came of it.
//!
//! Codex (`chat/codex.rs`) or Claude (`chat/claude.rs`) answers. Either is
//! given a key to this window alone, and the switch that lets other programs
//! in stays as the user has it.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui::{
    deferred, div, prelude::*, px, svg, Context, Entity, EventEmitter, Focusable, MouseButton,
    ScrollHandle, SharedString, Window, WindowHandle,
};
use serde_json::{json, Value};

use super::app::{divide, item, menu, remote, swallow};
use super::input::{InputEvent, TextInput};
use super::workspace::Workspace;
use crate::chat::chatgpt::{Accounts, Model, Who, USAGE};
use crate::chat::claude;
use crate::chat::codex::{Event, Setup, Talk, Trouble, Went};
use crate::connect::{self, Client};
use crate::link::{Inbox, Listener, Queue};
use crate::{settings, theme};

/// How tall the line is, and what is said under it.
const LINE: f32 = 44.;
/// A window narrower than this has the plan's line under the field.
const NARROW: f32 = 760.;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Agent {
    #[default]
    Codex,
    Claude,
}

impl Agent {
    fn label(self) -> &'static str {
        match self {
            Agent::Codex => "Codex",
            Agent::Claude => "Claude",
        }
    }
}

/// What is remembered of the bar, in `~/.profold/chat.json`.
#[derive(Clone, PartialEq, Debug, Default)]
struct Kept {
    agent: Agent,
    hidden: bool,
    /// The Codex model chosen, if one was.
    model: Option<String>,
    claude_model: Option<String>,
    /// That the ChatGPT plan is what is used has been said.
    welcomed: bool,
}

impl Kept {
    fn load() -> Kept {
        settings::file("chat.json")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str(&t).ok())
            .map(|v| Kept::from_json(&v))
            .unwrap_or_default()
    }

    fn from_json(v: &Value) -> Kept {
        Kept {
            agent: match v["agent"].as_str() {
                Some("claude") => Agent::Claude,
                _ => Agent::Codex,
            },
            hidden: v["hidden"] == true,
            model: v["model"].as_str().map(str::to_string),
            claude_model: v["claude_model"].as_str().map(str::to_string),
            welcomed: v["welcomed"] == true,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "agent": self.agent.label().to_lowercase(),
            "hidden": self.hidden,
            "model": self.model,
            "claude_model": self.claude_model,
            "welcomed": self.welcomed,
        })
    }

    fn save(&self) {
        let Some(path) = settings::file("chat.json") else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = serde_json::to_string_pretty(&self.to_json()).unwrap_or_default();
        let _ = settings::write_whole(&path, text.as_bytes());
    }
}

/// Something a line in the chat offers to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Act {
    /// Sign in with ChatGPT, as before or with an account new here.
    SignIn,
    Another,
    Usage,
    Again,
    GetCodex,
    GetClaude,
    /// Have Claude Code sign in, in the browser.
    SignInClaude,
    NewChat,
}

impl Act {
    fn label(self) -> &'static str {
        match self {
            Act::SignIn => "Continue with ChatGPT",
            Act::Another => "Use another account",
            Act::Usage => "Manage usage",
            Act::Again => "Try again",
            Act::GetCodex => "Get Codex ↗",
            Act::GetClaude => "Get Claude Code ↗",
            Act::SignInClaude => "Sign in to Claude",
            Act::NewChat => "New chat",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
enum Line {
    Asked(String),
    Said {
        id: String,
        text: String,
    },
    Step {
        id: String,
        text: String,
        went: Went,
    },
    Note {
        text: String,
        wrong: bool,
        acts: Vec<Act>,
    },
    /// Said once, after the first sign-in.
    Welcome,
}

#[derive(PartialEq, Debug)]
enum State {
    Idle,
    /// It is being answered: what it is about, and whether it was told to stop.
    Working(&'static str, bool),
    SigningIn,
    SigningOut,
}

/// A file Codex or Claude would write, for the user to allow or not.
struct Saving {
    path: PathBuf,
    /// There is one there already.
    over: bool,
    may: Option<bool>,
}

/// The bar has been put away, and the caret with it.
pub struct Hidden;

pub struct Chat {
    window: WindowHandle<Workspace>,
    input: Entity<TextInput>,
    kept: Kept,
    /// Whether what was said is shown over the line.
    open: bool,
    menu: bool,
    state: State,
    lines: Vec<Line>,
    scroll: ScrollHandle,
    saving: Option<Saving>,
    who: Option<Who>,
    before: Option<String>,
    models: Vec<Model>,
    model: Option<String>,
    /// The chats with either, and the line each reaches this window by.
    codex: Option<(Talk, Way)>,
    claude: Option<(claude::Talk, Way)>,
    /// Who was asked last.
    asked: Agent,
    cancel: Arc<AtomicBool>,
    /// The last question, to be asked again, or for the first time once
    /// signed in; and whether it is waiting for that.
    last: String,
    waiting: bool,
    /// Which chat this is, so that what an earlier one still says is let go.
    chat: usize,
}

impl EventEmitter<Hidden> for Chat {}

/// A way in to this window: the listening, and the doing. Dropped, it closes.
struct Way(
    #[allow(dead_code)] Listener,
    #[allow(dead_code)] gpui::Task<()>,
);

fn accounts() -> Option<Accounts> {
    match cfg!(test) {
        true => None,
        false => Accounts::here(),
    }
}

impl Chat {
    pub fn new(window: WindowHandle<Workspace>, cx: &mut Context<Self>) -> Chat {
        let input = cx.new(|cx| TextInput::new("Ask profold to…", cx));
        cx.subscribe(&input, |this, input, event, cx| match event {
            InputEvent::Submit => this.submit(cx),
            InputEvent::Cancel => {
                this.menu = false;
                this.open = false;
                cx.notify();
            }
            InputEvent::Up if input.read(cx).text().is_empty() && !this.last.is_empty() => {
                let last = this.last.clone();
                input.update(cx, |i, cx| i.set_text(last, cx));
            }
            _ => cx.notify(),
        })
        .detach();
        let mut this = Chat {
            window,
            input,
            kept: Kept::load(),
            open: false,
            menu: false,
            state: State::Idle,
            lines: Vec::new(),
            scroll: ScrollHandle::new(),
            saving: None,
            who: None,
            before: None,
            models: Vec::new(),
            model: None,
            codex: None,
            claude: None,
            asked: Agent::Codex,
            cancel: Arc::default(),
            last: String::new(),
            waiting: false,
            chat: 0,
        };
        this.look();
        this
    }

    /// See who is signed in.
    fn look(&mut self) {
        let accounts = accounts();
        self.who = accounts.as_ref().and_then(Accounts::who);
        self.before = accounts.as_ref().and_then(Accounts::before);
    }

    /// Show the bar with the caret in it, or, if that is how it is, put it
    /// away.
    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.input.read(cx).focus_handle(cx);
        if self.kept.hidden || !field.is_focused(window) {
            self.kept.hidden = false;
            window.focus(&field);
        } else {
            self.kept.hidden = true;
            cx.emit(Hidden);
        }
        self.kept.save();
        cx.notify();
    }

    fn hide(&mut self, cx: &mut Context<Self>) {
        self.menu = false;
        self.kept.hidden = true;
        self.kept.save();
        cx.emit(Hidden);
        cx.notify();
    }

    pub fn is_typed_in(&self, window: &Window, cx: &gpui::App) -> bool {
        self.input.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn take_caret(&self, window: &mut Window, cx: &gpui::App) {
        window.focus(&self.input.read(cx).focus_handle(cx));
    }

    fn choose(&mut self, agent: Agent, cx: &mut Context<Self>) {
        self.kept.agent = agent;
        self.kept.save();
        self.menu = false;
        cx.notify();
    }

    fn choose_model(&mut self, slug: String, cx: &mut Context<Self>) {
        if let Some((talk, _)) = &self.codex {
            talk.model(slug.clone());
        }
        self.model = Some(slug.clone());
        self.kept.model = Some(slug);
        self.kept.save();
        self.menu = false;
        cx.notify();
    }

    // -- asking --------------------------------------------------------------

    fn submit(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).text().trim().to_string();
        // One thing at a time; what is typed meanwhile stays in the field.
        if text.is_empty() || !self.free() {
            return;
        }
        self.input.update(cx, |i, cx| i.set_text("", cx));
        self.menu = false;
        self.open = true;
        self.last = text.clone();
        self.push(Line::Asked(text));
        match self.kept.agent {
            Agent::Codex => self.ask_codex(cx),
            Agent::Claude => self.ask_claude(cx),
        }
        cx.notify();
    }

    fn free(&self) -> bool {
        self.state == State::Idle
    }

    fn push(&mut self, line: Line) {
        self.lines.push(line);
        self.scroll.scroll_to_bottom();
    }

    fn note(&mut self, text: impl Into<String>, wrong: bool, acts: &[Act]) {
        self.push(Line::Note {
            text: text.into(),
            wrong,
            acts: acts.to_vec(),
        });
    }

    /// Put the last question to Codex, starting it if need be.
    fn ask_codex(&mut self, cx: &mut Context<Self>) {
        self.waiting = false;
        self.asked = Agent::Codex;
        self.state = State::Working("Thinking", false);
        if let Some((talk, _)) = &self.codex {
            talk.ask(self.last.clone());
            return;
        }
        let chat = self.chat;
        // Looking for it may ask the user's shell, which takes a moment.
        let found = cx.background_executor().spawn(async { find_codex() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if this.chat != chat {
                    return;
                }
                match found {
                    Err(e) => {
                        this.state = State::Idle;
                        let get = [Act::GetCodex, Act::Again];
                        this.note(format!("{e:#}"), true, &get);
                    }
                    Ok(_) if !this.who.as_ref().is_some_and(|w| w.plan) => {
                        this.state = State::Idle;
                        this.offer_sign_in();
                    }
                    Ok(setup) => {
                        if let Err(e) = this.begin(setup, cx) {
                            this.state = State::Idle;
                            this.note(format!("{e:#}"), true, &[Act::Again]);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn offer_sign_in(&mut self) {
        self.waiting = true;
        let mut acts = vec![Act::SignIn];
        let mut text = String::from(
            "Codex answers here on your own ChatGPT plan, Free included. No API key. You sign \
             in in your browser.",
        );
        if let Some(who) = &self.before {
            text += &format!(" Last time it was {who}.");
            acts.push(Act::Another);
        }
        self.note(text, false, &acts);
    }

    /// Start Codex on the last question, with a line to this window that
    /// ends when the chat does.
    fn begin(&mut self, mut setup: Setup, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let (way, key) = self.way(cx)?;
        setup.key = key;
        let events = Arc::<Queue<Event>>::default();
        let model = self.kept.model.clone();
        let talk = Talk::start(setup, model, events.clone());
        talk.ask(self.last.clone());
        self.codex = Some((talk, way));
        self.follow(events, cx);
        Ok(())
    }

    /// A way in to this window for the bar's own use, and the key to it.
    fn way(&self, cx: &mut Context<Self>) -> anyhow::Result<(Way, String)> {
        let inbox = Arc::<Inbox>::default();
        let (listener, key) = Listener::private(inbox.clone())?;
        let (window, gate) = (self.window, cx.weak_entity());
        let work = cx.spawn(async move |_, cx| remote::serve(window, inbox, Some(gate), cx).await);
        Ok((Way(listener, work), key))
    }

    /// Show what comes of it, as it comes.
    fn follow(&mut self, events: Arc<Queue<Event>>, cx: &mut Context<Self>) {
        let chat = self.chat;
        cx.spawn(async move |this, cx| loop {
            let event = events.next().await;
            let on = this.update(cx, |this, cx| {
                let on = this.chat == chat;
                if on {
                    this.hear(event, cx);
                    cx.notify();
                }
                on
            });
            if !on.unwrap_or(false) {
                return;
            }
        })
        .detach();
    }

    fn hear(&mut self, event: Event, _: &mut Context<Self>) {
        // Read from the end, it follows the end; scrolled up, it stays.
        let at_end = self.scroll.offset().y <= -self.scroll.max_offset().height + px(24.);
        match event {
            Event::Doing(what) => {
                if let State::Working(now, _) = &mut self.state {
                    *now = what;
                }
            }
            Event::Text { id, text, whole } => {
                let there = self.lines.iter_mut().rev().find_map(|l| match l {
                    Line::Said { id: i, text } if *i == id => Some(text),
                    _ => None,
                });
                match there {
                    Some(so_far) if whole => *so_far = text,
                    Some(so_far) => so_far.push_str(&text),
                    None if text.is_empty() => {}
                    None => self.lines.push(Line::Said { id, text }),
                }
            }
            Event::Step { id, text, went } => {
                let there = self.lines.iter_mut().rev().find_map(|l| match l {
                    Line::Step { id: i, went, .. } if *i == id => Some(went),
                    _ => None,
                });
                match there {
                    Some(now) => *now = went,
                    None if text.is_empty() => {}
                    None => self.lines.push(Line::Step { id, text, went }),
                }
            }
            Event::Note(text) => self.note(text, false, &[]),
            Event::Models(all, model) => {
                self.models = all;
                self.model = Some(model);
            }
            Event::Done => self.over(),
            Event::Stopped => {
                self.over();
                self.note("Stopped.", false, &[]);
            }
            Event::Failed(trouble) => {
                self.over();
                self.look();
                match trouble {
                    Trouble::SignedOut | Trouble::NoPlan => {
                        self.waiting = true;
                        self.note(trouble.words(), true, &[Act::SignIn, Act::Another]);
                    }
                    _ => {
                        let acts: &[Act] = match trouble {
                            Trouble::Limit => &[Act::Usage, Act::Again],
                            Trouble::NotAllowed => &[Act::Usage],
                            Trouble::TooLong => &[Act::NewChat],
                            Trouble::ClaudeSignedOut => &[Act::SignInClaude, Act::Again],
                            _ => &[Act::Again],
                        };
                        self.note(trouble.words(), true, acts);
                    }
                }
            }
        }
        if at_end {
            self.scroll.scroll_to_bottom();
        }
    }

    /// Nothing is being answered any more. A step cut short did not come off.
    fn over(&mut self) {
        self.state = State::Idle;
        self.saving = None;
        for line in &mut self.lines {
            if let Line::Step { went, .. } = line {
                if *went == Went::Going {
                    *went = Went::Badly;
                }
            }
        }
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        match &mut self.state {
            State::Working(_, told) => {
                *told = true;
                if let Some(s) = &mut self.saving {
                    s.may = Some(false);
                }
                match (self.asked, &self.codex, &self.claude) {
                    (Agent::Codex, Some((talk, _)), _) => talk.stop(),
                    (Agent::Claude, _, Some((talk, _))) => talk.stop(),
                    // Still being looked for.
                    _ => self.end_chat(),
                }
            }
            State::SigningIn => self.cancel.store(true, Ordering::SeqCst),
            _ => {}
        }
        cx.notify();
    }

    /// Whether who answers may use the window now: while it answers, and not once
    /// it is told to stop.
    pub fn lets_in(&self) -> bool {
        matches!(self.state, State::Working(_, false))
    }

    /// Ask the user about a file; the answer comes by `may_save`.
    pub fn ask_to_save(&mut self, path: PathBuf, over: bool, cx: &mut Context<Self>) {
        self.saving = Some(Saving {
            path,
            over,
            may: None,
        });
        self.kept.hidden = false;
        self.open = true;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The user's answer, once there is one. A question taken back is a no.
    pub fn may_save(&mut self, cx: &mut Context<Self>) -> Option<bool> {
        let Some(saving) = &self.saving else {
            return Some(false);
        };
        let may = saving.may?;
        self.saving = None;
        cx.notify();
        Some(may)
    }

    pub fn stop_asking_to_save(&mut self, cx: &mut Context<Self>) {
        self.saving = None;
        cx.notify();
    }

    /// End the chats and their lines to the window. What was said stays.
    fn end_chat(&mut self) {
        self.chat += 1;
        self.codex = None;
        self.claude = None;
        self.waiting = false;
        self.over();
    }

    fn new_chat(&mut self, cx: &mut Context<Self>) {
        self.end_chat();
        self.lines.clear();
        self.open = false;
        cx.notify();
    }

    // -- the account ---------------------------------------------------------

    fn sign_in(&mut self, another: bool, cx: &mut Context<Self>) {
        let Some(accounts) = accounts() else { return };
        if !self.free() {
            return;
        }
        let waiting = self.waiting;
        self.end_chat();
        self.waiting = waiting;
        self.state = State::SigningIn;
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let (tell, told) = std::sync::mpsc::channel();
        let work = cx.background_executor().spawn(async move {
            accounts.sign_in(another, &cancel, |address| {
                let _ = tell.send(address);
            })
        });
        cx.spawn(async move |this, cx| {
            // The address comes from the other thread, once it is listening.
            for _ in 0..200 {
                if let Ok(address) = told.try_recv() {
                    let _ = cx.update(|cx| cx.open_url(&address));
                    break;
                }
                let pause = std::time::Duration::from_millis(25);
                cx.background_executor().timer(pause).await;
            }
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                this.state = State::Idle;
                this.look();
                match done {
                    Ok(true) => {
                        this.come_back(cx);
                        if !this.kept.welcomed {
                            this.kept.welcomed = true;
                            this.kept.save();
                            this.push(Line::Welcome);
                        }
                        if this.waiting && !this.last.is_empty() {
                            this.ask_codex(cx);
                        }
                    }
                    Ok(false) => this.note(Trouble::NoPlan.words(), true, &[Act::SignIn]),
                    Err(e) => {
                        let e = format!("{e:#}");
                        let mut said = e.chars();
                        let first = said.next().into_iter().flat_map(char::to_uppercase);
                        let text = first.chain(said).collect::<String>() + ".";
                        this.note(text, true, &[Act::SignIn, Act::Another]);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sign_out(&mut self, cx: &mut Context<Self>) {
        let Some(accounts) = accounts() else { return };
        self.menu = false;
        self.end_chat();
        self.state = State::SigningOut;
        let work = cx
            .background_executor()
            .spawn(async move { accounts.sign_out() });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                this.state = State::Idle;
                this.look();
                this.models.clear();
                this.open = true;
                match done {
                    Ok(true) => this.note("Signed out of ChatGPT.", false, &[]),
                    Ok(false) => this.note(
                        "Signed out here, but ChatGPT could not be told. You can disconnect \
                         profold in ChatGPT's settings.",
                        true,
                        &[Act::Usage],
                    ),
                    Err(e) => this.note(format!("{e:#}"), true, &[]),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // -- Claude --------------------------------------------------------------

    /// Put the last question to Claude, looking for it first if need be.
    fn ask_claude(&mut self, cx: &mut Context<Self>) {
        self.waiting = false;
        self.asked = Agent::Claude;
        self.state = State::Working("Thinking", false);
        if let Some((talk, _)) = &self.claude {
            talk.ask(self.last.clone());
            return;
        }
        let chat = self.chat;
        let found = cx.background_executor().spawn(async { find_claude() });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if this.chat != chat {
                    return;
                }
                let begun = match found {
                    Err(e) => Err((e, vec![Act::GetClaude, Act::Again])),
                    Ok(setup) => this
                        .begin_claude(setup, cx)
                        .map_err(|e| (e, vec![Act::Again])),
                };
                if let Err((e, acts)) = begun {
                    this.state = State::Idle;
                    this.note(format!("{e:#}"), true, &acts);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_claude(
        &mut self,
        mut setup: claude::Setup,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<()> {
        let (way, key) = self.way(cx)?;
        setup.key = key;
        let events = Arc::<Queue<Event>>::default();
        let talk = claude::Talk::start(setup, self.claude_model().into(), events.clone());
        talk.ask(self.last.clone());
        self.claude = Some((talk, way));
        self.follow(events, cx);
        Ok(())
    }

    fn claude_model(&self) -> &'static str {
        let kept = self.kept.claude_model.as_deref();
        let known = claude::MODELS.iter().find(|(m, _)| Some(*m) == kept);
        known.unwrap_or(&claude::MODELS[0]).0
    }

    fn choose_claude_model(&mut self, model: &'static str, cx: &mut Context<Self>) {
        if let Some((talk, _)) = &self.claude {
            talk.model(model.into());
        }
        self.kept.claude_model = Some(model.into());
        self.kept.save();
        self.menu = false;
        cx.notify();
    }

    /// Have Claude Code sign the user in, and then ask it again.
    fn sign_in_claude(&mut self, cx: &mut Context<Self>) {
        if !self.free() {
            return;
        }
        self.state = State::SigningIn;
        self.cancel = Arc::default();
        let (cancel, chat) = (self.cancel.clone(), self.chat);
        let work = cx
            .background_executor()
            .spawn(async move { sign_in_claude(&cancel) });
        cx.spawn(async move |this, cx| {
            let done = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.chat != chat {
                    return;
                }
                this.state = State::Idle;
                match done {
                    Ok(true) => {
                        this.come_back(cx);
                        if this.kept.agent == Agent::Claude && !this.last.is_empty() {
                            this.ask_claude(cx);
                        }
                    }
                    Ok(false) => this.note("Not signed in.", false, &[Act::SignInClaude]),
                    Err(e) => this.note(
                        format!("{e:#}. You can also run `claude auth login` in a terminal."),
                        true,
                        &[Act::SignInClaude, Act::Again],
                    ),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Back from the browser, to where it was asked.
    fn come_back(&self, cx: &mut Context<Self>) {
        cx.activate(true);
        let window = self.window;
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, w, _| w.activate_window());
        });
    }

    fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::SignIn => self.sign_in(false, cx),
            Act::Another => self.sign_in(true, cx),
            Act::Usage => cx.open_url(USAGE),
            Act::GetCodex => cx.open_url(Client::Codex.site()),
            Act::GetClaude => cx.open_url(Client::ClaudeCode.site()),
            Act::NewChat => self.new_chat(cx),
            Act::SignInClaude => self.sign_in_claude(cx),
            Act::Again if self.free() => match self.kept.agent {
                Agent::Codex => self.ask_codex(cx),
                Agent::Claude => self.ask_claude(cx),
            },
            Act::Again => {}
        }
        cx.notify();
    }
}

/// Codex and what it is started with, but for the key.
fn find_codex() -> anyhow::Result<Setup> {
    if cfg!(test) {
        anyhow::bail!("Codex does not seem to be installed");
    }
    let home = || anyhow::anyhow!("there is no home folder");
    Ok(Setup {
        program: connect::program("codex", Client::Codex)?,
        path: connect::search_path().clone(),
        home: settings::file("codex").ok_or_else(home)?,
        profold: connect::own_path()?,
        key: String::new(),
        accounts: Accounts::here().ok_or_else(home)?,
    })
}

/// Claude Code and what it is started with, but for the key.
fn find_claude() -> anyhow::Result<claude::Setup> {
    if cfg!(test) {
        anyhow::bail!("Claude Code does not seem to be installed");
    }
    let home = || anyhow::anyhow!("there is no home folder");
    Ok(claude::Setup {
        program: connect::program("claude", Client::ClaudeCode)?,
        path: connect::search_path().clone(),
        home: settings::file("claude").ok_or_else(home)?,
        profold: connect::own_path()?,
        key: String::new(),
    })
}

fn sign_in_claude(cancel: &AtomicBool) -> anyhow::Result<bool> {
    if cfg!(test) {
        return Ok(true);
    }
    let program = connect::program("claude", Client::ClaudeCode)?;
    claude::sign_in(&program, connect::search_path(), cancel)
}

// -- how it looks ------------------------------------------------------------

/// They write Markdown now and then, told not to or not.
fn bare(text: &str) -> String {
    text.trim().replace("**", "").replace('`', "")
}

fn small(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(10.5))
        .line_height(px(15.))
        .text_color(theme::muted())
        .child(text.into())
}

fn link(id: impl Into<gpui::ElementId>, text: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || format!("chat-{text}"))
        .flex_none()
        .px(px(7.))
        .py(px(3.))
        .rounded(px(6.))
        .text_size(px(10.5))
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sunken()).text_color(theme::ink()))
        .child(text)
}

fn button(id: impl Into<gpui::ElementId>, text: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || format!("chat-{text}"))
        .flex()
        .flex_none()
        .items_center()
        .gap(px(7.))
        .px(px(11.))
        .py(px(5.))
        .rounded(px(7.))
        .bg(theme::ink())
        .text_color(theme::paper())
        .text_size(px(11.))
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(text)
}

fn logo(color: gpui::Hsla) -> impl IntoElement {
    svg()
        .path("icons/chatgpt.svg")
        .flex_none()
        .size(px(14.))
        .text_color(color)
}

impl Chat {
    fn acts(&self, at: usize, acts: &[Act], cx: &mut Context<Self>) -> impl IntoElement {
        // Only the last line's still hold.
        let live = at + 1 == self.lines.len() && self.free();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.))
            .children(acts.iter().filter(|_| live).map(|&act| {
                let id = ("act", at * 16 + act as usize);
                let go = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| this.act(act, cx));
                match act {
                    Act::SignIn => div()
                        .id(id)
                        .debug_selector(|| "chat-sign-in".into())
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded(px(7.))
                        .bg(match theme::dark() {
                            true => gpui::white(),
                            false => gpui::black(),
                        })
                        .text_color(match theme::dark() {
                            true => gpui::black(),
                            false => gpui::white(),
                        })
                        .text_size(px(11.5))
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .child(logo(match theme::dark() {
                            true => gpui::black(),
                            false => gpui::white(),
                        }))
                        .child(act.label())
                        .on_click(go),
                    act => link(id, act.label()).on_click(go),
                }
            }))
    }

    fn line(&self, i: usize, line: &Line, cx: &mut Context<Self>) -> gpui::AnyElement {
        match line {
            // Each column settles the width of the next, as below.
            Line::Asked(text) => div()
                .flex()
                .flex_col()
                .pt(px(if i == 0 { 0. } else { 6. }))
                .w_full()
                .pl(px(96.))
                .child(
                    div().w_full().flex().flex_col().items_end().child(
                        div()
                            .debug_selector(|| format!("chat-words-{i}"))
                            .max_w_full()
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(9.))
                            .bg(theme::sunken())
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(theme::ink())
                            .child(text.clone()),
                    ),
                )
                .into_any_element(),
            Line::Said { text, .. } => {
                let copy = bare(text);
                let last = i + 1 == self.lines.len() && self.free();
                // Columns of a set width, and no row with the button in it:
                // else its height is taken before the words are wrapped.
                div()
                    .relative()
                    .w_full()
                    .flex()
                    .flex_col()
                    .when(last, |d| d.pr(px(48.)))
                    .child(
                        div()
                            .debug_selector(|| format!("chat-words-{i}"))
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .text_color(theme::text())
                            .child(copy.clone()),
                    )
                    .when(last, |d| {
                        d.child(div().absolute().right_0().bottom_0().child(
                            link(("copy", i), "Copy").on_click(move |_, _, cx| {
                                let copy = gpui::ClipboardItem::new_string(copy.clone());
                                cx.write_to_clipboard(copy);
                            }),
                        ))
                    })
                    .into_any_element()
            }
            Line::Step { text, went, .. } => div()
                .relative()
                .w_full()
                .flex()
                .flex_col()
                .pl(px(16.))
                .text_size(px(10.5))
                .line_height(px(15.))
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .text_color(match went {
                            Went::Badly => theme::danger(),
                            _ => theme::faint(),
                        })
                        .child(match went {
                            Went::Going => "·",
                            Went::Well => "✓",
                            Went::Badly => "×",
                        }),
                )
                .child(
                    div()
                        .debug_selector(|| format!("chat-words-{i}"))
                        .font_family(theme::MONO)
                        .text_color(theme::muted())
                        .line_clamp(2)
                        .child(text.clone()),
                )
                .into_any_element(),
            Line::Note { text, wrong, acts } => div()
                .flex()
                .flex_col()
                .w_full()
                .gap(px(6.))
                .child(
                    div()
                        .debug_selector(|| format!("chat-words-{i}"))
                        .text_size(px(11.5))
                        .line_height(px(17.))
                        .text_color(match wrong {
                            true => theme::danger(),
                            false => theme::muted(),
                        })
                        .child(text.clone()),
                )
                .child(self.acts(i, acts, cx))
                .into_any_element(),
            Line::Welcome => div()
                .debug_selector(|| "chat-welcome".into())
                .flex()
                .gap(px(10.))
                .p(px(12.))
                .rounded(px(9.))
                .border_1()
                .border_color(theme::border())
                .child(logo(theme::ink()))
                .child(
                    div()
                        .debug_selector(|| format!("chat-words-{i}"))
                        .flex()
                        .flex_col()
                        .items_start()
                        .flex_1()
                        .min_w_0()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::ink())
                                .child("You're using your ChatGPT plan"),
                        )
                        .child(
                            small(
                                "What you ask Codex here counts towards your ChatGPT plan's \
                                 usage, which you can see and manage in ChatGPT's settings.",
                            )
                            .text_size(px(11.)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .pt(px(4.))
                                .gap(px(4.))
                                .child(button(("got-it", i), "Got it").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.lines.retain(|l| *l != Line::Welcome);
                                        cx.notify();
                                    },
                                )))
                                .child(
                                    link(("welcome-usage", i), "Manage usage")
                                        .on_click(|_, _, cx| cx.open_url(USAGE)),
                                ),
                        ),
                )
                .into_any_element(),
        }
    }

    /// What would be written, and the user's say in it.
    fn save_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let saving = self.saving.as_ref().filter(|s| s.may.is_none())?;
        let answer = |may: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, cx| {
                if let Some(s) = &mut this.saving {
                    s.may = Some(may);
                }
                cx.notify();
            })
        };
        let (yes, no) = (answer(true), answer(false));
        Some(
            div()
                .debug_selector(|| "chat-saving".into())
                .flex()
                .flex_col()
                .items_start()
                .gap(px(5.))
                .p(px(10.))
                .rounded(px(9.))
                .border_1()
                .border_color(match saving.over {
                    true => theme::danger(),
                    false => theme::border(),
                })
                .child(div().text_size(px(11.5)).text_color(theme::ink()).child(
                    match saving.over {
                        true => "Replace this? There is one there already.".to_string(),
                        false => format!("{} wants to save a file:", self.asked.label()),
                    },
                ))
                .child(
                    div()
                        .font_family(theme::MONO)
                        .text_size(px(10.5))
                        .line_height(px(15.))
                        .text_color(theme::muted())
                        .child(saving.path.display().to_string()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .pt(px(3.))
                        .child(
                            button("may-save", if saving.over { "Replace" } else { "Save" })
                                .on_click(yes),
                        )
                        .child(link("may-not-save", "Don't save").on_click(no)),
                ),
        )
    }

    fn working(&self) -> Option<String> {
        match self.state {
            State::Working(_, true) => Some("Stopping…".into()),
            _ if self.saving.is_some() => None,
            State::Working(what, _) => Some(format!("{what}…")),
            State::SigningIn => Some("Waiting for you to sign in, in your browser…".into()),
            State::SigningOut => Some("Signing out…".into()),
            State::Idle => None,
        }
    }

    /// What was asked and what came of it, `tall` high in a window so wide.
    fn thread(&self, window: gpui::Pixels, tall: f32, cx: &mut Context<Self>) -> impl IntoElement {
        // Told in pixels: a share of the window, held to a most, would have
        // the lines wrapped to one width and given the height of another.
        let wide = window.min(px(760.));
        let lines: Vec<_> = self
            .lines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                div()
                    .debug_selector(|| format!("chat-line-{i}"))
                    .w(wide - px(32.))
                    .flex()
                    .flex_col()
                    .child(self.line(i, l, cx))
            })
            .collect();
        div()
            .id("chat-thread")
            .debug_selector(|| "chat-thread".into())
            .relative()
            .h(px(tall))
            .bg(theme::surface())
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .id("chat-lines")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.))
                            .w(wide)
                            .mx_auto()
                            .px(px(16.))
                            .pt(px(30.))
                            .pb(px(12.))
                            .children(lines)
                            .children(self.save_card(cx))
                            .children(self.working().map(small)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .right(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(theme::surface())
                    .when(self.free() && !self.lines.is_empty(), |d| {
                        d.child(
                            link("new-chat", "New chat")
                                .on_click(cx.listener(|this, _, _, cx| this.new_chat(cx))),
                        )
                    })
                    .child(
                        link("fold-chat", "Close").on_click(cx.listener(|this, _, _, cx| {
                            this.open = false;
                            cx.notify();
                        })),
                    ),
            )
    }

    fn uses_plan(&self) -> bool {
        self.kept.agent == Agent::Codex && self.who.as_ref().is_some_and(|w| w.plan)
    }

    fn plan(&self) -> impl IntoElement {
        div()
            .debug_selector(|| "chat-plan".into())
            .flex()
            .flex_none()
            .items_center()
            .child(small("Using ChatGPT plan ·"))
            .child(
                link("manage-usage", "Manage usage")
                    .px(px(4.))
                    .on_click(|_, _, cx| cx.open_url(USAGE)),
            )
    }

    fn agent_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let agent = |id: &'static str, agent: Agent, what: &str| {
            item(
                id,
                format!("{} {what}", agent.label()),
                self.kept.agent == agent,
            )
            .on_click(cx.listener(move |this, _, _, cx| this.choose(agent, cx)))
        };
        let rows = [
            agent("chat-codex", Agent::Codex, "· your ChatGPT plan"),
            agent("chat-claude", Agent::Claude, "· your Claude Code"),
        ];
        let codex = self.kept.agent == Agent::Codex;
        let mut list = menu(230.)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = false;
                cx.notify();
            }))
            .children(rows);
        if codex && !self.models.is_empty() {
            list = list
                .child(divide())
                .children(self.models.iter().enumerate().map(|(i, m)| {
                    let slug = m.slug.clone();
                    let on = self.model.as_ref() == Some(&m.slug);
                    item(("chat-model", i), m.name.clone(), on).on_click(
                        cx.listener(move |this, _, _, cx| this.choose_model(slug.clone(), cx)),
                    )
                }));
        }
        if !codex {
            let now = self.claude_model();
            list = list
                .child(divide())
                .children(claude::MODELS.map(|(model, name)| {
                    item(model, name.into(), now == model).on_click(
                        cx.listener(move |this, _, _, cx| this.choose_claude_model(model, cx)),
                    )
                }));
        }
        if let (true, Some(who)) = (codex, &self.who) {
            let name = who.email.clone().unwrap_or("ChatGPT".into());
            list = list
                .child(divide())
                .child(small(name).px(px(9.)).py(px(3.)))
                .child(
                    item("chat-sign-out", "Sign out of ChatGPT".into(), false)
                        .on_click(cx.listener(|this, _, _, cx| this.sign_out(cx))),
                );
        }
        list.child(divide()).child(
            item(
                "chat-hide",
                format!("Hide this bar  {}", theme::keys("⌘J")),
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| this.hide(cx))),
        )
    }

    fn agent_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .relative()
            .flex_none()
            .child(
                div()
                    .id("chat-agent")
                    .debug_selector(|| "chat-agent".into())
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .text_size(px(11.5))
                    .text_color(theme::text())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::sunken()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu = !this.menu;
                        cx.notify();
                    }))
                    .child(format!("{} ▾", self.kept.agent.label())),
            )
            .when(self.menu, |d| {
                d.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            gpui::anchored()
                                .anchor(gpui::Corner::BottomLeft)
                                .offset(gpui::point(px(0.), px(-6.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(self.agent_menu(cx).relative().top_0().left_0()),
                        )
                        .with_priority(3),
                    ),
                )
            })
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.kept.hidden {
            return div();
        }
        let size = window.viewport_size();
        let narrow = size.width < px(NARROW);
        let open = self.open && !(self.lines.is_empty() && self.free());
        let height = f32::from(size.height);
        // Beside the panel it takes its room from the view, once; under the
        // view, the panel is right above, and is covered instead.
        let over = theme::vertical();
        let tall = match over {
            true => theme::band_height().clamp(140., (height * 0.4).max(140.)),
            false => (height * 0.3).clamp(130., 260.),
        };
        let stop = matches!(self.state, State::Working(_, false) | State::SigningIn);
        let ready = self.free() && !self.input.read(cx).text().trim().is_empty();
        let focused = self.is_typed_in(window, cx);

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .text_color(theme::text())
            .on_mouse_down(MouseButton::Left, swallow)
            .when(open && !over, |d| {
                d.child(self.thread(size.width, tall, cx))
            })
            .when(open && over, |d| {
                d.child(
                    div().absolute().top(px(-tall)).left_0().w_full().child(
                        deferred(
                            div()
                                .occlude()
                                .w(size.width)
                                .shadow_lg()
                                .child(self.thread(size.width, tall, cx)),
                        )
                        .with_priority(1),
                    ),
                )
            })
            .child(
                div()
                    .debug_selector(|| "chat-bar".into())
                    .flex()
                    .flex_col()
                    .bg(theme::surface())
                    .border_t_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .h(px(LINE))
                            .px(px(10.))
                            .child(self.agent_button(cx))
                            .child(
                                div()
                                    .debug_selector(|| "chat-field".into())
                                    .flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .h(px(28.))
                                    .px(px(10.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(match focused {
                                        true => theme::border_focus(),
                                        false => theme::border(),
                                    })
                                    .bg(theme::paper())
                                    .text_size(px(12.))
                                    .child(self.input.clone()),
                            )
                            .when(!self.open && !self.lines.is_empty(), |d| {
                                d.child(link("unfold-chat", "Show").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.open = true;
                                        this.scroll.scroll_to_bottom();
                                        cx.notify();
                                    },
                                )))
                            })
                            .child(match stop {
                                true => button(
                                    "chat-stop",
                                    match self.state {
                                        State::SigningIn => "Cancel",
                                        _ => "Stop",
                                    },
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                                false => button("chat-ask", "Ask")
                                    .when(!ready, |d| d.opacity(0.3))
                                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                            })
                            .when(self.uses_plan() && !narrow, |d| d.child(self.plan())),
                    )
                    .when(self.uses_plan() && narrow, |d| {
                        d.child(div().flex().justify_center().pb(px(5.)).child(self.plan()))
                    }),
            )
    }
}

#[cfg(test)]
#[path = "chat_tests.rs"]
mod tests;
