use super::*;
use crate::chat::chatgpt::tests::StandIn;
use crate::link::tests::Scratch;

/// `codex app-server`, played by a script. What it does with a question is
/// in the question, and all it is told is written to `told`.
#[cfg(unix)]
const APP_SERVER: &str = r##"#!/bin/sh
cd "$CODEX_HOME" || exit 1
printf '%s\n' "START $ACCESS_TOKEN $PROFOLD_LINK ${OPENAI_API_KEY-none} $*" >> told
turn='"threadId":"t1","turnId":"u1"'
end() { printf '%s\n' '{"method":"turn/completed","params":{"threadId":"t1","turn":{"id":"u1","status":"'"$1"'","error":'"${2:-null}"'}}}'; }
item() { printf '%s\n' '{"method":"item/'"$1"'","params":{'"$turn"',"item":'"$2"'}}'; }
delta() { printf '%s\n' '{"method":"item/agentMessage/delta","params":{'"$turn"',"itemId":"m1","delta":"'"$1"'"}}'; }
while IFS= read -r line; do
  printf '%s\n' "$line" >> told
  id=${line#*\"id\":}; id=${id%%,*}
  ok() { printf '%s\n' '{"id":'"$id"',"result":'"$1"'}'; }
  case "$line" in
    *'"method":"initialize"'*) echo 'not JSON'; echo '{"method":"something/new","params":{}}'; ok '{}' ;;
    *'"method":"thread/start"'*) ok '{"thread":{"id":"t1"},"sandbox":{"type":"'"$(cat sandbox 2>/dev/null || echo readOnly)"'"}}' ;;
    *'"method":"thread/resume"'*) ok '{"thread":{"id":"t1"},"sandbox":{"type":"readOnly"}}' ;;
    *'"method":"turn/interrupt"'*) ok '{}'; delta late; end interrupted ;;
    *'"method":"turn/start"'*)
      # Now and then before it is said that the turn has begun.
      item started '{"type":"mcpToolCall","id":"c1","server":"profold","tool":"run_command","status":"inProgress","arguments":{"commands":["open 4HHB","color chain"]}}'
      ok '{"turn":{"id":"u1"}}'
      case "$line" in
        *'"text":"hello"'*)
          item completed '{"type":"mcpToolCall","id":"c1","server":"profold","tool":"run_command","status":"completed","arguments":{"commands":["open 4HHB","color chain"]}}'
          item started '{"type":"agentMessage","id":"m1","text":""}'
          delta 'Haemo'; delta 'globin.'
          item completed '{"type":"agentMessage","id":"m1","text":"Haemoglobin."}'
          end completed ;;
        *'"text":"leave"'*)
          for m in item/commandExecution/requestApproval item/fileChange/requestApproval execCommandApproval item/permissions/requestApproval mcpServer/elicitation/request who/knows; do
            printf '%s\n' '{"id":"r-'"$m"'","method":"'"$m"'","params":{}}'
            IFS= read -r line; printf '%s\n' "$line" >> told
          done
          end completed ;;
        *'"text":"die"'*) echo "fatal: $ACCESS_TOKEN is no good" >&2; exit 3 ;;
        *'"text":"wait"'*) ;;
        *'"text":"limit"'*) end failed '{"message":"exceeded retry limit, last status: 429 Too Many Requests","codexErrorInfo":{"responseTooManyFailedAttempts":{"httpStatusCode":429}}}' ;;
      esac ;;
  esac
done
echo END >> told
"##;

#[cfg(unix)]
struct Bench {
    dir: Scratch,
    openai: StandIn,
    out: Arc<Queue<Event>>,
    talk: Option<Talk>,
}

#[cfg(unix)]
impl Bench {
    fn new() -> Bench {
        use std::os::unix::fs::PermissionsExt;
        let (dir, openai) = (Scratch::new(), StandIn::new());
        let accounts = openai.signed_in(&dir.0.join("chatgpt"));
        let program = dir.0.join("codex");
        std::fs::write(&program, APP_SERVER).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let setup = Setup {
            program,
            path: std::env::var_os("PATH").unwrap(),
            home: dir.0.join("home"),
            profold: "/a \"b\"/profold".into(),
            key: "1:k".into(),
            accounts,
        };
        let out = Arc::<Queue<Event>>::default();
        let talk = Talk::start(setup, None, out.clone());
        Bench {
            dir,
            openai,
            out,
            talk: Some(talk),
        }
    }

    fn ask(&self, text: &str) {
        self.talk.as_ref().unwrap().ask(text.into());
    }

