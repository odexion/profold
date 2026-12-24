//! The line between a running window and `profold mcp`, which are two
//! processes: a loopback socket on a port the system picks, and a random
//! token without which nothing is answered.
//!
//! Nothing listens until the user says so, with `profold mcp on` or `mcp on`
//! in the console. That is remembered as a file `on` in `~/.profold/mcp`,
//! and each window that listens keeps its port and token beside it in a
//! file only the user can read.
//!
//! Beside that, a window can listen for one program it has started itself,
//! whatever the switch says: the port and token are given to that program
//! alone, in its environment, and not left where others look for them. What
//! the chat bar starts reaches its window that way, and nothing else does.
//!
//! One connection carries one request, as lines of JSON: the token, then
//! the request; back come a greeting, any lines of progress, and the answer.

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::task::{Poll, Waker};
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use serde_json::{json, Value};

/// The longest line taken from a stranger, and from someone let in.
const GREETING: usize = 1 << 10;
const REQUEST: usize = 4 << 20;
/// The longest answer: a picture, as base64.
const ANSWER: usize = 64 << 20;

/// Where the switch and the windows' ports are kept. `PROFOLD_MCP_DIR` puts
/// them elsewhere, for tests.
pub fn dir() -> Option<PathBuf> {
    match std::env::var_os("PROFOLD_MCP_DIR") {
        Some(d) if !cfg!(test) => Some(d.into()),
        _ => crate::settings::file("mcp"),
    }
}

/// Whether the user has let other programs drive the window.
pub fn enabled(dir: &Path) -> bool {
    dir.join("on").is_file()
}

/// Let them, or stop them.
pub fn switch(dir: &Path, on: bool) -> Result<()> {
    if on {
        private_dir(dir)?;
        std::fs::write(dir.join("on"), "").context("could not turn the link on")
    } else {
        match std::fs::remove_file(dir.join("on")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                Err(e).context("could not turn the link off")
            }
            _ => Ok(()),
        }
    }
}

/// A folder only the user can look into. On Windows, one under the user's
/// profile already is.
pub fn private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("could not make {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Write a file that only the user can read, whole or not at all.
pub fn write_private(path: &Path, text: &str) -> Result<()> {
    let part = path.with_extension("part");
    let _ = std::fs::remove_file(&part);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&part)?.write_all(text.as_bytes())?;
    std::fs::rename(&part, path)?;
    Ok(())
}

fn token() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random token: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Compared without saying, by how long it takes, how much of it was right.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// The next line without its end, or `None` where there are no more. One
/// longer than `most` is refused rather than held.
pub fn read_line(from: &mut impl BufRead, most: usize) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let n = from.take(most as u64 + 1).read_until(b'\n', &mut line)?;
    if n == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if n > most {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the line is too long",
        ));
    }
    Ok(Some(line))
}

fn send(to: &mut impl Write, v: &Value) -> io::Result<()> {
    // In one write, so that it goes at once.
    to.write_all(format!("{v}\n").as_bytes())?;
    to.flush()
}

// -- the window's end -------------------------------------------------------

/// Something asked of the window.
pub struct Job {
    pub ask: Value,
    /// Lines of `{"progress": …}`, then the answer, which has none.
    pub reply: mpsc::Sender<Value>,
    /// Whoever asked has gone, or no longer wants it.
    pub cancelled: Arc<AtomicBool>,
}

/// What has been asked and not yet taken up, handed from the connections'
/// threads to the window's.
pub type Inbox = Queue<Job>;

/// Things handed from other threads to the window's.
pub struct Queue<T>(Mutex<(VecDeque<T>, Option<Waker>)>);

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Queue(Mutex::default())
    }
}

impl<T> Queue<T> {
    pub fn push(&self, job: T) {
        let mut inner = self.0.lock().expect("not poisoned");
        inner.0.push_back(job);
        if let Some(w) = inner.1.take() {
            w.wake();
        }
    }

