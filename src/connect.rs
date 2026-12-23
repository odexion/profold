//! `profold mcp connect …`: tell an agent the user already has, signed in
//! with their own plan, where profold's MCP server is.
//!
//! Claude Code and Codex keep their settings by commands of their own, which
//! are used. Claude Desktop has only a file, which is added to, with the file
//! as it was kept beside it. Nothing here signs in, or asks for a key.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
#[cfg(unix)]
use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use serde_json::{json, Value};

/// What the server is called in every client.
const NAME: &str = "profold";
const CONFIG: &str = "claude_desktop_config.json";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Client {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
}

impl Client {
    pub const ALL: [(&'static str, Client); 3] = [
        ("claude-code", Client::ClaudeCode),
        ("claude-desktop", Client::ClaudeDesktop),
        ("codex", Client::Codex),
    ];

    pub fn named(name: &str) -> Option<Client> {
        let named = |(n, _): &&(&str, Client)| n.eq_ignore_ascii_case(name);
        Self::ALL.iter().find(named).map(|(_, c)| *c)
    }

    pub fn label(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Claude Code",
            Client::ClaudeDesktop => "Claude Desktop",
            Client::Codex => "Codex",
        }
    }

    pub fn site(self) -> &'static str {
        match self {
            Client::ClaudeCode => "https://claude.com/claude-code",
            Client::ClaudeDesktop => "https://claude.ai/download",
            Client::Codex => "https://developers.openai.com/codex",
        }
    }

    /// What to do next, in a line, for whoever connected it from the window.
    pub fn next(self) -> &'static str {
        match self {
            Client::ClaudeCode => "Connected. Start a new Claude Code session, and ask.",
            Client::ClaudeDesktop => {
                "Connected. Quit Claude Desktop and open it again, start a new chat, and ask."
            }
            Client::Codex => "Connected. Start a new Codex session, and ask.",
        }
    }

    /// How to begin, once it is connected.
    fn begin(self) -> &'static str {
        match self {
            Client::ClaudeCode => {
                "Start a new session with `claude --model sonnet`, on the Claude plan you are \
                 signed in with, and ask it to open a protein in profold."
            }
            Client::ClaudeDesktop => {
                "Quit Claude Desktop and open it again, pick a model in a new chat, and ask it to \
                 open a protein in profold. It uses the plan you are signed in with. If profold \
                 is not among its tools then, run this again while Claude Desktop is closed."
            }
            Client::Codex => {
                "Start a new session with `codex`, on the ChatGPT plan you are signed in with, \
                 and ask it to open a protein in profold."
            }
        }
    }
}

/// How a client stands with this profold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// Not installed, as far as can be seen.
    Missing,
    Ready,
    /// Set up for another profold.
    Elsewhere,
    Connected,
}

/// How `client` stands, changing nothing.
pub fn state(client: Client) -> State {
    let exe = own_path().unwrap_or_default();
    match client {
        Client::ClaudeCode if program("claude", client).is_err() => State::Missing,
        // Asked, it would start every server it has to see how they are.
        Client::ClaudeCode => {
            let file = match std::env::var_os("CLAUDE_CONFIG_DIR") {
                Some(dir) => Some(PathBuf::from(dir)),
                None => dirs::home_dir(),
            };
            let all = file.map(|dir| settings(&dir.join(".claude.json")));
            stands(&all.unwrap_or_default()["mcpServers"][NAME], &exe)
        }
        Client::Codex => match program("codex", client) {
            Err(_) => State::Missing,
            Ok(codex) => match run(&codex, &["mcp", "get", NAME, "--json"]) {
                Ok((true, said)) => stands(&first_json(&said)["transport"], &exe),
                _ => State::Ready,
            },
        },
        Client::ClaudeDesktop => match desktop_dirs() {
            Err(_) => State::Missing,
            Ok(dirs) => dirs
                .iter()
                .map(|dir| {
                    let all = settings(&dir.join(CONFIG));
                    stands(&all["mcpServers"][NAME], &exe)
                })
                .find(|s| *s != State::Connected)
                .unwrap_or(State::Connected),
        },
    }
}

