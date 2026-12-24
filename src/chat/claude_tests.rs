use super::*;
use crate::link::tests::Scratch;

/// `claude -p`, played by a script that says what Claude Code 2.1.312 said.
/// What it does is in the question, and all it is told is written to `told`.
#[cfg(unix)]
const CLAUDE: &str = r##"#!/bin/sh
asked=$(cat)
cat "$HERE/home/tools.json" > "$HERE/tools"
printf '%s\n' "START $PROFOLD_LINK ${ANTHROPIC_API_KEY-none} $(basename "$PWD") $*" "ASKED $asked" >> "$HERE/told"
say() { printf '%s\n' "$1"; }
s='"session_id":"s1"'
stream() { say '{"type":"stream_event",'"$s"',"event":'"$1"'}'; }
result() { say '{"type":"result","subtype":"success","is_error":'"$1"','"$s"',"result":"'"$2"'"}'; }
failed() { say '{"type":"assistant","message":{"content":[{"type":"text","text":"'"$2"'"}]},'"$s"',"error":"'"$1"'"}'; result true "$2"; exit 1; }
case "$*" in *'--resume s1'*) [ -e "$HERE/gone" ] && { rm "$HERE/gone"
  say '{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"s1","errors":["No conversation found with session ID: s1"]}'; exit 1; } ;; esac
say 'not JSON'
say '{"type":"system","subtype":"init",'"$s"',"tools":['"$(cat "$HERE/extra" 2>/dev/null)"'"mcp__profold__run_command"]}'
case "$asked" in
  *hello)
    stream '{"type":"message_start","message":{"id":"m1"}}'
    stream '{"type":"content_block_start","index":0,"content_block":{"type":"tool_use"}}'
    stream '{"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{"}}'
    say '{"type":"assistant",'"$s"',"message":{"id":"m1","content":[{"type":"tool_use","id":"c1","name":"mcp__profold__run_command","input":{"commands":["open 4HHB","color chain"]}}]}}'
    say '{"type":"user",'"$s"',"message":{"content":[{"type":"tool_result","tool_use_id":"c1","content":"ok"}]}}'
    stream '{"type":"message_start","message":{"id":"m2"}}'
    stream '{"type":"content_block_start","index":0,"content_block":{"type":"text"}}'
    stream '{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Haemo"}}'
    stream '{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"globin."}}'
    say '{"type":"assistant",'"$s"',"message":{"id":"m2","content":[{"type":"text","text":"Haemoglobin."}]}}'
    result false Haemoglobin. ;;
  *login) failed authentication_failed 'OAuth session expired' ;;
  *limit) failed rate_limit "You've hit your limit · resets 3pm" ;;
  *die) echo 'it broke' >&2; exit 3 ;;
  *old) echo "error: unknown option '--tools'" >&2; exit 1 ;;
  *wait) exec sleep 60 ;;
esac
"##;

#[cfg(unix)]
struct Bench {
    dir: Scratch,
    out: Arc<Queue<Event>>,
    talk: Talk,
}

#[cfg(unix)]
impl Bench {
    fn new() -> Bench {
        use std::os::unix::fs::PermissionsExt;
        let dir = Scratch::new();
        let program = dir.0.join("claude");
        let here = dir.0.to_str().unwrap();
        let text = CLAUDE.replacen('\n', &format!("\nHERE='{here}'\n"), 1);
        std::fs::write(&program, text).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let setup = Setup {
            program,
            path: std::env::var_os("PATH").unwrap(),
            home: dir.0.join("home"),
            profold: "/a \"b\"/profold".into(),
            key: "1:k".into(),
        };
        let out = Arc::<Queue<Event>>::default();
        let talk = Talk::start(setup, "sonnet".into(), out.clone());
        Bench { dir, out, talk }
    }

    /// Ask, and take all that comes up to the end of the answer.
    fn ask(&self, text: &str) -> Vec<Event> {
        self.talk.ask(text.into());
        self.all()
    }

    fn all(&self) -> Vec<Event> {
        let mut all = Vec::new();
        loop {
            let event = pollster::block_on(self.out.next());
            let over = matches!(event, Event::Done | Event::Stopped | Event::Failed(_));
            all.push(event);
            if over {
                return all;
            }
        }
    }

    fn told(&self) -> String {
        std::fs::read_to_string(self.dir.0.join("told")).unwrap_or_default()
    }
}

#[cfg(unix)]
#[test]
fn an_answer_comes_as_it_is_written_and_the_next_is_in_the_same_chat() {
    let b = Bench::new();
    let text = |text: &str, whole| Event::Text {
        id: "m2/0".into(),
        text: text.into(),
        whole,
    };
    let step = |text: &str, went| Event::Step {
        id: "c1".into(),
        text: text.into(),
        went,
    };
    let mut all = b.ask("hello");
    all.retain(|e| !matches!(e, Event::Doing(_)));
    assert_eq!(
        all,
        [
            step("open 4HHB · color chain", Went::Going),
            step("", Went::Well),
            text("Haemo", false),
            text("globin.", false),
            text("Haemoglobin.", true),
            Event::Done
        ]
    );
    b.talk.model("haiku".into());
    assert_eq!(b.ask("hello").last(), Some(&Event::Done));
    let told = b.told();
    let starts: Vec<&str> = told.lines().filter(|l| l.starts_with("START")).collect();
    assert!(starts[0].contains("--model sonnet") && !starts[0].contains("--resume"));
    assert!(starts[1].contains("--model haiku") && starts[1].contains("--resume s1"));
}