    pub async fn next(&self) -> T {
        std::future::poll_fn(|cx| {
            let mut inner = self.0.lock().expect("not poisoned");
            match inner.0.pop_front() {
                Some(job) => Poll::Ready(job),
                None => {
                    inner.1 = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        })
        .await
    }
}

type Open = Arc<Mutex<HashMap<u64, TcpStream>>>;

/// Where the program a window has started finds that window: `port:token`.
pub const KEY: &str = "PROFOLD_LINK";

/// A window listening. Dropped, it stops, and hangs up on whoever is on.
pub struct Listener {
    /// Where its port and token are for others to find, if they are.
    file: Option<PathBuf>,
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    open: Open,
}

impl Listener {
    pub fn start(dir: &Path, inbox: Arc<Inbox>) -> Result<Listener> {
        private_dir(dir)?;
        let (mut listener, token) = Self::open(inbox)?;
        let file = dir.join(format!("{}.json", std::process::id()));
        write_private(
            &file,
            &json!({ "port": listener.addr.port(), "token": token }).to_string(),
        )?;
        listener.file = Some(file);
        Ok(listener)
    }

    /// Listen for whoever is given the key that comes back, and nobody else:
    /// it is not written down, and the switch has no say in it.
    pub fn private(inbox: Arc<Inbox>) -> Result<(Listener, String)> {
        let (listener, token) = Self::open(inbox)?;
        let key = format!("{}:{token}", listener.addr.port());
        Ok((listener, key))
    }

    fn open(inbox: Arc<Inbox>) -> Result<(Listener, String)> {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let addr = socket.local_addr()?;
        let token = token()?;
        let stop = Arc::new(AtomicBool::new(false));
        let open = Open::default();
        std::thread::spawn({
            let (stop, open, token) = (stop.clone(), open.clone(), token.clone());
            move || {
                static COUNT: AtomicU64 = AtomicU64::new(0);
                for stream in socket.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(stream) = stream else {
                        // Out of file handles, say: not worth spinning over.
                        std::thread::sleep(Duration::from_millis(100));
                        continue;
                    };
                    let Ok(kept) = stream.try_clone() else {
                        continue;
                    };
                    let id = COUNT.fetch_add(1, Ordering::Relaxed);
                    open.lock().expect("not poisoned").insert(id, kept);
                    let (token, inbox, open) = (token.clone(), inbox.clone(), open.clone());
                    std::thread::spawn(move || {
                        let _ = answer(stream, &token, &inbox);
                        open.lock().expect("not poisoned").remove(&id);
                    });
                }
            }
        });
        let listener = Listener {
            file: None,
            addr,
            stop,
            open,
        };
        Ok((listener, token))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(file) = &self.file {
            let _ = std::fs::remove_file(file);
        }
        for stream in self.open.lock().expect("not poisoned").values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
        // The thread is waiting for a caller; this is the last.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
    }
}

/// One caller, from its token to its answer.
fn answer(mut stream: TcpStream, token: &str, inbox: &Inbox) -> Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut lines = BufReader::new(stream.try_clone()?);
    let first = read_line(&mut lines, GREETING)?.unwrap_or_default();
    let known = serde_json::from_slice::<Value>(&first)
        .ok()
        .and_then(|v| v["token"].as_str().map(|t| same(t, token)))
        .unwrap_or(false);
    if !known {
        send(&mut stream, &json!({ "refused": "that is not the token" }))?;
        bail!("a caller without the token");
    }
    send(&mut stream, &json!({ "profold": crate::update::VERSION }))?;
    let Some(line) = read_line(&mut lines, REQUEST)? else {
        return Ok(());
    };
    let ask = serde_json::from_slice(&line)?;
    let (reply, answers) = mpsc::channel();
    let cancelled = Arc::new(AtomicBool::new(false));
    inbox.push(Job {
        ask,
        reply,
        cancelled: cancelled.clone(),
    });
    loop {
        match answers.recv_timeout(Duration::from_millis(200)) {
            Ok(v) => {
                let last = v.get("progress").is_none();
                if send(&mut stream, &v).is_err() {
                    cancelled.store(true, Ordering::SeqCst);
                    return Ok(());
                }
                if last {
                    return Ok(());
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if hung_up(&stream) {
                    cancelled.store(true, Ordering::SeqCst);
                    return Ok(());
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                send(&mut stream, &json!({ "gone": true }))?;
                return Ok(());
            }
        }
    }
}

fn hung_up(stream: &TcpStream) -> bool {
    if stream.set_nonblocking(true).is_err() {
        return true;
    }
    let gone = match stream.peek(&mut [0]) {
        Ok(n) => n == 0,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    };
    stream.set_nonblocking(false).is_err() || gone
}

/// This process's own listening, kept in step with the switch.
struct Here {
    inbox: Arc<Inbox>,
    listener: Option<Listener>,
    /// The window has closed: there is nothing left to drive.
    closed: bool,
}

static HERE: OnceLock<Mutex<Here>> = OnceLock::new();

/// Listen whenever the switch is on, whoever turns it, from here until the
/// window closes. What is asked comes to the inbox given back.
pub fn attend() -> Arc<Inbox> {
    let inbox = Arc::new(Inbox::default());
    let _ = HERE.set(Mutex::new(Here {
        inbox: inbox.clone(),
        listener: None,
        closed: false,
    }));
    // A look at one file every two seconds, so that `profold mcp on` in a
    // terminal reaches the windows already open.
    std::thread::spawn(|| {
        while refresh() {
            std::thread::sleep(Duration::from_secs(2));
        }
    });
    inbox
}

/// Start or stop listening, as the switch says. False once the window has
/// closed.
pub fn refresh() -> bool {
    let (Some(here), Some(dir)) = (HERE.get(), dir()) else {
        return false;
    };
    let mut here = here.lock().expect("not poisoned");
    if here.closed {
        return false;
    }
    match (enabled(&dir), here.listener.is_some()) {
        (true, false) => here.listener = Listener::start(&dir, here.inbox.clone()).ok(),
        (false, true) => here.listener = None,
        _ => {}
    }
    true
}

/// Stop listening for good.
pub fn close() {
    if let Some(here) = HERE.get() {
        let mut here = here.lock().expect("not poisoned");
        here.closed = true;
        here.listener = None;
    }
}

// -- the other end ----------------------------------------------------------

/// A connection to a window that has let us in.
pub struct Line {
    stream: TcpStream,
    lines: BufReader<TcpStream>,
    /// The file it was found by, which names the window.
    pub window: PathBuf,
}

/// The windows listening, the one opened last first.
fn windows(dir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, p)| p).collect()
}