/// A client's settings, or nothing where they cannot be read.
fn settings(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_default()
}

/// What a client's entry for profold says, if it has one.
fn stands(entry: &Value, exe: &str) -> State {
    if entry.is_null() {
        State::Ready
    } else if entry["command"] == exe && entry["args"] == json!(["mcp"]) {
        State::Connected
    } else {
        State::Elsewhere
    }
}

/// The JSON in what a command said, which may have a warning before it.
fn first_json(said: &str) -> Value {
    said.find('{')
        .and_then(|at| {
            let mut read = serde_json::Deserializer::from_str(&said[at..]).into_iter();
            read.next()?.ok()
        })
        .unwrap_or_default()
}

/// What was found and done about the client's entry for profold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Done {
    Added,
    /// It pointed at another profold.
    Replaced,
    Already,
}

/// Register profold with `client`. What to tell the user.
pub fn connect(client: Client) -> Result<String> {
    let exe = own_path()?;
    let mut kept = Vec::new();
    let done = match client {
        Client::ClaudeCode => claude_code(&program("claude", client)?, &exe)?,
        Client::Codex => codex(&program("codex", client)?, &exe)?,
        Client::ClaudeDesktop => {
            let mut done = Done::Already;
            for dir in desktop_dirs()? {
                let (one, backup) = claude_desktop(&dir, &exe)?;
                kept.extend(backup);
                if one != Done::Already {
                    done = one;
                }
            }
            done
        }
    };
    let mut said = match done {
        Done::Added => format!("{} can now use profold.", client.label()),
        Done::Replaced => format!(
            "{} was set up for a profold somewhere else, and now uses this one.",
            client.label()
        ),
        Done::Already => format!("{} was already set up.", client.label()),
    };
    for path in kept {
        said += &format!("\nIts settings as they were: {}", path.display());
    }
    said += &format!(
        "\n{}\nWhile it is on, programs you run on this computer can drive profold's window; \
         `profold mcp off` stops that.",
        client.begin()
    );
    Ok(said)
}

/// Where this profold is, to be started from there later.
pub fn own_path() -> Result<String> {
    let exe = std::env::current_exe().context("could not tell where profold is")?;
    // A Mac app opened where it was downloaded is run from a copy that goes
    // away with it.
    if exe
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
    {
        bail!("move profold.app to your Applications folder first, and open it from there");
    }
    match exe.to_str() {
        Some(s) => Ok(s.to_string()),
        None => bail!(
            "profold is in a folder whose name cannot be written down: {}",
            exe.display()
        ),
    }
}

/// A client's command, on the path or where its installer puts it.
pub fn program(name: &str, client: Client) -> Result<PathBuf> {
    let home = dirs::home_dir().unwrap_or_default();
    which::which_in(name, Some(search_path()), &home)
        .map_err(|_| not_installed(client, &format!("there is no `{name}` command")))
}

/// Where commands are looked for: the path profold was given, where their
/// installers put them, and, for a window opened from the Dock or a desktop,
/// which is given next to nothing, what a terminal would have. Codex and
/// Claude Code can be scripts, and find what runs them there too.
pub fn search_path() -> &'static OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        #[cfg(unix)]
        if std::env::var_os("TERM").is_none() {
            dirs.extend(shells_path(Duration::from_secs(5)));
        }
        let home = dirs::home_dir().unwrap_or_default();
        dirs.extend(
            [".local/bin", ".bun/bin", ".volta/bin", ".npm-global/bin"].map(|d| home.join(d)),
        );
        if cfg!(unix) {
            dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        }
        std::env::join_paths(dirs).unwrap_or_default()
    })
}

