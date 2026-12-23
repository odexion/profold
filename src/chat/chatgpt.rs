//! Sign in with ChatGPT, for the chat bar: OpenAI's own way for an
//! open-source app to have Codex answer on a person's ChatGPT plan.
//!
//! The system's browser does the signing in; what comes back, to a port on
//! this computer, is a code, which is traded for tokens (OAuth with PKCE and
//! no secret). They are kept in `~/.profold/chatgpt`, in files only the user
//! can read, and go to OpenAI and to the Codex that profold starts. Nothing
//! here puts one in an error, a log or a URL.
//!
//! <https://developers.openai.com/siwc/token-sharing-open-source>

use std::io::{BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context as _, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde_json::{json, Value};

use crate::link::{private_dir, read_line, write_private};

/// Where the plan's use is shown, and the app can be disconnected.
pub const USAGE: &str = "https://chatgpt.com/settings/usage";

/// Who a new app asks as, before it has a name of its own from OpenAI.
const NEWCOMER: &str = "dynamic_agent_client";
const PLAN: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CALLBACK: &str = "/auth/callback";

/// How long the browser is waited for.
const PATIENCE: Duration = Duration::from_secs(15 * 60);
/// A token this near its end, in seconds, is changed for a new one, so that
/// one an answer begins with lasts it out.
const NEARLY: u64 = 15 * 60;

/// Where everything is asked.
#[derive(Clone)]
pub struct Site {
    issuer: String,
    authorize: String,
    token: String,
    revoke: String,
    keys: String,
    /// What the plan is used through, and the tokens are for.
    pub api: String,
}

impl Site {
    fn openai() -> Site {
        let auth = "https://auth.openai.com";
        Site {
            issuer: auth.into(),
            authorize: format!("{auth}/api/accounts/authorize"),
            token: format!("{auth}/api/accounts/oauth/token"),
            revoke: format!("{auth}/api/accounts/oauth/revoke"),
            keys: format!("{auth}/.well-known/jwks.json"),
            api: "https://api.openai.com/v1".into(),
        }
    }

    /// All of it played by one server on this computer, for tests.
    pub fn stand_in(at: &str) -> Site {
        Site {
            issuer: at.into(),
            authorize: format!("{at}/authorize"),
            token: format!("{at}/token"),
            revoke: format!("{at}/revoke"),
            keys: format!("{at}/keys"),
            api: format!("{at}/v1"),
        }
    }
}

/// Why there is no token to be had.
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Without {
    SignedOut,
    /// Signed in, but not let use the plan.
    NoPlan,
    Offline,
    Other(String),
}

/// Who is signed in, as far as the window says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Who {
    pub email: Option<String>,
    /// Whether the plan may be used.
    pub plan: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    pub slug: String,
    pub name: String,
}

/// The accounts signed in with, and how to reach OpenAI about them.
#[derive(Clone)]
pub struct Accounts {
    dir: PathBuf,
    pub site: Site,
}

impl Accounts {
    /// The user's own. `PROFOLD_CHATGPT` has a stand-in on this computer
    /// play OpenAI, for trying the app out, with accounts kept apart.
    pub fn here() -> Option<Accounts> {
        let stand_in = std::env::var("PROFOLD_CHATGPT")
            .ok()
            .filter(|at| at.starts_with("http://127.0.0.1:"));
        Some(match stand_in {
            Some(at) => Accounts {
                dir: crate::settings::file("chatgpt-stand-in")?,
                site: Site::stand_in(&at),
            },
            None => Accounts {
                dir: crate::settings::file("chatgpt")?,
                site: Site::openai(),
            },
        })
    }

    #[cfg(test)]
    pub fn at(dir: &std::path::Path, site: Site) -> Accounts {
        Accounts {
            dir: dir.into(),
            site,
        }
    }

    // -- what is kept --------------------------------------------------------

    fn file(&self) -> PathBuf {
        self.dir.join("account.json")
    }