/// Reach a window: `last`, spoken to before, if it is still there, or else
/// the one opened last.
pub fn connect(dir: &Path, last: Option<&Path>) -> Option<Line> {
    let mut windows = windows(dir);
    windows.sort_by_key(|w| Some(w.as_path()) != last);
    windows.into_iter().find_map(|file| {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
        let port = u16::try_from(v["port"].as_u64()?).ok()?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        match TcpStream::connect_timeout(&addr, Duration::from_secs(3)) {
            Ok(stream) => Line::greet(stream, v["token"].as_str()?, file).ok(),
            Err(e) => {
                // Left by a window that did not get to tidy up.
                if e.kind() == io::ErrorKind::ConnectionRefused {
                    let _ = std::fs::remove_file(&file);
                }
                None
            }
        }
    })
}

/// Reach the window whose key this is, or no window.
pub fn reach(key: &str) -> Option<Line> {
    let (port, token) = key.split_once(':')?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port.parse().ok()?));
    let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).ok()?;
    Line::greet(stream, token, PathBuf::new()).ok()
}

impl Line {
    fn greet(mut stream: TcpStream, token: &str, window: PathBuf) -> Result<Line> {
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        send(&mut stream, &json!({ "token": token }))?;
        let mut lines = BufReader::new(stream.try_clone()?);
        let hello = read_line(&mut lines, GREETING)?.unwrap_or_default();
        let hello: Value = serde_json::from_slice(&hello)?;
        if hello["profold"].as_str().is_none() {
            bail!("refused");
        }
        // Work takes as long as it takes. On Windows each handle to a socket
        // has a limit of its own, and it is `lines` that is read.
        stream.set_read_timeout(None)?;
        lines.get_ref().set_read_timeout(None)?;
        Ok(Line {
            stream,
            lines,
            window,
        })
    }

    /// A handle to hang up with from another thread.
    pub fn handle(&self) -> io::Result<TcpStream> {
        self.stream.try_clone()
    }