/// The path the user's shell sets up for a terminal. A shell that has not
/// answered in `most` is let go.
#[cfg(unix)]
fn shells_path(most: Duration) -> Vec<PathBuf> {
    let Some(shell) = std::env::var_os("SHELL") else {
        return Vec::new();
    };
    path_from(Path::new(&shell), most).unwrap_or_default()
}

#[cfg(unix)]
fn path_from(shell: &Path, most: Duration) -> Option<Vec<PathBuf>> {
    use std::io::Read;
    // Settings may greet whoever starts the shell, so the answer is marked.
    const MARK: &str = "profold-path:";
    let mut child = Command::new(shell)
        .args(["-l", "-i", "-c"])
        .arg(format!("echo; echo {MARK}; printenv PATH; echo {MARK}"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (send, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = out.read_to_end(&mut said);
        let _ = send.send(said);
    });
    let said = answer.recv_timeout(most);
    let _ = child.kill();
    let _ = child.wait();
    let said = String::from_utf8_lossy(&said.ok()?).into_owned();
    let path = said.split(MARK).nth(1)?.trim();
    Some(std::env::split_paths(path).collect())
}

fn not_installed(client: Client, why: &str) -> anyhow::Error {
    let open = match client {
        Client::ClaudeDesktop => ", open it once",
        _ => "",
    };
    anyhow::anyhow!(
        "{} does not seem to be installed: {why}. Install it from {}{open}, sign in, and run \
         this again.",
        client.label(),
        client.site()
    )
}

/// Run a client's command: whether it did it, and all it said.
fn run(program: &Path, args: &[&str]) -> Result<(bool, String)> {
    let mut command = Command::new(program);
    command
        .args(args)
        .env("PATH", search_path())
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command
        .output()
        .with_context(|| format!("could not run {}", program.display()))?;
    let mut said = String::from_utf8_lossy(&out.stdout).into_owned();
    said += &String::from_utf8_lossy(&out.stderr);
    Ok((out.status.success(), said.trim().to_string()))
}

/// Add with `add`, whose words end in the command to start.
fn add(program: &Path, add: &[&str], exe: &str) -> Result<()> {
    let (done, said) = run(program, &[add, &[NAME, "--", exe, "mcp"]].concat())?;
    if !done {
        bail!("{} would not add profold: {said}", program.display());
    }
    Ok(())
}

/// For the user, so in every folder they work in.
fn claude_code(claude: &Path, exe: &str) -> Result<Done> {
    let (there, said) = run(claude, &["mcp", "get", NAME])?;
    let mut done = Done::Added;
    if there && said.contains("Scope: User") {
        let line = |start: &str, rest: &str| {
            said.lines()
                .any(|l| l.trim().strip_prefix(start).map(str::trim) == Some(rest))
        };
        if line("Command:", exe) && line("Args:", "mcp") {
            return Ok(Done::Already);
        }
        run(claude, &["mcp", "remove", "--scope", "user", NAME])?;
        done = Done::Replaced;
    }
    add(claude, &["mcp", "add", "--scope", "user"], exe)?;
    Ok(done)
}

fn codex(codex: &Path, exe: &str) -> Result<Done> {
    let (there, said) = run(codex, &["mcp", "get", NAME, "--json"])?;
    let mut done = Done::Added;
    if there {
        let how = &first_json(&said)["transport"];
        if how["command"] == exe && how["args"] == json!(["mcp"]) {
            return Ok(Done::Already);
        }
        done = Done::Replaced;
    }
    // One of that name is replaced.
    add(codex, &["mcp", "add"], exe)?;
    Ok(done)
}

/// Where Claude Desktop keeps its settings. On Windows, one from the
/// Microsoft Store is shown a folder of its own in that one's place.
fn desktop_dirs() -> Result<Vec<PathBuf>> {
    let usual = dirs::config_dir()
        .context("there is no folder for settings")?
        .join("Claude");
    let mut dirs = vec![usual.clone()];
    if cfg!(windows) {
        let packages = dirs::data_local_dir().map(|d| d.join("Packages"));
        for package in packages
            .and_then(|p| p.read_dir().ok())
            .into_iter()
            .flatten()
            .flatten()
        {
            if package.file_name().to_string_lossy().starts_with("Claude_") {
                dirs.push(
                    package
                        .path()
                        .join("LocalCache")
                        .join("Roaming")
                        .join("Claude"),
                );
            }
        }
    }
    dirs.retain(|d| d.is_dir());
    if dirs.is_empty() {
        return Err(not_installed(
            Client::ClaudeDesktop,
            &format!("there is no {}", usual.display()),
        ));
    }
    Ok(dirs)
}

/// Add profold to the servers in `dir`'s settings, leaving all else as it
/// is. The copy kept of them, if there were any to change.
fn claude_desktop(dir: &Path, exe: &str) -> Result<(Done, Option<PathBuf>)> {
    let path = dir.join(CONFIG);
    // A link, as some keep their settings in one place, stays one.
    let path = path.canonicalize().unwrap_or(path);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", path.display())),
    };
    // Some editors on Windows put a mark before the text.
    let bare = text.trim_start_matches('\u{feff}').trim();
    let mut all: Value = match bare {
        "" => json!({}),
        t => serde_json::from_str(t).with_context(|| {
            format!(
                "{} is not JSON that can be added to, and was left as it is",
                path.display()
            )
        })?,
    };
    let servers = match all.as_object_mut() {
        Some(o) => o.entry("mcpServers").or_insert_with(|| json!({})),
        None => bail!(
            "{} holds no settings, and was left as it is",
            path.display()
        ),
    };
    let Some(servers) = servers.as_object_mut() else {
        bail!(
            "mcpServers in {} is not a list of servers, and was left as it is",
            path.display()
        );
    };
    let done = match servers.get_mut(NAME) {
        Some(is) if is["command"] == exe && is["args"] == json!(["mcp"]) => {
            return Ok((Done::Already, None))
        }
        // Whatever else was set for it stays.
        Some(Value::Object(is)) => {
            is.insert("command".into(), json!(exe));
            is.insert("args".into(), json!(["mcp"]));
            Done::Replaced
        }
        _ => {
            servers.insert(NAME.into(), json!({ "command": exe, "args": ["mcp"] }));
            Done::Added
        }
    };
    let backup = match text.is_empty() {
        true => None,
        false => Some(keep(&path)?),
    };
    replace(&path, &(serde_json::to_string_pretty(&all)? + "\n"))
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok((done, backup))
}