    fn read(&self) -> Value {
        std::fs::read_to_string(self.file())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| json!({}))
    }

    fn write(&self, account: &Value) -> Result<()> {
        private_dir(&self.dir)?;
        write_private(&self.file(), &account.to_string()).context("could not keep the sign-in")
    }

    /// Held while the tokens are changed. A refresh token is good once, so
    /// two windows must not both use it.
    fn alone(&self) -> Result<std::fs::File> {
        private_dir(&self.dir)?;
        let lock = std::fs::File::create(self.dir.join("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    /// What this computer is called: a number, the same from the first
    /// sign-in on, that says nothing of whose it is.
    fn host(&self) -> Result<String> {
        let path = self.dir.join("host");
        if let Ok(host) = std::fs::read_to_string(&path) {
            if host.starts_with("urn:uuid:") {
                return Ok(host);
            }
        }
        let mut b = random::<16>()?;
        b[6] = b[6] & 0x0f | 0x40;
        b[8] = b[8] & 0x3f | 0x80;
        let hex: String = b.iter().map(|b| format!("{b:02x}")).collect();
        let host = format!(
            "urn:uuid:{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        );
        write_private(&path, &host)?;
        Ok(host)
    }

    pub fn who(&self) -> Option<Who> {
        let is = self.read();
        is["refresh_token"].as_str()?;
        Some(Who {
            email: is["email"].as_str().map(str::to_string),
            plan: allowed(&is),
        })
    }

    /// The email of whoever signed out here last, to offer them first.
    pub fn before(&self) -> Option<String> {
        let is = self.read();
        is["client_id"].as_str()?;
        Some(is["email"].as_str().unwrap_or("the same account").into())
    }

    // -- signing in ----------------------------------------------------------

    /// Sign in, in the browser that `open` opens at an address. `another`
    /// is for an account not used here before. True where the plan may be
    /// used too.
    pub fn sign_in(
        &self,
        another: bool,
        cancel: &AtomicBool,
        open: impl FnOnce(String),
    ) -> Result<bool> {
        private_dir(&self.dir)?;
        let was = match another {
            true => json!({}),
            false => self.read(),
        };
        let known = was["client_id"].as_str();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let back = format!(
            "http://127.0.0.1:{}{CALLBACK}",
            listener.local_addr()?.port()
        );
        let (state, nonce, verifier) = (secret()?, secret()?, secret()?);
        let challenge = {
            use sha2::Digest;
            URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(verifier.as_bytes()))
        };
        let host = self.host()?;
        let mut ask = vec![
            ("client_id", known.unwrap_or(NEWCOMER)),
            ("ext_agent_host_id", &host),
            ("response_type", "code"),
            ("redirect_uri", &back),
            ("scope", SCOPES),
            ("resource", &self.site.api),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
        ];
        match known {
            None => ask.push(("agent_name_hint", "profold")),
            Some(_) => {
                if let Some(id) = was["id_token"].as_str() {
                    ask.push(("id_token_hint", id));
                }
                // Signed in, and the plan not allowed: ask about it again.
                if was["refresh_token"].is_string() && !allowed(&was) {
                    ask.push(("prompt", "consent"));
                }
            }
        }
        open(format!("{}?{}", self.site.authorize, form(&ask)));

        let (stream, came) = self.wait(&listener, &state, cancel)?;
        let done = self
            .alone()
            .and_then(|_alone| self.trade(&came, &was, known, &back, &verifier, &nonce));
        say(
            stream,
            match &done {
                Ok(_) => "Signed in. You can close this and go back to profold.",
                Err(_) => "That did not work. Go back to profold to see why.",
            },
        );
        done
    }

    /// Wait for the browser to come back. Whoever else calls is sent away.
    fn wait(
        &self,
        listener: &TcpListener,
        state: &str,
        cancel: &AtomicBool,
    ) -> Result<(TcpStream, Vec<(String, String)>)> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            if cancel.load(Ordering::SeqCst) {
                bail!("the sign-in was cancelled");
            }
            let Ok((stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let Some(came) = heard(&stream) else {
                say(stream, "There is nothing here.");
                continue;
            };
            let one = |key: &str| -> Option<&str> {
                let mut all = came.iter().filter(|(k, _)| k == key);
                let (_, v) = all.next()?;
                all.next().is_none().then_some(v)
            };
            if one("state") != Some(state) || one("iss").is_some_and(|i| i != self.site.issuer) {
                say(stream, "This is not the sign-in profold is waiting for.");
                continue;
            }
            if let Some(e) = one("error") {
                let why = match e {
                    "access_denied" => "you did not allow it".to_string(),
                    other => format!("ChatGPT said {}", plain(other)),
                };
                say(
                    stream,
                    "Not signed in. You can close this and go back to profold.",
                );
                bail!("not signed in: {why}");
            }
            if one("code").is_none() {
                say(stream, "This is not the sign-in profold is waiting for.");
                continue;
            }
            return Ok((stream, came));
        }
        bail!("the browser did not come back in time");
    }

    /// The code for tokens, checked, and kept.
    fn trade(
        &self,
        came: &[(String, String)],
        was: &Value,
        known: Option<&str>,
        back: &str,
        verifier: &str,
        nonce: &str,
    ) -> Result<bool> {
        let get = |key: &str| came.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let client = match (known, get("client_id")) {
            (Some(k), Some(c)) if c != k => bail!("ChatGPT answered for another app"),
            (Some(k), _) => k,
            (None, Some(c)) if c != NEWCOMER => c,
            _ => bail!("ChatGPT did not finish setting profold up"),
        };
        let (status, said) = self.post(
            &self.site.token,
            &[
                ("grant_type", "authorization_code"),
                ("client_id", client),
                ("code", get("code").unwrap_or_default()),
                ("code_verifier", verifier),
                ("redirect_uri", back),
                ("resource", &self.site.api),
            ],
        )?;
        if status != 200 {
            bail!(
                "ChatGPT would not sign profold in ({})",
                code(status, &said)
            );
        }
        let id = said["id_token"]
            .as_str()
            .context("ChatGPT did not say who you are")?;
        let claims = self.checked(id, client, nonce)?;
        if known.is_some() && was["subject"] != claims["sub"] {
            bail!("that is another account; choose “Use another account” for it");
        }
        let mut account = json!({
            "issuer": self.site.issuer,
            "client_id": client,
            "subject": claims["sub"],
            "email": claims["email"],
            "id_token": id,
        });
        self.take(&mut account, &said)?;
        self.write(&account)?;
        Ok(allowed(&account))
    }

    /// Put what a token answer says into the account.
    fn take(&self, account: &mut Value, said: &Value) -> Result<()> {
        let access = said["access_token"].as_str().context("no token came")?;
        account["access_token"] = json!(access);
        account["ends"] = json!(now() + said["expires_in"].as_u64().unwrap_or(3600));
        for key in ["refresh_token", "scope", "id_token"] {
            if said[key].is_string() {
                account[key] = said[key].clone();
            }
        }
        if !account["refresh_token"].is_string() {
            bail!("ChatGPT did not let profold stay signed in");
        }
        Ok(())
    }

    /// What an ID token says, once it is sure who says it, to whom and when.
    fn checked(&self, token: &str, client: &str, nonce: &str) -> Result<Value> {
        let parts: Vec<&str> = token.split('.').collect();
        let [head, body, signature] = parts[..] else {
            bail!("the sign-in is not signed");
        };
        let part = |text: &str| -> Result<Value> {
            Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text)?)?)
        };
        let (header, claims) = (part(head)?, part(body)?);
        if header["alg"] != "RS256" {
            bail!("the sign-in is not signed as it should be");
        }
        let (_, keys) = self.get(&self.site.keys, None)?;
        let key = keys["keys"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|k| k["kid"] == header["kid"] && k["kty"] == "RSA")
            .context("the sign-in is signed with a key OpenAI does not list")?;
        let number = |name: &str| URL_SAFE_NO_PAD.decode(key[name].as_str().unwrap_or_default());
        ring::signature::RsaPublicKeyComponents {
            n: number("n")?,
            e: number("e")?,
        }
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            format!("{head}.{body}").as_bytes(),
            &URL_SAFE_NO_PAD.decode(signature)?,
        )
        .map_err(|_| anyhow!("the sign-in is not signed by OpenAI"))?;

        let to_us = match &claims["aud"] {
            Value::Array(all) => {
                all.iter().any(|a| a == client) && (all.len() == 1 || claims["azp"] == client)
            }
            one => one == client,
        };
        if claims["iss"] != self.site.issuer || !to_us {
            bail!("the sign-in is not for profold");
        }
        // Clocks may be a minute apart.
        if claims["exp"].as_u64().is_none_or(|e| e + 60 < now()) {
            bail!("the sign-in has expired; is this computer's clock right?");
        }
        if claims["nonce"] != nonce || claims["sub"].as_str().is_none_or(str::is_empty) {
            bail!("the sign-in is not the one asked for");
        }
        Ok(claims)
    }

    // -- using it ------------------------------------------------------------

    /// A token to use the plan with, a new one if the last is `refused` or
    /// near its end.
    pub fn token(&self, refused: Option<&str>) -> Result<String, Without> {
        if self.who().is_none() {
            return Err(Without::SignedOut);
        }
        let other = |e: anyhow::Error| Without::Other(format!("{e:#}"));
        let _alone = self.alone().map_err(other)?;
        // Another window may have been at it meanwhile.
        let mut is = self.read();
        let Some(refresh) = is["refresh_token"].as_str().map(str::to_string) else {
            return Err(Without::SignedOut);
        };
        if !allowed(&is) {
            return Err(Without::NoPlan);
        }
        let has = is["access_token"].as_str().unwrap_or_default().to_string();
        let good = !has.is_empty() && refused != Some(&has);
        let left = is["ends"].as_u64().unwrap_or(0).saturating_sub(now());
        if good && left > NEARLY {
            return Ok(has);
        }
        let client = is["client_id"].as_str().unwrap_or_default().to_string();
        let asked = self.post(
            &self.site.token,
            &[
                ("grant_type", "refresh_token"),
                ("client_id", &client),
                ("refresh_token", &refresh),
                ("resource", &self.site.api),
            ],
        );
        match asked {
            Ok((200, said)) => {
                self.take(&mut is, &said).map_err(other)?;
                self.write(&is).map_err(other)?;
                match allowed(&is) {
                    true => Ok(is["access_token"].as_str().unwrap_or_default().into()),
                    false => Err(Without::NoPlan),
                }
            }
            Ok((_, said)) if spent(&said) => {
                forget(&mut is);
                self.write(&is).map_err(other)?;
                Err(Without::SignedOut)
            }
            // It cannot be renewed now, and still has a while.
            _ if good && left > 60 => Ok(has),
            Ok((status, said)) => Err(Without::Other(format!(
                "ChatGPT would not renew the sign-in ({})",
                code(status, &said)
            ))),
            Err(_) => Err(Without::Offline),
        }
    }

    /// The models this account can use, in OpenAI's order; or the status
    /// that came instead, if anything did.
    pub fn models(&self, token: &str) -> Result<Vec<Model>, Option<u16>> {
        let (status, said) = self
            .get(&format!("{}/models", self.site.api), Some(token))
            .map_err(|_| None)?;
        if status != 200 {
            return Err(Some(status));
        }
        Ok(said["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["visibility"] == "list")
            .filter_map(|m| {
                let slug = m["slug"].as_str()?.to_string();
                let name = m["display_name"].as_str().unwrap_or(&slug).to_string();
                Some(Model { slug, name })
            })
            .collect())
    }

    /// Sign out here, and have OpenAI end it. False where OpenAI could not
    /// be told. Which account it was is remembered, for next time.
    pub fn sign_out(&self) -> Result<bool> {
        let _alone = self.alone()?;
        let mut is = self.read();
        let mut told = true;
        if let Some(refresh) = is["refresh_token"].as_str() {
            let client = is["client_id"].as_str().unwrap_or_default();
            let ask = [
                ("token", refresh),
                ("token_type_hint", "refresh_token"),
                ("client_id", client),
            ];
            told = [0, 500, 1500].into_iter().any(|wait| {
                std::thread::sleep(Duration::from_millis(wait));
                matches!(self.post(&self.site.revoke, &ask), Ok((200, _)))
            });
        }
        forget(&mut is);
        self.write(&is)?;
        Ok(told)
    }

    // -- the wire ------------------------------------------------------------

    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            // What is sent is for that address alone.
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .new_agent()
    }

    fn post(&self, url: &str, fields: &[(&str, &str)]) -> Result<(u16, Value)> {
        let sent = Self::agent()
            .post(url)
            .content_type("application/x-www-form-urlencoded")
            .send(form(fields));
        Self::answer(sent)
    }

    fn get(&self, url: &str, token: Option<&str>) -> Result<(u16, Value)> {
        let mut ask = Self::agent().get(url);
        if let Some(token) = token {
            ask = ask.header("Authorization", format!("Bearer {token}"));
        }
        Self::answer(ask.call())
    }

    fn answer(
        came: std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<(u16, Value)> {
        let mut came = came.map_err(|_| anyhow!("ChatGPT could not be reached"))?;
        let text = came
            .body_mut()
            .read_to_string()
            .map_err(|_| anyhow!("ChatGPT could not be reached"))?;
        let said = serde_json::from_str(&text).unwrap_or_default();
        Ok((came.status().as_u16(), said))
    }
}

