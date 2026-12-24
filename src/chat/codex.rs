//! Codex behind the chat bar: the user's own `codex app-server`, talked to
//! in lines of JSON over its standard input and output.
//!
//! It is started for this one chat, with a home of its own in
//! `~/.profold/codex`, so that neither the user's Codex settings nor their
//! other servers come into it. All it is given is profold's tools, and the
//! key to this window alone. It has no shell, writes no files, and whatever
//! it asks leave for is refused.
//!
//! OpenAI calls the app-server experimental, so what is not understood is
//! passed over.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::chatgpt::{Accounts, Model, Without};
use crate::link::{self, Queue};

/// How long a request of ours is given, and an answer that has been stopped.
const ANSWERED: Duration = Duration::from_secs(45);
const STOPPING: Duration = Duration::from_secs(5);

/// Parts of Codex that have no place here.
const WITHOUT: [&str; 25] = [
    "apps",
    "auth_elicitation",
    "browser_use",
    "browser_use_external",
    "computer_use",
    "goals",
    "hooks",
    "image_generation",
    "in_app_browser",
    "memories",
    "multi_agent",
    "plugin_sharing",
    "plugins",
    "remote_plugin",
    "shell_snapshot",
    "shell_tool",
    "skill_mcp_dependency_install",
    "skill_search",
    "sleep_tool",
    "tool_suggest",
    "unbounded_connection_retries",
    "unified_exec",
    "view_image",
    "workspace_dependencies",
    "worktrees",
];

/// What whoever answers in the bar is told of its part.
pub(super) const PART: &str =
    "You are the assistant inside profold, a molecular viewer. The user types to you \
    in a small bar under the picture and watches the window do what you decide, so act with the \
    profold tools rather than explaining how it is done, and work only through them. You have no \
    shell and no files of your own. Answer in one to three short sentences of plain text, with no \
    Markdown, headings or tables, and with units on every number. Ask a question only if you \
    cannot go on without its answer. Save a file only when the user asks for one, under the name \
    and folder they give, or in ~/Downloads; profold asks them before it writes. If they refuse, \
    leave it at that.";

/// How Codex is started, and what for.
#[derive(Clone)]
pub struct Setup {
    pub program: PathBuf,
    pub path: OsString,
    /// Its home, which is not the user's own.
    pub home: PathBuf,
    /// This profold, to be its tools, and the key to this window.
    pub profold: String,
    pub key: String,
    pub accounts: Accounts,
}

/// Why there is no answer, from Codex or from Claude.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    SignedOut,
    NoPlan,
    /// The plan has no more to give for now.
    Limit,
    /// The account may not use its plan here.
    NotAllowed,
    Busy,
    Offline,
    TooLong,
    /// Claude Code has no login, or an old one.
    ClaudeSignedOut,
    /// Codex stopped, and what it said last.
    Died(String),
    Other(String),
}

impl Trouble {
    pub fn words(&self) -> String {
        match self {
            Trouble::SignedOut => "You are signed out of ChatGPT.".into(),
            Trouble::NoPlan => {
                "profold is not allowed to use your ChatGPT plan yet. Continue with ChatGPT and \
                 allow it."
                    .into()
            }
            Trouble::Limit => {
                "Your ChatGPT plan has reached a usage limit. When it resets is in ChatGPT's \
                 settings."
                    .into()
            }
            Trouble::NotAllowed => {
                "ChatGPT does not let this account, or this place, use its plan in other apps."
                    .into()
            }
            Trouble::Busy => "ChatGPT is busy. Try again in a little while.".into(),
            Trouble::Offline => {
                "ChatGPT could not be reached. Are you connected to the internet?".into()
            }
            Trouble::TooLong => "This chat has grown too long. Start a new one.".into(),
            Trouble::ClaudeSignedOut => {
                "Claude Code is signed out. Sign in to it in your browser, on Claude's own page."
                    .into()
            }
            Trouble::Died(said) if said.is_empty() => "Codex stopped unexpectedly.".into(),
            Trouble::Died(said) => format!("Codex stopped unexpectedly: {said}"),
            Trouble::Other(why) => why.clone(),
        }
    }
}