/// A copy beside a file, under a name not taken yet.
fn keep(path: &Path) -> Result<PathBuf> {
    let mut n = 1;
    let copy = loop {
        let copy = path.with_extension(format!("before-profold-{n}.json"));
        if copy.symlink_metadata().is_err() {
            break copy;
        }
        n += 1;
    };
    std::fs::copy(path, &copy)
        .with_context(|| format!("could not keep a copy of {}", path.display()))?;
    Ok(copy)
}

/// Write a file whole or not at all, as readable to others as it was.
fn replace(path: &Path, text: &str) -> std::io::Result<()> {
    let part = path.with_extension(format!("{}.part", std::process::id()));
    let written = (|| {
        if path.exists() {
            std::fs::copy(path, &part)?;
        }
        std::fs::write(&part, text)?;
        std::fs::rename(&part, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::tests::Scratch;

    fn read(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(CONFIG)).unwrap()
    }

    #[test]
    fn an_entry_says_how_a_client_stands() {
        let entry = |v: Value| stands(&v, "/x/profold");
        assert_eq!(entry(Value::Null), State::Ready);
        assert_eq!(
            entry(json!({ "type": "stdio", "command": "/x/profold", "args": ["mcp"] })),
            State::Connected
        );
        assert_eq!(
            entry(json!({ "command": "/old/profold", "args": ["mcp"] })),
            State::Elsewhere
        );
        assert_eq!(entry(json!({ "command": "/x/profold" })), State::Elsewhere);
        let said = "warning: {old}\n{\"transport\": {}}";
        assert!(first_json(said).is_null());
        assert_eq!(first_json("hm\n{\"a\": 1}\nbye")["a"], 1);
    }

    /// What a terminal's path is, past what its settings print, and without
    /// waiting on a shell that hangs.
    #[cfg(unix)]
    #[test]
    fn a_shell_is_asked_for_its_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new();
        let shell = |name: &str, first: &str| {
            let path = dir.0.join(name);
            // Called with -l -i -c and what to run.
            let text =
                format!("#!/bin/sh\n{first}\nexport PATH='/a b/bin:/usr/bin:/bin'\neval \"$4\"\n");
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let long = Duration::from_secs(20);
        assert_eq!(
            path_from(&shell("greets", "echo Welcome; echo /not/this"), long).unwrap(),
            ["/a b/bin", "/usr/bin", "/bin"].map(PathBuf::from)
        );
        let start = std::time::Instant::now();
        let hung = shell("hangs", "exec sleep 30");
        assert!(path_from(&hung, Duration::from_millis(200)).is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(path_from(Path::new("/no/such/shell"), long).is_none());
    }

    #[test]
    fn claude_desktop_keeps_all_it_had() {
        let dir = Scratch::new();
        let was = "\u{feff}{\n \"zoom\": 1.25,\n \"mcpServers\": {\"files\": {\"command\": \"npx\", \
                   \"env\": {\"B\": \"1\", \"A\": \"é\"}}},\n \"isDark\": null, \"big\": 9007199254740993}";
        std::fs::write(dir.0.join(CONFIG), was).unwrap();
        let (done, backup) = claude_desktop(&dir.0, "/x y/profold").unwrap();
        assert_eq!(done, Done::Added);
        // As it was, to the byte, and as it is, in the order it had.
        assert_eq!(std::fs::read_to_string(backup.unwrap()).unwrap(), was);
        let text = read(&dir.0);
        let mut now: Value = serde_json::from_str(&text).unwrap();
        let ours = now["mcpServers"].as_object_mut().unwrap().remove(NAME);
        assert_eq!(
            ours,
            Some(json!({ "command": "/x y/profold", "args": ["mcp"] }))
        );
        let before: Value = serde_json::from_str(was.trim_start_matches('\u{feff}')).unwrap();
        assert_eq!(now.to_string(), before.to_string());

        // Again does nothing; from elsewhere, only where it is changes.
        assert_eq!(
            claude_desktop(&dir.0, "/x y/profold").unwrap(),
            (Done::Already, None)
        );
        assert_eq!(read(&dir.0), text);
        let env = text.replace(
            "\"/x y/profold\",",
            "\"/x y/profold\", \"env\": {\"K\": \"v\"},",
        );
        std::fs::write(dir.0.join(CONFIG), env).unwrap();
        let (done, backup) = claude_desktop(&dir.0, "/new/profold").unwrap();
        assert_eq!(done, Done::Replaced);
        assert!(backup
            .unwrap()
            .ends_with("claude_desktop_config.before-profold-2.json"));
        let now: Value = serde_json::from_str(&read(&dir.0)).unwrap();
        assert_eq!(now["mcpServers"][NAME]["command"], "/new/profold");
        assert_eq!(now["mcpServers"][NAME]["env"]["K"], "v");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 3);
    }

    #[test]
    fn claude_desktop_settings_that_cannot_be_read_are_left_alone() {
        let dir = Scratch::new();
        for bad in [
            "{ \"mcpServers\": {}, // mine\n}",
            "[]",
            "{\"mcpServers\": []}",
        ] {
            std::fs::write(dir.0.join(CONFIG), bad).unwrap();
            assert!(claude_desktop(&dir.0, "/x/profold").is_err());
            assert_eq!(read(&dir.0), bad);
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        }
        // None yet, or an empty one, is a fresh start.
        std::fs::write(dir.0.join(CONFIG), "").unwrap();
        assert_eq!(
            claude_desktop(&dir.0, "/x/profold").unwrap(),
            (Done::Added, None)
        );
        std::fs::remove_file(dir.0.join(CONFIG)).unwrap();
        assert_eq!(
            claude_desktop(&dir.0, "/x/profold").unwrap(),
            (Done::Added, None)
        );
    }

    /// Links and permissions are the user's: a file with a key in it that
    /// only they can read stays so.
    #[cfg(unix)]
    #[test]
    fn claude_desktop_settings_stay_where_and_whose_they_are() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = Scratch::new();
        let real = dir.0.join("dotfiles.json");
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, dir.0.join(CONFIG)).unwrap();
        let (_, backup) = claude_desktop(&dir.0, "/x/profold").unwrap();
        assert!(dir.0.join(CONFIG).symlink_metadata().unwrap().is_symlink());
        assert!(std::fs::read_to_string(&real)
            .unwrap()
            .contains("/x/profold"));
        for p in [&real, &backup.unwrap()] {
            assert_eq!(p.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }

    /// A stand-in for a client's command, which writes down how it is
    /// called and answers `get` with `is`.
    #[cfg(unix)]
    fn stand_in(dir: &Path, is: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("client");
        std::fs::write(dir.join("is"), is).unwrap();
        let script = format!(
            "#!/bin/sh\nprintf '%s|' \"$@\" >> '{0}/calls'; echo >> '{0}/calls'\n\
             [ \"$2\" = get ] || exit 0\ncat '{0}/is'; [ -s '{0}/is' ]\n",
            dir.display()
        );
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    #[test]
    fn the_clients_own_commands_are_used() {
        let calls = |dir: &Path| {
            let said = std::fs::read_to_string(dir.join("calls")).unwrap();
            std::fs::remove_file(dir.join("calls")).unwrap();
            said
        };
        let dir = Scratch::new();
        let exe = "/a b/profold";
        let get = |command: &str| {
            format!("profold:\n  Scope: User config (all)\n  Command: {command}\n  Args: mcp\n")
        };
        let added = "mcp|add|--scope|user|profold|--|/a b/profold|mcp|\n";
        for (is, want, then) in [
            (String::new(), Done::Added, added.to_string()),
            (get(exe), Done::Already, String::new()),
            (
                get("/old/profold"),
                Done::Replaced,
                format!("mcp|remove|--scope|user|profold|\n{added}"),
            ),
        ] {
            assert_eq!(claude_code(&stand_in(&dir.0, &is), exe).unwrap(), want);
            assert_eq!(calls(&dir.0), format!("mcp|get|profold|\n{then}"));
        }

        let get = |command: &str| {
            let how = json!({ "type": "stdio", "command": command, "args": ["mcp"] });
            format!(
                "WARNING: old\n{}\n",
                json!({ "name": "profold", "transport": how })
            )
        };
        let added = "mcp|add|profold|--|/a b/profold|mcp|\n";
        for (is, want, then) in [
            (String::new(), Done::Added, added),
            (get(exe), Done::Already, ""),
            (get("/old/profold"), Done::Replaced, added),
        ] {
            assert_eq!(codex(&stand_in(&dir.0, &is), exe).unwrap(), want);
            assert_eq!(calls(&dir.0), format!("mcp|get|profold|--json|\n{then}"));
        }
    }

    #[test]
    fn a_client_goes_by_the_name_given_to_the_command() {
        for (name, client) in Client::ALL {
            assert_eq!(Client::named(name), Some(client));
        }
        assert_eq!(Client::named("chatgpt"), None);
        let e = not_installed(Client::Codex, "there is no `codex` command").to_string();
        assert!(e.starts_with("Codex does not seem to be installed"), "{e}");
    }
}