    /// Ask, and wait for the answer, passing on what is said meanwhile.
    pub fn ask(mut self, ask: &Value, mut progress: impl FnMut(&str)) -> Result<Value> {
        send(&mut self.stream, ask).context("profold hung up")?;
        loop {
            let line = read_line(&mut self.lines, ANSWER)
                .context("profold hung up")?
                .ok_or_else(|| anyhow!("profold closed before it answered"))?;
            let v: Value = serde_json::from_slice(&line).context("profold's answer")?;
            match v["progress"].as_str() {
                Some(p) => progress(p),
                None => return Ok(v),
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A folder of its own for each test, gone when it is dropped.
    pub struct Scratch(pub PathBuf);

    impl Scratch {
        pub fn new() -> Self {
            let d = std::env::temp_dir().join(format!("profold-link-{}", token().unwrap()));
            std::fs::create_dir_all(&d).unwrap();
            Scratch(d)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A window that says back what it was asked.
    fn echo(inbox: Arc<Inbox>) {
        std::thread::spawn(move || {
            pollster::block_on(async {
                loop {
                    let job = inbox.next().await;
                    let _ = job.reply.send(json!({ "progress": "thinking" }));
                    let _ = job.reply.send(json!({ "heard": job.ask }));
                }
            })
        });
    }

    /// The limit on the greeting is not one on the work.
    #[test]
    fn a_slow_answer_is_waited_for() {
        let dir = Scratch::new();
        let inbox = Arc::new(Inbox::default());
        let _listener = Listener::start(&dir.0, inbox.clone()).unwrap();
        std::thread::spawn(move || {
            let job = pollster::block_on(inbox.next());
            std::thread::sleep(Duration::from_secs(6));
            let _ = job.reply.send(json!({ "heard": job.ask }));
        });
        let line = connect(&dir.0, None).expect("a window is listening");
        let said = line.ask(&json!("slow"), |_| ()).unwrap();
        assert_eq!(said["heard"], "slow");
    }

    fn endpoint(dir: &Path) -> (PathBuf, Value) {
        let file = windows(dir).pop().expect("a window is listening");
        let v = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        (file, v)
    }

    #[test]
    fn a_private_line_is_for_its_key_alone_and_ends_with_it() {
        let dir = Scratch::new();
        let inbox = Arc::new(Inbox::default());
        echo(inbox.clone());
        let (listener, key) = Listener::private(inbox).unwrap();
        // Nothing for other programs to find it by, and no switch turned.
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        let said = reach(&key).unwrap().ask(&json!("hello"), |_| {}).unwrap();
        assert_eq!(said["heard"], "hello");
        let port = key.split(':').next().unwrap();
        assert!(reach(&format!("{port}:{}", "0".repeat(64))).is_none());
        assert!(reach("nonsense").is_none());
        drop(listener);
        assert!(reach(&key).is_none());
    }

    #[test]
    fn a_window_answers_whoever_has_the_token() {
        let dir = Scratch::new();
        let inbox = Arc::new(Inbox::default());
        echo(inbox.clone());
        let listener = Listener::start(&dir.0, inbox).unwrap();
        for n in 0..3 {
            let mut said = Vec::new();
            let line = connect(&dir.0, None).expect("let in");
            let v = line
                .ask(&json!({ "n": n }), |p| said.push(p.to_string()))
                .unwrap();
            assert_eq!(v["heard"]["n"], n);
            assert_eq!(said, ["thinking"]);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&endpoint(&dir.0).0), 0o600);
            assert_eq!(mode(&dir.0), 0o700);
        }
        // Stopped, it is neither found nor there to be reached.
        let addr = listener.addr;
        drop(listener);
        assert!(windows(&dir.0).is_empty());
        std::thread::sleep(Duration::from_millis(50));
        assert!(TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_err());
    }

    #[test]
    fn without_the_token_nothing_is_asked_of_the_window() {
        let dir = Scratch::new();
        let inbox = Arc::new(Inbox::default());
        let _listener = Listener::start(&dir.0, inbox.clone()).unwrap();
        let (_, v) = endpoint(&dir.0);
        let port = v["port"].as_u64().unwrap() as u16;
        let right = v["token"].as_str().unwrap();
        assert_eq!(right.len(), 64);
        let nearly = format!(
            "{}{}",
            &right[..63],
            if right.ends_with('0') { 1 } else { 0 }
        );
        for first in [
            json!({ "token": nearly }).to_string(),
            json!({ "token": "" }).to_string(),
            json!({ "tool": "run_command" }).to_string(),
            // What a web page could send.
            "POST / HTTP/1.1\r\nHost: localhost\r\n\r".to_string(),
            "x".repeat(5000),
        ] {
            let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
            let _ = s.write_all(format!("{first}\n{{\"tool\":\"run_command\"}}\n").as_bytes());
            let mut said = String::new();
            let _ = s.read_to_string(&mut said);
            assert!(!said.contains("\"profold\""), "{first:.40} was let in");
        }
        assert!(inbox.0.lock().unwrap().0.is_empty());
    }

    #[test]
    fn a_window_that_died_is_passed_over_and_tidied() {
        let dir = Scratch::new();
        // A port that was free a moment ago.
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let stale = dir.0.join("1.json");
        std::fs::write(&stale, json!({ "port": port, "token": "x" }).to_string()).unwrap();
        std::fs::write(dir.0.join("2.json"), "not json").unwrap();
        assert!(connect(&dir.0, None).is_none());
        #[cfg(unix)]
        assert!(!stale.exists());
    }

    #[test]
    fn hanging_up_cancels_what_was_asked() {
        let dir = Scratch::new();
        let inbox = Arc::new(Inbox::default());
        let _listener = Listener::start(&dir.0, inbox.clone()).unwrap();
        let line = connect(&dir.0, None).unwrap();
        let hang_up = line.handle().unwrap();
        let asked = std::thread::spawn(move || line.ask(&json!({}), |_| {}));
        let job = pollster::block_on(inbox.next());
        assert!(!job.cancelled.load(Ordering::SeqCst));
        hang_up.shutdown(Shutdown::Both).unwrap();
        assert!(asked.join().unwrap().is_err());
        for _ in 0..100 {
            if job.cancelled.load(Ordering::SeqCst) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the window was never told");
    }

    #[test]
    fn the_switch_is_a_file() {
        let dir = Scratch::new();
        assert!(!enabled(&dir.0));
        switch(&dir.0, true).unwrap();
        assert!(enabled(&dir.0));
        switch(&dir.0, false).unwrap();
        switch(&dir.0, false).unwrap();
        assert!(!enabled(&dir.0));
    }
}