impl From<Without> for Trouble {
    fn from(w: Without) -> Trouble {
        match w {
            Without::SignedOut => Trouble::SignedOut,
            Without::NoPlan => Trouble::NoPlan,
            Without::Offline => Trouble::Offline,
            Without::Other(why) => Trouble::Other(why),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Went {
    Going,
    Well,
    Badly,
}

/// What comes of a question, as it comes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// What it is about, for want of anything to show.
    Doing(&'static str),
    /// More of a message, or, `whole`, all of it.
    Text {
        id: String,
        text: String,
        whole: bool,
    },
    /// A tool of profold's called, and how that goes.
    Step {
        id: String,
        text: String,
        went: Went,
    },
    /// Something the user should know.
    Note(&'static str),
    Models(Vec<Model>, String),
    Done,
    Stopped,
    Failed(Trouble),
}

enum Do {
    Ask(String),
    Stop,
    Model(String),
    /// Forget the chat, and end.
    Close,
    /// A line from the Codex started that many times ago, or its end.
    Said(u64, Value),
    Ended(u64),
}

/// A chat with Codex, which goes on on a thread of its own.
pub struct Talk(mpsc::Sender<Do>);

impl Talk {
    pub fn start(setup: Setup, model: Option<String>, out: Arc<Queue<Event>>) -> Talk {
        let (tx, rx) = mpsc::channel();
        let desk = Desk {
            setup,
            model,
            models: None,
            out,
            rx,
            tx: tx.clone(),
            later: VecDeque::new(),
            started: 0,
            running: None,
            thread: None,
            stop: false,
        };
        std::thread::spawn(move || desk.serve());
        Talk(tx)
    }

    pub fn ask(&self, text: String) {
        let _ = self.0.send(Do::Ask(text));
    }

    /// Stop the answer under way.
    pub fn stop(&self) {
        let _ = self.0.send(Do::Stop);
    }

    /// Have another model answer from here on.
    pub fn model(&self, slug: String) {
        let _ = self.0.send(Do::Model(slug));
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.0.send(Do::Close);
    }
}

/// Codex, running.
struct Running {
    child: Child,
    to: Option<ChildStdin>,
    /// The token it was started with, which it cannot be given another of.
    token: String,
    asked: u64,
    /// The last thing it complained of.
    complaint: Arc<Mutex<String>>,
}

impl Drop for Running {
    /// It ends by itself once nobody talks to it, and takes what it started
    /// with it; it is given a moment for that.
    fn drop(&mut self) {
        self.to = None;
        let started = Instant::now();
        while started.elapsed() < Duration::from_millis(1500) {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Why something was not seen through.
enum Cut {
    Stopped,
    Closed,
    Trouble(Trouble),
}

impl From<Trouble> for Cut {
    fn from(t: Trouble) -> Cut {
        Cut::Trouble(t)
    }
}

struct Desk {
    setup: Setup,
    model: Option<String>,
    models: Option<Vec<Model>>,
    out: Arc<Queue<Event>>,
    rx: mpsc::Receiver<Do>,
    tx: mpsc::Sender<Do>,
    /// What came while something else was waited for.
    later: VecDeque<Value>,
    /// How many times Codex has been started.
    started: u64,
    running: Option<Running>,
    thread: Option<String>,
    stop: bool,
}

impl Desk {
    fn serve(mut self) {
        while let Ok(what) = self.rx.recv() {
            match what {
                Do::Ask(text) => {
                    self.stop = false;
                    match self.answer(&text) {
                        Ok(()) => self.out.push(Event::Done),
                        Err(Cut::Stopped) => self.out.push(Event::Stopped),
                        Err(Cut::Trouble(t)) => self.out.push(Event::Failed(t)),
                        Err(Cut::Closed) => break,
                    }
                }
                Do::Close => break,
                Do::Model(slug) => self.model = Some(slug),
                Do::Ended(n) if n == self.started => self.running = None,
                Do::Said(n, v) if n == self.started => self.refuse(&v),
                Do::Stop | Do::Said(..) | Do::Ended(_) => {}
            }
        }
        // A chat put away is not kept.
        if let (Some(_), Some(id)) = (&self.running, self.thread.clone()) {
            self.send("thread/delete", json!({ "threadId": id }));
        }
    }

    /// See a question through to its answer.
    fn answer(&mut self, text: &str) -> Result<(), Cut> {
        self.out.push(Event::Doing("Thinking"));
        let mut refused: Option<String> = None;
        loop {
            let token = self.setup.accounts.token(refused.as_deref());
            let token = token.map_err(Trouble::from)?;
            let mut shown = false;
            let went = self
                .choose(&token)
                .map_err(Cut::from)
                .and_then(|()| self.ready(&token))
                .and_then(|()| self.turn(text, &mut shown));
            match went {
                // The token was turned down before anything came of it: once
                // more, with a new one.
                Err(Cut::Trouble(Trouble::SignedOut)) if refused.is_none() && !shown => {
                    refused = Some(token);
                    self.running = None;
                }
                other => return other,
            }
        }
    }

    /// Settle on a model: the one chosen, if the account still has it, or
    /// else an inexpensive one.
    fn choose(&mut self, token: &str) -> Result<(), Trouble> {
        if self.models.is_none() {
            match self.setup.accounts.models(token) {
                Ok(all) => self.models = Some(all).filter(|a| !a.is_empty()),
                Err(None) => return Err(Trouble::Offline),
                Err(Some(status)) => {
                    let e = json!({ "message": format!("status {status}") });
                    return Err(trouble(&e));
                }
            }
        }
        let all = self.models.clone().unwrap_or_default();
        let has = |slug: &String| all.iter().any(|m| m.slug == *slug);
        if !self
            .model
            .as_ref()
            .is_some_and(|m| all.is_empty() || has(m))
        {
            self.model = Some(inexpensive(&all).ok_or(Trouble::Other(
                "ChatGPT lists no model this account can use here.".into(),
            ))?);
        }
        let model = self.model.clone().unwrap_or_default();
        self.out.push(Event::Models(all, model));
        Ok(())
    }

    /// Have Codex running with this token, in the chat so far.
    fn ready(&mut self, token: &str) -> Result<(), Cut> {
        if self.running.as_ref().is_some_and(|r| r.token != token) {
            self.running = None;
        }
        if self.running.is_some() {
            return Ok(());
        }
        self.start(token).map_err(Trouble::Other)?;
        self.request(
            "initialize",
            json!({
                "clientInfo": {
                    "name": "profold", "title": "profold", "version": crate::update::VERSION
                },
                "capabilities": { "experimentalApi": true },
            }),
        )?;
        self.send("initialized", Value::Null);
        let cwd = self.setup.home.join("empty");
        let how = json!({
            "cwd": cwd,
            "model": self.model,
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "baseInstructions": format!("{PART}\n\n{}", crate::mcp::INSTRUCTIONS),
        });
        if let Some(id) = self.thread.clone() {
            let mut again = how.clone();
            again["threadId"] = json!(id);
            match self.request("thread/resume", again) {
                Ok(said) => return self.confined(&said),
                Err(Cut::Trouble(Trouble::Other(_))) => {
                    self.out.push(Event::Note(
                        "Codex could not go on with the chat so far, and starts afresh.",
                    ));
                }
                Err(other) => return Err(other),
            }
        }
        let mut new = how;
        // Nowhere to run a command, had it any way to.
        new["environments"] = json!([]);
        let said = self.request("thread/start", new)?;
        self.confined(&said)?;
        let id = said["thread"]["id"].as_str();
        self.thread = id.map(str::to_string);
        match id {
            Some(_) => Ok(()),
            None => Err(Trouble::Other(OLD.into()).into()),
        }
    }

    /// Go on only if Codex says it is held to reading.
    fn confined(&mut self, said: &Value) -> Result<(), Cut> {
        if said["sandbox"]["type"] == "readOnly" {
            return Ok(());
        }
        self.running = None;
        Err(Trouble::Other(OLD.into()).into())
    }

    fn start(&mut self, token: &str) -> Result<(), String> {
        self.later.clear();
        let made = link::private_dir(&self.setup.home)
            .and_then(|()| link::private_dir(&self.setup.home.join("empty")));
        made.map_err(|e| format!("{e:#}"))?;
        let mut command = Command::new(&self.setup.program);
        command.arg("app-server");
        for set in settings(&self.setup) {
            command.arg("-c").arg(set);
        }
        command
            .env("PATH", &self.setup.path)
            .env("CODEX_HOME", &self.setup.home)
            .env("ACCESS_TOKEN", token)
            .env(link::KEY, &self.setup.key)
            // The plan is what pays, whatever else is set up.
            .env_remove("OPENAI_API_KEY")
            .env_remove("CODEX_API_KEY")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .spawn()
            .map_err(|e| format!("Codex could not be started: {e}"))?;
        self.started += 1;
        let n = self.started;
        let from = child.stdout.take().expect("piped");
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(from).split(b'\n') {
                let Ok(line) = line else { break };
                if let Ok(v) = serde_json::from_slice(&line) {
                    let _ = tx.send(Do::Said(n, v));
                }
            }
            let _ = tx.send(Do::Ended(n));
        });
        let complaint = Arc::<Mutex<String>>::default();
        let errors = child.stderr.take().expect("piped");
        std::thread::spawn({
            let complaint = complaint.clone();
            move || {
                for line in BufReader::new(errors).lines().map_while(Result::ok) {
                    if !line.trim().is_empty() {
                        *complaint.lock().expect("not poisoned") = line;
                    }
                }
            }
        });
        self.running = Some(Running {
            to: child.stdin.take(),
            child,
            token: token.into(),
            asked: 0,
            complaint,
        });
        Ok(())
    }

    fn write(&mut self, v: &Value) {
        if let Some(to) = self.running.as_mut().and_then(|r| r.to.as_mut()) {
            // That it has gone is heard from the other pipe.
            let _ = to.write_all(format!("{v}\n").as_bytes());
            let _ = to.flush();
        }
    }

    /// Say something, and get the number its answer will have.
    fn send(&mut self, method: &str, params: Value) -> u64 {
        let Some(running) = &mut self.running else {
            return 0;
        };
        if params.is_null() {
            self.write(&json!({ "method": method }));
            return 0;
        }
        running.asked += 1;
        let id = running.asked;
        self.write(&json!({ "id": id, "method": method, "params": params }));
        id
    }

    /// Ask something, and wait for its answer.
    fn request(&mut self, method: &str, params: Value) -> Result<Value, Cut> {
        let id = self.send(method, params);
        let until = Instant::now() + ANSWERED;
        loop {
            if self.stop {
                return Err(Cut::Stopped);
            }
            let Some(v) = self.next(until)? else {
                self.running = None;
                return Err(Trouble::Other("Codex does not answer.".into()).into());
            };
            if v["method"].is_null() && v["id"] == id {
                return match v.get("error") {
                    Some(e) => Err(trouble(e).into()),
                    None => Ok(v["result"].clone()),
                };
            }
            // What is under way is told of before the answer, at times.
            self.later.push_back(v);
        }
    }

    /// The next thing Codex says; none if it says nothing `until` then.
    fn next(&mut self, until: Instant) -> Result<Option<Value>, Cut> {
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left) {
                Ok(Do::Said(n, v)) if n == self.started => {
                    if v["method"].is_string() && !v["id"].is_null() {
                        self.refuse(&v);
                    } else {
                        return Ok(Some(v));
                    }
                }
                Ok(Do::Ended(n)) if n == self.started => {
                    let said = self.running.take().map(|r| {
                        // What it says last may still be on its way.
                        std::thread::sleep(Duration::from_millis(50));
                        let said = r.complaint.lock().expect("not poisoned").clone();
                        said.replace(&r.token, "…").chars().take(200).collect()
                    });
                    return Err(Trouble::Died(said.unwrap_or_default()).into());
                }
                Ok(Do::Stop) => {
                    self.stop = true;
                    return Ok(Some(Value::Null));
                }
                Ok(Do::Model(slug)) => self.model = Some(slug),
                Ok(Do::Close) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(Cut::Closed)
                }
                Ok(Do::Ask(_) | Do::Said(..) | Do::Ended(_)) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
            }
        }
    }

    /// Codex asks leave for something: no.
    fn refuse(&mut self, v: &Value) {
        let (Some(method), Some(id)) = (v["method"].as_str(), v.get("id")) else {
            return;
        };
        let no = match method {
            "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                json!({ "decision": "decline" })
            }
            "execCommandApproval" | "applyPatchApproval" => json!({ "decision": "denied" }),
            "item/permissions/requestApproval" => json!({ "permissions": {} }),
            "mcpServer/elicitation/request" => json!({ "action": "decline" }),
            "item/tool/requestUserInput" => json!({ "answers": {} }),
            "item/tool/call" => json!({ "contentItems": [], "success": false }),
            _ => {
                let error = json!({ "code": -32601, "message": "profold does not do that" });
                return self.write(&json!({ "id": id, "error": error }));
            }
        };
        self.write(&json!({ "id": id, "result": no }));
    }

    /// One question and what comes of it. `shown` once anything has.
    fn turn(&mut self, text: &str, shown: &mut bool) -> Result<(), Cut> {
        let thread = self.thread.clone().unwrap_or_default();
        self.later.clear();
        let said = self.request(
            "turn/start",
            json!({
                "threadId": thread,
                "model": self.model,
                "input": [{ "type": "text", "text": text }],
                // Said again, for a chat taken up again is given one.
                "environments": [],
            }),
        );
        let turn = match said {
            Ok(said) => said["turn"]["id"].as_str().unwrap_or_default().to_string(),
            Err(Cut::Stopped) => {
                // Too soon to be told which to stop: end it all, and take
                // the chat up again with the next question.
                self.running = None;
                return Err(Cut::Stopped);
            }
            Err(other) => return Err(other),
        };
        let mut stopping: Option<Instant> = None;
        loop {
            if self.stop && stopping.is_none() {
                stopping = Some(Instant::now() + STOPPING);
                self.send(
                    "turn/interrupt",
                    json!({ "threadId": thread, "turnId": turn }),
                );
            }
            let v = match self.later.pop_front() {
                Some(v) => v,
                None => {
                    let until = stopping.unwrap_or(Instant::now() + Duration::from_secs(3600));
                    match self.next(until)? {
                        Some(v) => v,
                        None => {
                            self.running = None;
                            return Err(match self.stop {
                                true => Cut::Stopped,
                                false => Trouble::Other("Codex does not answer.".into()).into(),
                            });
                        }
                    }
                }
            };
            let about = &v["params"];
            if about["threadId"].as_str().is_some_and(|t| t != thread) {
                continue;
            }
            match v["method"].as_str().unwrap_or_default() {
                "turn/completed" if about["turn"]["id"] == turn => {
                    return match about["turn"]["status"].as_str() {
                        _ if self.stop => Err(Cut::Stopped),
                        Some("completed") => Ok(()),
                        Some("interrupted") => Err(Cut::Stopped),
                        _ => Err(trouble(&about["turn"]["error"]).into()),
                    };
                }
                "error" if about["willRetry"] == true && !self.stop => {
                    self.out.push(Event::Doing("Trying to reach ChatGPT again"));
                }
                _ if self.stop => {}
                "item/agentMessage/delta" => {
                    *shown = true;
                    self.out.push(Event::Text {
                        id: about["itemId"].as_str().unwrap_or_default().into(),
                        text: about["delta"].as_str().unwrap_or_default().into(),
                        whole: false,
                    });
                }
                "item/started" | "item/completed" => {
                    let over = v["method"] == "item/completed";
                    if let Some(event) = item(&about["item"], over) {
                        *shown = true;
                        self.out.push(event);
                    }
                }
                _ => {}
            }
        }
    }
}

const OLD: &str = "This Codex does not work the way profold expects. Update it, and try again.";

/// What Codex is told in its settings, for this run of it alone.
fn settings(setup: &Setup) -> Vec<String> {
    // TOML's quoted strings and lists are written as JSON's are.
    let q = |s: &str| json!(s).to_string();
    let plan = |k: &str, v: String| format!("model_providers.openai_chatgpt_plan.{k}={v}");
    let tools = |k: &str, v: String| format!("mcp_servers.profold.{k}={v}");
    let mut all = vec![
        format!("model_provider={}", q("openai_chatgpt_plan")),
        plan("name", q("ChatGPT plan")),
        plan("base_url", q(&setup.accounts.site.api)),
        plan("env_key", q("ACCESS_TOKEN")),
        plan("wire_api", q("responses")),
        plan("requires_openai_auth", "false".into()),
        plan("supports_websockets", "false".into()),
        // So that what is wrong is said in seconds.
        plan("request_max_retries", "1".into()),
        plan("stream_max_retries", "2".into()),
        tools("command", q(&setup.profold)),
        tools("args", json!(["mcp"]).to_string()),
        tools("env_vars", json!([link::KEY]).to_string()),
        // Films take a while, and so may the user, asked about a file.
        tools("tool_timeout_sec", "1800".into()),
        // profold itself asks before a file is written.
        tools("default_tools_approval_mode", q("approve")),
        format!("sandbox_mode={}", q("read-only")),
        format!("approval_policy={}", q("never")),
        format!("web_search={}", q("disabled")),
        "skills.include_instructions=false".into(),
        "skills.bundled.enabled=false".into(),
        "agents.enabled=false".into(),
        "project_doc_max_bytes=0".into(),
        "features.code_mode.direct_only_tool_namespaces=[\"mcp__profold\"]".into(),
    ];
    all.extend(WITHOUT.map(|f| format!("features.{f}=false")));
    all
}

/// The first of the small models, or of all.
fn inexpensive(all: &[Model]) -> Option<String> {
    ["luna", "mini", "nano"]
        .iter()
        .find_map(|small| all.iter().find(|m| m.slug.contains(small)))
        .or(all.first())
        .map(|m| m.slug.clone())
}

/// What to show of a message or a tool call that begins or is over.
fn item(item: &Value, over: bool) -> Option<Event> {
    let id = item["id"].as_str().unwrap_or_default().to_string();
    match item["type"].as_str()? {
        "agentMessage" if over => Some(Event::Text {
            id,
            text: item["text"].as_str().unwrap_or_default().into(),
            whole: true,
        }),
        "mcpToolCall" => Some(Event::Step {
            id,
            text: step(
                item["tool"].as_str().unwrap_or_default(),
                &item["arguments"],
            ),
            went: match item["status"].as_str() {
                _ if !over => Went::Going,
                Some("completed") if item["result"]["isError"] != true => Went::Well,
                _ => Went::Badly,
            },
        }),
        _ => None,
    }
}

/// A tool call in a few words.
pub(super) fn step(tool: &str, args: &Value) -> String {
    match tool {
        "run_command" | "save_files" => {
            let all = args["commands"].as_array().into_iter().flatten();
            let all: Vec<&str> = all.filter_map(Value::as_str).collect();
            all.join(" · ")
        }
        "guide" => match args["topic"].as_str() {
            Some(topic) => format!("Read the guide on {topic}"),
            None => "Read the guide".into(),
        },
        "run_scene" => match args["path"].as_str() {
            Some(path) => format!("Play the scene {path}"),
            None => "Play a scene".into(),
        },
        "describe" => "Look at what is open".into(),
        "picture" => "Look at the view".into(),
        "list_commands" => "Look up the commands".into(),
        other => other.into(),
    }
}

/// What an error of Codex's comes to.
fn trouble(e: &Value) -> Trouble {
    let info = &e["codexErrorInfo"];
    let said = [&e["message"], &e["additionalDetails"]]
        .map(|t| t.as_str().unwrap_or_default())
        .join(" ");
    let number = info
        .as_object()
        .and_then(|o| o.values().next()?["httpStatusCode"].as_u64())
        .or_else(|| {
            let (_, rest) = said.split_once("status ").or(said.split_once("status: "))?;
            rest.trim_start_matches("status: ").get(..3)?.parse().ok()
        });
    match (info.as_str(), number) {
        (Some("usageLimitExceeded" | "rateLimitExceeded"), _) | (_, Some(429)) => Trouble::Limit,
        (Some("unauthorized"), _) | (_, Some(401)) => Trouble::SignedOut,
        (Some("contextWindowExceeded"), _) => Trouble::TooLong,
        (Some("serverOverloaded" | "internalServerError"), _) | (_, Some(500..=599)) => {
            Trouble::Busy
        }
        (_, Some(403)) => Trouble::NotAllowed,
        (None, None)
            if [
                "httpConnectionFailed",
                "responseStreamConnectionFailed",
                "responseStreamDisconnected",
            ]
            .iter()
            .any(|k| info.get(k).is_some()) =>
        {
            Trouble::Offline
        }
        _ => match e["message"].as_str() {
            Some(m) if !m.is_empty() => Trouble::Other(m.chars().take(300).collect()),
            _ => Trouble::Other("Codex could not answer, and did not say why.".into()),
        },
    }
}

#[cfg(test)]
#[path = "codex_tests.rs"]
mod tests;
