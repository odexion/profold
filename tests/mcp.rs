//! `profold mcp` as a client starts it: the real program, over its standard
//! input and output. The window is played by the test, since a machine that
//! tests may have no screen; `src/ui/remote.rs` tests the real one.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

struct Client {
    child: Child,
    to: Option<ChildStdin>,
    from: BufReader<ChildStdout>,
}

impl Client {
    fn new(dir: &Path) -> Client {
        let mut child = Command::new(env!("CARGO_BIN_EXE_profold"))
            .arg("mcp")
            .env("PROFOLD_MCP_DIR", dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Client {
            to: child.stdin.take(),
            from: BufReader::new(child.stdout.take().unwrap()),
            child,
        }
    }

    fn say(&mut self, v: Value) {
        writeln!(self.to.as_mut().unwrap(), "{v}").unwrap();
    }

    fn hear(&mut self) -> Value {
        let mut line = String::new();
        self.from.read_line(&mut line).unwrap();
        serde_json::from_str(&line).expect("only messages on stdout")
    }

    fn call(&mut self, id: u64, tool: &str, args: Value) {
        self.say(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call",
            "params": { "name": tool, "arguments": args, "_meta": { "progressToken": 7 } } }));
    }
}

fn switch(dir: &Path, to: &str) {
    let done = Command::new(env!("CARGO_BIN_EXE_profold"))
        .args(["mcp", to])
        .env("PROFOLD_MCP_DIR", dir)
        .output()
        .unwrap();
    assert!(done.status.success());
}

#[test]
fn a_client_talks_to_a_window_through_the_program() {
    let dir: PathBuf = std::env::temp_dir().join(format!("profold-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut client = Client::new(&dir);
    client.say(
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "test", "version": "0" } } }),
    );
    let hello = client.hear();
    assert_eq!(hello["result"]["serverInfo"]["name"], "profold");
    client.say(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    client.say(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let tools = client.hear();
    let names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"run_command") && names.contains(&"picture"));

    // Off until it is turned on, and then there is still no window.
    client.call(3, "describe", json!({}));
    let said = client.hear();
    assert_eq!(said["result"]["isError"], true);
    let text = said["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("profold mcp on"), "{text}");
    switch(&dir, "on");
    client.call(4, "describe", json!({}));
    let said = client.hear();
    let text = said["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("No profold window"), "{text}");

    // A window, as far as the program can tell.
    let window = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = window.local_addr().unwrap().port();
    let file = json!({ "port": port, "token": "open sesame" }).to_string();
    std::fs::write(dir.join("1.json"), file).unwrap();
    let played = std::thread::spawn(move || {
        let (stream, _) = window.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
        let mut heard =
            || -> Value { serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap() };
        assert_eq!(heard()["token"], "open sesame");
        writeln!(&stream, "{}", json!({ "profold": "0" })).unwrap();
        let ask = heard();
        writeln!(&stream, "{}", json!({ "progress": "Drawing" })).unwrap();
        let answer = json!({ "text": "a view", "png": "aGVsbG8=" });
        writeln!(&stream, "{answer}").unwrap();
        ask
    });
    client.call(5, "picture", json!({ "width": 300 }));
    let progress = client.hear();
    assert_eq!(progress["method"], "notifications/progress");
    assert_eq!(progress["params"]["progressToken"], 7);
    assert_eq!(progress["params"]["message"], "Drawing");
    let said = client.hear();
    assert_eq!(
        (&said["id"], &said["result"]["isError"]),
        (&json!(5), &json!(false))
    );
    let image = json!({ "type": "image", "data": "aGVsbG8=", "mimeType": "image/png" });
    assert_eq!(said["result"]["content"][0], image);
    let ask = played.join().unwrap();
    assert_eq!(
        (&ask["tool"], &ask["args"]["width"]),
        (&json!("picture"), &json!(300))
    );

    // It goes when its client does.
    drop(client.to.take());
    assert!(client.child.wait().unwrap().success());
    switch(&dir, "off");
    let _ = std::fs::remove_dir_all(&dir);
}
