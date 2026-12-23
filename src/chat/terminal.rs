//! Claude Code, opened in a terminal of the user's own with a question
//! already asked. profold starts it and is done: what it says stays there,
//! and signing in to it is between the user and it.
//!
//! The question is whatever was typed or pasted, on its way past a shell.
//! On a Mac and on Linux it is written into a script as one quoted word; on
//! Windows no shell is involved.

use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context as _, Result};

use crate::link;

/// What Claude is started with, but for the question.
pub const COMMAND: &str = "claude --model sonnet";

/// The question as Claude gets it. Begun like this, it cannot be taken for
/// an option, one of Claude's own commands, or a line for its shell. What
/// would steer the terminal is left out.
pub fn question(typed: &str) -> String {
    let fine = |c: &char| *c == '\n' || !c.is_control();
    let typed: String = typed.replace("\r\n", "\n").chars().filter(fine).collect();
    format!("In profold: {}", typed.trim())
}

/// Open a terminal running `claude` on the question, with the key to this
/// window.
pub fn open(claude: &Path, typed: &str, key: &str) -> Result<()> {
    let question = question(typed);
    #[cfg(windows)]
    return windows(claude, &question, key);
    #[cfg(unix)]
    return unix(claude, &question, key);
}

/// One word to a shell, whatever is in it: between single quotes nothing
/// means anything but the closing one.
#[cfg(unix)]
fn quoted(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// What the terminal runs. It takes itself away first, since the question
/// and the key are in it.
#[cfg(unix)]
fn script(claude: &Path, question: &str, key: &str, path: &str) -> Result<String> {
    let claude = claude
        .to_str()
        .context("claude is in a folder whose name cannot be written down")?;
    Ok(format!(
        "#!/bin/sh\nrm -f -- \"$0\"\ncd\nPATH={}\n{}={}\nexport PATH {}\n{} --model sonnet {} || {{\n  \
         printf '\\nClaude Code stopped. Press Return to close this.\\n'\n  read -r _\n}}\n",
        quoted(path),
        link::KEY,
        quoted(key),
        link::KEY,
        quoted(claude),
        quoted(question),
    ))
}

#[cfg(unix)]
fn unix(claude: &Path, question: &str, key: &str) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::settings::file("claude").context("there is no home folder")?;
    link::private_dir(&dir)?;
    let path = crate::connect::search_path().to_string_lossy();
    let name = format!("{}-{}", std::process::id(), stamp());
    // The ending is what has a Mac open it in the terminal.
    let file: PathBuf = dir.join(format!("{name}.command"));
    link::write_private(&file, &script(claude, question, key, &path)?)?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o700))?;
    let opened = started(&file);
    if opened.is_err() {
        let _ = std::fs::remove_file(&file);
    }
    opened
}

#[cfg(unix)]
fn stamp() -> u128 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map(|d| d.as_nanos()).unwrap_or(0)
}

/// Whichever terminal the user has scripts open in.
#[cfg(target_os = "macos")]
fn started(file: &Path) -> Result<()> {
    let done = Command::new("/usr/bin/open").arg(file).status();
    match done {
        Ok(s) if s.success() => Ok(()),
        _ => anyhow::bail!("no terminal could be opened"),
    }
}