fn allowed(account: &Value) -> bool {
    account["scope"]
        .as_str()
        .is_some_and(|s| s.split(' ').any(|s| s == PLAN))
}

/// All that lets anyone in, gone; who it was stays.
fn forget(account: &mut Value) {
    if let Some(all) = account.as_object_mut() {
        all.retain(|k, _| matches!(k.as_str(), "issuer" | "client_id" | "subject" | "email"));
    }
}

/// Whether a refresh token was turned down for good.
fn spent(said: &Value) -> bool {
    let is = |c: &Value| {
        matches!(
            c.as_str(),
            Some(
                "invalid_grant"
                    | "invalid_refresh_token"
                    | "token_expired"
                    | "refresh_token_expired"
                    | "refresh_token_invalidated"
                    | "refresh_token_reused"
            )
        )
    };
    is(&said["error"]) || is(&said["error"]["code"]) || is(&said["code"])
}

/// What went wrong, by its short name if it has one: never the whole
/// answer, which may repeat what it was sent.
fn code(status: u16, said: &Value) -> String {
    let named = said["error"].as_str().or(said["error"]["code"].as_str());
    match named {
        Some(c) => format!("{status}, {}", plain(c)),
        None => status.to_string(),
    }
}

/// A word from outside, fit to show.
fn plain(word: &str) -> String {
    let fine = |c: &char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    word.chars().filter(fine).take(60).collect()
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map(|d| d.as_secs()).unwrap_or(0)
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random numbers: {e}"))?;
    Ok(bytes)
}