#[cfg(unix)]
#[test]
fn it_is_started_with_profolds_tools_and_nothing_else() {
    let b = Bench::new();
    b.ask("/hello");
    let told = b.told();
    let start = told.lines().next().unwrap();
    // This window's key, in an empty folder.
    assert!(start.starts_with("START 1:k none empty -p "), "{start}");
    for has in [
        "--tools  --setting-sources  --strict-mcp-config",
        "--permission-mode dontAsk",
        "--allowedTools mcp__profold ",
    ] {
        assert!(start.contains(has), "{has} is not in {start}");
    }
    // What was typed is not where a list of what runs would show it, nor
    // is it a command of Claude Code's.
    assert!(!start.contains("hello"));
    assert!(told.contains("ASKED In profold: /hello"));
    let tools = std::fs::read_to_string(b.dir.0.join("tools")).unwrap();
    let tools: Value = serde_json::from_str(&tools).unwrap();
    let profold = &tools["mcpServers"]["profold"];
    assert_eq!(profold["command"], "/a \"b\"/profold");
    assert_eq!(profold["env"]["PROFOLD_LINK"], "${PROFOLD_LINK}");

    // One with a tool of its own is not gone on with.
    std::fs::write(b.dir.0.join("extra"), "\"Bash\",").unwrap();
    assert_eq!(
        b.ask("hello").last(),
        Some(&Event::Failed(Trouble::Other(OLD.into())))
    );
}

#[cfg(unix)]
#[test]
fn it_can_be_stopped_and_asked_again() {
    let b = Bench::new();
    b.talk.ask("wait".into());
    let started = std::time::Instant::now();
    while !b.told().contains("ASKED") {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    b.talk.stop();
    assert_eq!(b.all().last(), Some(&Event::Stopped));
    assert_eq!(b.ask("hello").last(), Some(&Event::Done));
}

#[cfg(unix)]
#[test]
fn what_goes_wrong_is_said_and_the_chat_goes_on() {
    let b = Bench::new();
    let failed = |t| Some(Event::Failed(t));
    let other = |s: &str| failed(Trouble::Other(s.into()));
    assert_eq!(b.ask("login").pop(), failed(Trouble::ClaudeSignedOut));
    // In Claude Code's words, which say when.
    let limit = b.ask("limit").pop();
    assert_eq!(limit, other("You've hit your limit · resets 3pm"));
    let died = b.ask("die").pop();
    assert_eq!(died, other("Claude Code stopped unexpectedly: it broke"));
    assert_eq!(b.ask("old").pop(), other(OLD));
    assert_eq!(b.ask("hello").last(), Some(&Event::Done));

    // A chat that is no longer there is begun again, and that is said.
    std::fs::write(b.dir.0.join("gone"), "").unwrap();
    let all = b.ask("hello");
    assert_eq!(all.last(), Some(&Event::Done));
    assert!(all.iter().any(|e| matches!(e, Event::Note(_))));
    let last = b.told();
    let last = last.lines().rfind(|l| l.starts_with("START")).unwrap();
    assert!(!last.contains("--resume"));
}

#[test]
fn a_question_cannot_be_taken_for_a_command() {
    assert_eq!(question("  /clear "), "In profold: /clear");
    assert_eq!(question("a\u{1b}[2Jb\r\nc\0"), "In profold: a[2Jb\nc");
}

#[test]
fn a_profold_started_by_claude_code_starts_one_that_is_not_part_of_it() {
    for name in ["ANTHROPIC_API_KEY", "CLAUDE_CODE_USE_BEDROCK"] {
        assert!(unwanted(name, false) && unwanted(name, true));
    }
    for name in ["CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ANTHROPIC_BASE_URL"] {
        assert!(!unwanted(name, false) && unwanted(name, true), "{name}");
    }
    for name in ["CLAUDE_CONFIG_DIR", "HOME", "PATH"] {
        assert!(!unwanted(name, false) && !unwanted(name, true), "{name}");
    }
}

/// Signing in is over when Claude Code says so, however it went, or when the
/// user would rather not.
#[cfg(unix)]
#[test]
fn signing_in_is_left_to_claude_code() {
    use std::os::unix::fs::PermissionsExt;
    let dir = Scratch::new();
    let program = dir.0.join("claude");
    let path = std::env::var_os("PATH").unwrap();
    let play = |text: &str| {
        std::fs::write(&program, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
    };
    let go = AtomicBool::new(false);
    play("[ \"$*\" = 'auth login --claudeai' ]");
    assert!(sign_in(&program, &path, &go).unwrap());
    play("exit 1");
    assert!(sign_in(&program, &path, &go).is_err());
    play("exec sleep 60");
    let since = std::time::Instant::now();
    assert!(!sign_in(&program, &path, &AtomicBool::new(true)).unwrap());
    assert!(since.elapsed() < Duration::from_secs(10));
}
