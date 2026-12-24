//! Claude behind the chat bar: the user's own Claude Code, as they installed
//! it and on the login it has, run once for each question (`claude -p`) and
//! listened to in lines of JSON.
//!
//! It is given profold's tools and the key to this window, and nothing else:
//! none of its own tools, none of the user's settings or other servers.
//! Signing in to it is its own doing, in the browser (`claude auth login`);
//! profold starts that when asked, and never sees the login.

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};

use super::codex::{step, Event, Trouble, Went, PART};
use crate::link::{self, Queue};

/// The models offered, as Claude Code knows them, the usual one first.
pub const MODELS: [(&str, &str); 3] = [("sonnet", "Sonnet"), ("haiku", "Haiku"), ("opus", "Opus")];

/// What the names of profold's tools begin with.
const OURS: &str = "mcp__profold__";

/// How long it may go on once its answer is over.
const ENDING: Duration = Duration::from_secs(5);

/// What would have something other than the user's login pay.
const WITHOUT: [&str; 5] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

/// Whether a variable is kept from the Claude Code profold starts. `inside`
/// is that profold was itself started by a Claude Code, as its MCP server may
/// be: what that one was told about itself, its login included, would have
/// this one take itself for part of it.
fn unwanted(name: &str, inside: bool) -> bool {
    let theirs = name.starts_with("CLAUDE") || name.starts_with("ANTHROPIC_");
    WITHOUT.contains(&name) || (inside && theirs && name != "CLAUDE_CONFIG_DIR")
}

/// `claude`, to be started as it would be from a terminal.
fn command(program: &Path, path: &OsStr) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        command = hidden(command);
    }
    let inside = std::env::var_os("CLAUDECODE").is_some();
    for (name, _) in std::env::vars_os() {
        if name.to_str().is_some_and(|n| unwanted(n, inside)) {
            command.env_remove(name);
        }
    }
    command.env("PATH", path);
    command
}