fn secret() -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(random::<32>()?))
}

/// Fields as a form or an address has them.
fn form(fields: &[(&str, &str)]) -> String {
    let safe = |text: &str| -> String {
        text.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(b).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    let all: Vec<String> = fields
        .iter()
        .map(|(k, v)| format!("{}={}", safe(k), safe(v)))
        .collect();
    all.join("&")
}

fn unsafe_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 2;
            }
            (b'+', _) => out.push(b' '),
            (b, _) => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a browser calls with, if it calls where it was sent.
fn heard(stream: &TcpStream) -> Option<Vec<(String, String)>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    let mut lines = BufReader::new(stream);
    let line = String::from_utf8(read_line(&mut lines, 16 << 10).ok()??).ok()?;
    // The rest of what it says is read, or it would take being hung up on
    // for a failure.
    while read_line(&mut lines, 16 << 10).ok()??.len() > 1 {}
    let at = line.strip_prefix("GET ")?.split(' ').next()?;
    let (path, query) = at.split_once('?')?;
    (path == CALLBACK).then(|| {
        query
            .split('&')
            .filter_map(|f| f.split_once('='))
            .map(|(k, v)| (unsafe_text(k), unsafe_text(v)))
            .collect()
    })
}

/// Say it in the browser.
fn say(mut stream: TcpStream, text: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>profold</title><body style=\"font:16px \
         system-ui;display:grid;place-items:center;height:90vh;color:#222\"><p>{text}</p>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
}

#[cfg(test)]
#[path = "chatgpt_tests.rs"]
pub mod tests;