/// The terminals there are, the user's choice first, and how each is told
/// what to run.
#[cfg(all(unix, not(target_os = "macos")))]
fn started(file: &Path) -> Result<()> {
    use std::process::Stdio;
    use std::time::Duration;
    let own = std::env::var("TERMINAL").unwrap_or_default();
    let known: [(&str, &[&str]); 13] = [
        (&own, &["-e"]),
        ("x-terminal-emulator", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("kgx", &["--"]),
        ("ptyxis", &["--"]),
        ("konsole", &["-e"]),
        ("xfce4-terminal", &["-x"]),
        ("kitty", &[]),
        ("alacritty", &["-e"]),
        ("ghostty", &["-e"]),
        ("foot", &[]),
        ("wezterm", &["start", "--"]),
        ("xterm", &["-e"]),
    ];
    for (name, how) in known {
        let Ok(program) = which::which(name) else {
            continue;
        };
        let child = Command::new(program)
            .args(how)
            .arg(file)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        // One with no screen to open on says so at once.
        std::thread::sleep(Duration::from_millis(400));
        match child.try_wait() {
            Ok(Some(status)) if !status.success() => continue,
            _ => {
                std::thread::spawn(move || child.wait());
                return Ok(());
            }
        }
    }
    anyhow::bail!("no terminal was found")
}

/// In a console window of its own. The question is an argument, which the
/// standard library quotes, for a program and for a `.cmd` script alike.
#[cfg(windows)]
fn windows(claude: &Path, question: &str, key: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let script = claude
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("cmd") || x.eq_ignore_ascii_case("bat"));
    // A script cannot be given an argument of more than one line.
    let question = match script {
        true => question.replace('\n', " "),
        false => question.to_string(),
    };
    let mut command = Command::new(claude);
    command
        .args(["--model", "sonnet", &question])
        .env("PATH", crate::connect::search_path())
        .env(link::KEY, key)
        .creation_flags(CREATE_NEW_CONSOLE);
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().context("no terminal could be opened")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NASTY: [&str; 12] = [
        "it's \"quoted\" and 'quoted'",
        "$(touch pwned) ${HOME} $HOME",
        "`touch pwned`",
        "one\ntwo\n\nthree",
        "100% %PATH% %% %s",
        "'; touch pwned; echo '",
        "a\\ b\\\\ \\' \\\" \\n",
        "--dangerously-skip-permissions",
        "!touch pwned",
        "& touch pwned | cat > pwned ; # end",
        "~ * ? [a-z] {a,b} <x >pwned",
        "Å α-helix 折りたたみ 🧬",
    ];

    #[test]
    fn a_question_cannot_be_taken_for_anything_else() {
        assert_eq!(question("  --help "), "In profold: --help");
        assert_eq!(question("update"), "In profold: update");
        // What would clear the screen, or type Return, is gone.
        assert_eq!(question("a\u{1b}[2Jb\u{7}\rc\0"), "In profold: a[2Jbc");
        assert_eq!(question("a\r\nb\tc"), "In profold: a\nbc");
    }

    /// The very script a terminal would run, run, with a stand-in that
    /// writes down what it was given.
    #[cfg(unix)]
    #[test]
    fn a_question_reaches_claude_as_it_was_typed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = link::tests::Scratch::new();
        let runnable = |path: &Path, text: &str| {
            std::fs::write(path, text).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        };
        // A folder that is as hard to quote as a question.
        let bin = dir.0.join("it's $HOME `x`");
        std::fs::create_dir(&bin).unwrap();
        let claude = bin.join("claude");
        let out = dir.0.join("out");
        runnable(
            &claude,
            "#!/bin/sh\nprintf '%s\\0' \"$PROFOLD_LINK\" \"$#\" \"$@\" > \"$OUT\"\n",
        );
        for typed in NASTY {
            let file = dir.0.join("ask me.command");
            let path = std::env::var("PATH").unwrap();
            runnable(
                &file,
                &script(&claude, &question(typed), "1:k", &path).unwrap(),
            );
            let done = Command::new(&file)
                .env("OUT", &out)
                .env("HOME", &dir.0)
                .status()
                .unwrap();
            assert!(done.success(), "{typed}");
            let got = std::fs::read_to_string(&out).unwrap();
            let got: Vec<&str> = got.trim_end_matches('\0').split('\0').collect();
            assert_eq!(got, ["1:k", "3", "--model", "sonnet", &question(typed)]);
            assert!(!file.exists(), "the script is still there");
            assert!(!dir.0.join("pwned").exists(), "{typed} was run");
        }
    }

    /// Windows, where a program and a script take their arguments apart by
    /// different rules.
    #[cfg(windows)]
    #[test]
    fn a_question_reaches_a_windows_script_whole() {
        let dir = link::tests::Scratch::new();
        let script = dir.0.join("claude.cmd");
        std::fs::write(&script, "@echo off\r\n>\"%OUT%\" echo %3\r\n").unwrap();
        let out = dir.0.join("out");
        for typed in NASTY {
            let one = question(typed).replace('\n', " ");
            let done = Command::new(&script)
                .args(["--model", "sonnet", &one])
                .env("OUT", &out)
                .current_dir(&dir.0)
                .status()
                .unwrap();
            assert!(done.success(), "{typed}");
            assert!(!dir.0.join("pwned").exists(), "{typed} was run");
        }
    }
}