/// Have Claude Code sign its user in: it opens its own page in the browser,
/// and is done once they are through. What it says is not listened to.
pub fn sign_in(program: &Path, path: &OsStr, cancel: &AtomicBool) -> anyhow::Result<bool> {
    let mut command = command(program, path);
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    let child = command
        .args(["auth", "login", "--claudeai"])
        // Held open: it may wait there for a code, as well as for the browser.
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| anyhow::anyhow!("Claude Code could not be started: {e}"))?;
    let mut running = Running {
        child,
        complaint: Arc::default(),
    };
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Ok(false);
        }
        if let Some(status) = running.child.try_wait()? {
            anyhow::ensure!(status.success(), "Claude Code could not sign you in");
            return Ok(true);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

const OLD: &str =
    "This Claude Code does not work the way profold expects. Update it, and try again.";

/// How Claude Code is started, and what for.
#[derive(Clone)]
pub struct Setup {
    pub program: PathBuf,
    pub path: OsString,
    /// Where what it is started with is written, and an empty folder for it
    /// to be in.
    pub home: PathBuf,
    /// This profold, to be its tools, and the key to this window.
    pub profold: String,
    pub key: String,
}

enum Do {
    Ask(String),
    Stop,
    Model(String),
    Close,
    /// A line from the one started that many times ago, or its end.
    Said(u64, Value),
    Ended(u64),
}

/// A chat with Claude, which goes on on a thread of its own.
pub struct Talk(mpsc::Sender<Do>);

impl Talk {
    pub fn start(setup: Setup, model: String, out: Arc<Queue<Event>>) -> Talk {
        let (tx, rx) = mpsc::channel();
        let desk = Desk {
            setup,
            model,
            out,
            rx,
            tx: tx.clone(),
            started: 0,
            session: None,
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

    /// Have another model answer from the next question on.
    pub fn model(&self, name: String) {
        let _ = self.0.send(Do::Model(name));
    }
}

impl Drop for Talk {
    fn drop(&mut self) {
        let _ = self.0.send(Do::Close);
    }
}

/// Claude Code, running. Let go of, it is ended, and with it the tools it
/// started, which go when nobody talks to them.
struct Running {
    child: Child,
    /// The last thing it complained of.
    complaint: Arc<Mutex<String>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        // Where it is a script, what the script runs has to go as well.
        #[cfg(windows)]
        let _ = hidden(Command::new("taskkill"))
            .args(["/T", "/F", "/PID", &self.child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
fn hidden(mut command: Command) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Why something was not seen through.
enum Cut {
    Stopped,
    Closed,
    /// The chat so far is not there to go on with.
    Forgotten,
    Trouble(Trouble),
}

struct Desk {
    setup: Setup,
    model: String,
    out: Arc<Queue<Event>>,
    rx: mpsc::Receiver<Do>,
    tx: mpsc::Sender<Do>,
    started: u64,
    /// The chat so far, as Claude Code knows it.
    session: Option<String>,
}

impl Desk {
    fn serve(mut self) {
        while let Ok(what) = self.rx.recv() {
            match what {
                Do::Ask(text) => {
                    self.out.push(Event::Doing("Thinking"));
                    let mut went = self.turn(&text);
                    if matches!(went, Err(Cut::Forgotten)) {
                        self.session = None;
                        self.out.push(Event::Note(
                            "Claude could not go on with the chat so far, and starts afresh.",
                        ));
                        went = self.turn(&text);
                    }
                    self.out.push(match went {
                        Ok(()) => Event::Done,
                        Err(Cut::Stopped) => Event::Stopped,
                        Err(Cut::Trouble(t)) => Event::Failed(t),
                        Err(Cut::Forgotten) => Event::Failed(Trouble::Other(OLD.into())),
                        Err(Cut::Closed) => return,
                    });
                }
                Do::Close => return,
                Do::Model(name) => self.model = name,
                Do::Stop | Do::Said(..) | Do::Ended(_) => {}
            }
        }
    }

    fn start(&mut self, text: &str) -> anyhow::Result<Running> {
        let home = &self.setup.home;
        let empty = home.join("empty");
        link::private_dir(home)?;
        link::private_dir(&empty)?;
        // From files, for a script on Windows is given no line breaks or
        // quotes. The key is not in them.
        let (tools, part) = (home.join("tools.json"), home.join("part.txt"));
        link::write_private(&tools, &servers(&self.setup.profold).to_string())?;
        link::write_private(&part, PART)?;

        let mut command = command(&self.setup.program, &self.setup.path);
        command
            .args(["-p", "--output-format", "stream-json", "--verbose"])
            .arg("--include-partial-messages")
            .args(["--model", &self.model])
            // None of its own tools, no one's settings, no one's servers,
            // and no for whatever else it would ask leave for.
            .args(["--tools", "", "--setting-sources", ""])
            .args(["--strict-mcp-config", "--disable-slash-commands"])
            .args(["--permission-mode", "dontAsk"])
            .args(["--allowedTools", "mcp__profold"])
            .arg("--mcp-config")
            .arg(&tools)
            .arg("--system-prompt-file")
            .arg(&part);
        if let Some(id) = &self.session {
            command.args(["--resume", id]);
        }
        let mut child = command
            .current_dir(&empty)
            .env(link::KEY, &self.setup.key)
            // Films take a while, and so may the user, asked about a file.
            .env("MCP_TOOL_TIMEOUT", "1800000")
            .env("ENABLE_TOOL_SEARCH", "false")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| anyhow::anyhow!("Claude Code could not be started: {e}"))?;
        // Said to it, not among its arguments, which others could list.
        let mut to = child.stdin.take().expect("piped");
        let text = question(text);
        std::thread::spawn(move || {
            let _ = to.write_all(text.as_bytes());
        });
        self.started += 1;
        let n = self.started;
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
        Ok(Running { child, complaint })
    }

    /// One question and what comes of it.
    fn turn(&mut self, text: &str) -> Result<(), Cut> {
        let mut running = self
            .start(text)
            .map_err(|e| Cut::Trouble(Trouble::Other(format!("{e:#}"))))?;
        let mut heard = Heard::default();
        loop {
            match self.rx.recv() {
                Ok(Do::Said(n, v)) if n == self.started => {
                    if v["type"] == "system" && v["subtype"] == "init" {
                        confined(&v)?;
                    }
                    if v["type"] == "result" {
                        let went = heard.over(&v);
                        if !matches!(went, Err(Cut::Forgotten)) {
                            if let Some(id) = v["session_id"].as_str() {
                                self.session = Some(id.into());
                            }
                        }
                        // It writes the chat down before it goes.
                        let began = std::time::Instant::now();
                        while began.elapsed() < ENDING
                            && matches!(running.child.try_wait(), Ok(None))
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        return went;
                    }
                    // Known from the start, so that an answer stopped
                    // half-way is part of the chat.
                    if v["type"] == "assistant" && heard.trouble.is_none() {
                        if let Some(id) = v["session_id"].as_str() {
                            self.session = Some(id.into());
                        }
                    }
                    for event in heard.hear(&v) {
                        self.out.push(event);
                    }
                }
                Ok(Do::Ended(n)) if n == self.started => {
                    // What it says last may still be on its way.
                    std::thread::sleep(Duration::from_millis(50));
                    let said = running.complaint.lock().expect("not poisoned").clone();
                    let said: String = said.chars().take(200).collect();
                    return Err(Cut::Trouble(Trouble::Other(match said.as_str() {
                        s if s.contains("unknown option") => OLD.into(),
                        "" => "Claude Code stopped unexpectedly.".into(),
                        s => format!("Claude Code stopped unexpectedly: {s}"),
                    })));
                }
                Ok(Do::Stop) => return Err(Cut::Stopped),
                Ok(Do::Model(name)) => self.model = name,
                Ok(Do::Close) | Err(_) => return Err(Cut::Closed),
                Ok(Do::Ask(_) | Do::Said(..) | Do::Ended(_)) => {}
            }
        }
    }
}

/// Go on only if it has no tools but profold's.
fn confined(init: &Value) -> Result<(), Cut> {
    let ours = |t: &Value| t.as_str().is_some_and(|t| t.starts_with(OURS));
    match init["tools"].as_array() {
        Some(all) if all.iter().all(ours) => Ok(()),
        _ => Err(Cut::Trouble(Trouble::Other(OLD.into()))),
    }
}

/// profold's tools, as Claude Code is told of servers. The key is taken from
/// what it is started with.
fn servers(profold: &str) -> Value {
    json!({ "mcpServers": { "profold": {
        "command": profold,
        "args": ["mcp"],
        "env": { link::KEY: format!("${{{}}}", link::KEY) },
    }}})
}

/// The question as Claude gets it. Begun like this, it cannot be taken for
/// one of Claude Code's own commands.
fn question(typed: &str) -> String {
    let fine = |c: &char| *c == '\n' || *c == '\t' || !c.is_control();
    let typed: String = typed.replace("\r\n", "\n").chars().filter(fine).collect();
    format!("In profold: {}", typed.trim())
}

/// What has been heard of an answer so far.
#[derive(Default)]
struct Heard {
    /// The message being written, and which part of it.
    message: String,
    part: u64,
    trouble: Option<Trouble>,
}

impl Heard {
    fn id(&self) -> String {
        format!("{}/{}", self.message, self.part)
    }

    /// What to show of a line of Claude Code's.
    fn hear(&mut self, v: &Value) -> Vec<Event> {
        match v["type"].as_str().unwrap_or_default() {
            "system" if v["subtype"] == "api_retry" => {
                vec![Event::Doing("Trying to reach Claude again")]
            }
            "stream_event" => {
                let e = &v["event"];
                match e["type"].as_str().unwrap_or_default() {
                    "message_start" => {
                        self.message = e["message"]["id"].as_str().unwrap_or_default().into();
                        self.part = 0;
                        return vec![Event::Doing("Thinking")];
                    }
                    "content_block_start" => self.part = e["index"].as_u64().unwrap_or(0),
                    "content_block_delta" => {
                        if let Some(text) = e["delta"]["text"].as_str() {
                            return vec![Event::Text {
                                id: self.id(),
                                text: text.into(),
                                whole: false,
                            }];
                        }
                    }
                    _ => {}
                }
                Vec::new()
            }
            "assistant" => {
                let content = v["message"]["content"].as_array();
                let content = content.into_iter().flatten();
                if let Some(kind) = v["error"].as_str() {
                    let said = content.filter_map(|c| c["text"].as_str()).next();
                    self.trouble = Some(trouble(kind, said.unwrap_or_default()));
                    return Vec::new();
                }
                content
                    .filter_map(|c| match c["type"].as_str()? {
                        "text" => Some(Event::Text {
                            id: self.id(),
                            text: c["text"].as_str()?.into(),
                            whole: true,
                        }),
                        "tool_use" => {
                            let name = c["name"].as_str()?;
                            Some(Event::Step {
                                id: c["id"].as_str()?.into(),
                                text: step(name.strip_prefix(OURS).unwrap_or(name), &c["input"]),
                                went: Went::Going,
                            })
                        }
                        _ => None,
                    })
                    .collect()
            }
            "user" => {
                let content = v["message"]["content"].as_array();
                let results = content.into_iter().flatten();
                results
                    .filter(|c| c["type"] == "tool_result")
                    .filter_map(|c| {
                        Some(Event::Step {
                            id: c["tool_use_id"].as_str()?.into(),
                            text: String::new(),
                            went: match c["is_error"] == true {
                                true => Went::Badly,
                                false => Went::Well,
                            },
                        })
                    })
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// How it ended.
    fn over(&mut self, v: &Value) -> Result<(), Cut> {
        if v["is_error"] != true && v["subtype"] == "success" {
            return Ok(());
        }
        if let Some(trouble) = self.trouble.take() {
            return Err(Cut::Trouble(trouble));
        }
        let errors = v["errors"].as_array().into_iter().flatten();
        let said = errors.filter_map(Value::as_str).collect::<Vec<_>>();
        let said = match v["result"].as_str() {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => said.join(" "),
        };
        if said.contains("No conversation found") {
            return Err(Cut::Forgotten);
        }
        Err(Cut::Trouble(trouble("", &said)))
    }
}

/// What an error of Claude Code's comes to: its kind, and what it says.
fn trouble(kind: &str, said: &str) -> Trouble {
    let has = |any: &[&str]| any.iter().any(|s| said.contains(s));
    match kind {
        "authentication_failed" => Trouble::ClaudeSignedOut,
        _ if has(&["/login", "Not logged in"]) => Trouble::ClaudeSignedOut,
        _ if has(&["Prompt is too long"]) => Trouble::TooLong,
        // Its own words say which limit, and when it resets.
        _ if !said.is_empty() => Trouble::Other(said.chars().take(300).collect()),
        "rate_limit" => Trouble::Other("Your Claude plan has reached a usage limit.".into()),
        "overloaded" | "server_error" => {
            Trouble::Other("Claude is busy. Try again in a little while.".into())
        }
        _ => Trouble::Other("Claude could not answer, and did not say why.".into()),
    }
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