    /// All that comes up to the end of the answer.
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
        std::fs::read_to_string(self.dir.0.join("home/told")).unwrap_or_default()
    }

    fn until(&self, word: &str) {
        let started = Instant::now();
        while !self.told().contains(word) {
            assert!(started.elapsed() < Duration::from_secs(20), "never {word}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[cfg(unix)]
#[test]
fn an_answer_comes_as_it_is_written_and_the_next_is_in_the_same_chat() {
    let mut b = Bench::new();
    b.ask("hello");
    let all = b.all();
    let text = |text: &str, whole| Event::Text {
        id: "m1".into(),
        text: text.into(),
        whole,
    };
    let step = |went| Event::Step {
        id: "c1".into(),
        text: "open 4HHB · color chain".into(),
        went,
    };
    let models = match &all[1] {
        Event::Models(all, model) => {
            assert_eq!(all.len(), 2);
            // Not the first, but the inexpensive one.
            assert_eq!(model, "gpt-9-luna");
            all[1].slug.clone()
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(models, "gpt-9-luna");
    assert_eq!(
        all[2..],
        [
            step(Went::Going),
            step(Went::Well),
            text("Haemo", false),
            text("globin.", false),
            text("Haemoglobin.", true),
            Event::Done
        ]
    );
    b.ask("hello");
    assert_eq!(b.all().last(), Some(&Event::Done));
    let told = b.told();
    assert_eq!(told.matches("START").count(), 1);
    assert_eq!(told.matches("\"thread/start\"").count(), 1);
    assert_eq!(told.matches("\"turn/start\"").count(), 2);

    // Put away, the chat is deleted, and Codex ends.
    b.talk = None;
    b.until("END");
    assert!(b.told().contains("\"thread/delete\""));
}

#[cfg(unix)]
#[test]
fn it_is_started_with_profolds_tools_and_nothing_else() {
    let b = Bench::new();
    b.ask("leave");
    assert_eq!(b.all().last(), Some(&Event::Done));
    let told = b.told();
    let start = told.lines().next().unwrap();
    // This window's key and no key to an API, on the plan's token.
    assert!(start.starts_with("START access-"), "{start}");
    assert!(start.contains(" 1:k none app-server "), "{start}");
    for has in [
        r#"mcp_servers.profold.command="/a \"b\"/profold""#,
        r#"mcp_servers.profold.args=["mcp"]"#,
        r#"model_provider="openai_chatgpt_plan""#,
        r#"model_providers.openai_chatgpt_plan.env_key="ACCESS_TOKEN""#,
        r#"sandbox_mode="read-only""#,
        "features.shell_tool=false",
        "features.apps=false",
    ] {
        assert!(start.contains(has), "{has} is not in {start}");
    }
    // The token is not where a list of what runs would show it.
    let args = start.split("app-server").nth(1).unwrap();
    assert!(!args.contains("access-"));
    let new = told
        .lines()
        .find(|l| l.contains("\"thread/start\""))
        .unwrap();
    let new: Value = serde_json::from_str(new).unwrap();
    assert_eq!(new["params"]["sandbox"], "read-only");
    assert_eq!(new["params"]["approvalPolicy"], "never");
    assert_eq!(new["params"]["environments"], json!([]));

    // All it asked leave for was refused.
    let answers: Vec<Value> = told
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["id"].is_string())
        .collect();
    assert_eq!(answers.len(), 6);
    let said = |m: &str| {
        let id = format!("r-{m}");
        answers.iter().find(|a| a["id"] == id).unwrap().clone()
    };
    let decision = |m: &str| said(m)["result"]["decision"].clone();
    assert_eq!(decision("item/commandExecution/requestApproval"), "decline");
    assert_eq!(decision("item/fileChange/requestApproval"), "decline");
    assert_eq!(decision("execCommandApproval"), "denied");
    let leave = said("item/permissions/requestApproval");
    assert_eq!(leave["result"]["permissions"], json!({}));
    let asked = said("mcpServer/elicitation/request");
    assert_eq!(asked["result"]["action"], "decline");
    assert_eq!(said("who/knows")["error"]["code"], -32601);
}

#[cfg(unix)]
#[test]
fn one_that_is_not_held_to_reading_is_not_asked() {
    let b = Bench::new();
    std::fs::create_dir_all(b.dir.0.join("home")).unwrap();
    std::fs::write(b.dir.0.join("home/sandbox"), "dangerFullAccess").unwrap();
    b.ask("hello");
    let last = b.all().pop();
    assert_eq!(last, Some(Event::Failed(Trouble::Other(OLD.into()))));
    assert!(!b.told().contains("turn/start"));
}

#[cfg(unix)]
#[test]
fn it_can_be_stopped_and_asked_again() {
    let b = Bench::new();
    b.ask("wait");
    b.until("turn/start");
    std::thread::sleep(Duration::from_millis(100));
    b.talk.as_ref().unwrap().stop();
    let all = b.all();
    assert_eq!(all.last(), Some(&Event::Stopped));
    // What still came once it was told to stop is not shown.
    assert!(!all.iter().any(|e| matches!(e, Event::Text { .. })));
    assert!(b.told().contains("turn/interrupt"));
    b.ask("hello");
    assert_eq!(b.all().last(), Some(&Event::Done));
}

#[cfg(unix)]
#[test]
fn what_goes_wrong_is_said_and_the_chat_goes_on() {
    let b = Bench::new();
    b.ask("limit");
    assert_eq!(b.all().last(), Some(&Event::Failed(Trouble::Limit)));
    b.ask("die");
    match b.all().pop() {
        Some(Event::Failed(Trouble::Died(said))) => {
            // Its last words, without the token in them.
            assert_eq!(said, "fatal: … is no good");
        }
        other => panic!("{other:?}"),
    }
    // Started again, in the same chat.
    b.ask("hello");
    assert_eq!(b.all().last(), Some(&Event::Done));
    let told = b.told();
    assert_eq!(told.matches("START").count(), 2);
    assert_eq!(told.matches("\"thread/start\"").count(), 1);
    assert_eq!(told.matches("\"thread/resume\"").count(), 1);
    let turns = told.matches("\"turn/start\"").count();
    assert_eq!(told.matches("\"environments\":[]").count(), turns + 1);

    // Turned down by OpenAI, the token is changed, and once only.
    let turned_down = (401, json!({ "error": { "code": "invalid" } }));
    let b = Bench::new();
    let models = "/v1/models".to_string();
    b.openai.instead.lock().unwrap().insert(models, turned_down);
    b.ask("hello");
    assert_eq!(b.all().last(), Some(&Event::Failed(Trouble::SignedOut)));
    assert_eq!(b.openai.sent("/token").len(), 2);
}

#[test]
fn codexs_errors_are_told_apart() {
    // As codex-cli 0.157.1 gave them, against a server that answered so.
    let status = |n: u16, why: &str| {
        json!({ "codexErrorInfo": "other", "message": format!(
            "unexpected status {n} {why}: The message, url: http://127.0.0.1/v1/responses") })
    };
    let cases = [
        (status(403, "Forbidden"), Trouble::NotAllowed),
        (status(401, "Unauthorized"), Trouble::SignedOut),
        (status(503, "Service Unavailable"), Trouble::Busy),
        (
            json!({ "message": "exceeded retry limit, last status: 429 Too Many Requests",
                "codexErrorInfo": { "responseTooManyFailedAttempts": { "httpStatusCode": 429 } } }),
            Trouble::Limit,
        ),
        (
            json!({ "message": "Connection failed: error sending request",
                "codexErrorInfo": { "httpConnectionFailed": { "httpStatusCode": null } } }),
            Trouble::Offline,
        ),
        (
            json!({ "codexErrorInfo": "usageLimitExceeded", "message": "x" }),
            Trouble::Limit,
        ),
        (
            json!({ "codexErrorInfo": "contextWindowExceeded", "message": "x" }),
            Trouble::TooLong,
        ),
        (
            json!({ "codexErrorInfo": { "somethingNew": {} }, "message": "New" }),
            Trouble::Other("New".into()),
        ),
    ];
    for (e, want) in cases {
        assert_eq!(trouble(&e), want, "{e}");
    }
    assert!(matches!(trouble(&Value::Null), Trouble::Other(_)));
}

#[test]
fn an_inexpensive_model_is_picked() {
    let all = |slugs: &[&str]| -> Vec<Model> {
        let model = |s: &&str| Model {
            slug: s.to_string(),
            name: s.to_string(),
        };
        slugs.iter().map(model).collect()
    };
    let pick = |slugs: &[&str]| inexpensive(&all(slugs));
    assert_eq!(pick(&["a-sol", "a-luna", "b-luna"]).unwrap(), "a-luna");
    assert_eq!(pick(&["a", "a-mini"]).unwrap(), "a-mini");
    assert_eq!(pick(&["a", "b"]).unwrap(), "a");
    assert_eq!(pick(&[]), None);
}
