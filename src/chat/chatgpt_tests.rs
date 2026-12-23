use super::*;
use crate::link::tests::Scratch;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// A key made for these tests, which signs nothing anyone believes.
const KEY: &str = include_str!("stand_in_key.b64");

type Fields = HashMap<String, String>;

/// OpenAI, played on this computer.
#[derive(Clone)]
pub struct StandIn {
    pub at: String,
    pub heard: Arc<Mutex<Vec<(String, Fields)>>>,
    /// What is put in the next ID token in place of what is right.
    pub twist: Arc<Mutex<Value>>,
    /// What an address answers in place of what it would.
    pub instead: Arc<Mutex<HashMap<String, (u16, Value)>>>,
    pub scope: Arc<Mutex<String>>,
    nonce: Arc<Mutex<String>>,
    count: Arc<std::sync::atomic::AtomicUsize>,
}

fn pair() -> ring::rsa::KeyPair {
    let der: String = KEY.split_whitespace().collect();
    let der = base64::engine::general_purpose::STANDARD
        .decode(der)
        .unwrap();
    ring::rsa::KeyPair::from_der(&der).unwrap()
}

impl StandIn {
    pub fn new() -> StandIn {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let this = StandIn {
            at: format!("http://{}", socket.local_addr().unwrap()),
            heard: Arc::default(),
            twist: Arc::new(Mutex::new(json!({}))),
            instead: Arc::default(),
            scope: Arc::new(Mutex::new(SCOPES.into())),
            nonce: Arc::default(),
            count: Arc::default(),
        };
        let that = this.clone();
        std::thread::spawn(move || {
            for stream in socket.incoming().flatten() {
                let that = that.clone();
                std::thread::spawn(move || that.serve(stream));
            }
        });
        this
    }

    fn serve(&self, mut stream: TcpStream) -> Option<()> {
        use std::io::Read;
        let mut lines = BufReader::new(stream.try_clone().ok()?);
        let first = String::from_utf8(read_line(&mut lines, 1 << 16).ok()??).ok()?;
        let path = first.split(' ').nth(1)?.to_string();
        let mut fields = Fields::new();
        let mut size = 0;
        loop {
            let line = String::from_utf8(read_line(&mut lines, 1 << 16).ok()??).ok()?;
            let Some((k, v)) = line.trim().split_once(": ") else {
                break;
            };
            match k.to_ascii_lowercase().as_str() {
                "content-length" => size = v.parse().ok()?,
                "authorization" => drop(fields.insert("authorization".into(), v.into())),
                _ => {}
            }
        }
        let mut body = vec![0; size];
        lines.read_exact(&mut body).ok()?;
        for field in String::from_utf8(body).ok()?.split('&') {
            if let Some((k, v)) = field.split_once('=') {
                fields.insert(k.into(), unsafe_text(v));
            }
        }
        let (status, said) = self.answer(&path, &fields);
        self.heard.lock().unwrap().push((path, fields));
        let said = said.to_string();
        write!(
            stream,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{said}",
            said.len()
        )
        .ok()
    }

    fn answer(&self, path: &str, fields: &Fields) -> (u16, Value) {
        if let Some(other) = self.instead.lock().unwrap().get(path) {
            return other.clone();
        }
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        match path {
            "/keys" => {
                let key = pair();
                let part = |b: &[u8]| {
                    let zeros = b.iter().take_while(|b| **b == 0).count();
                    URL_SAFE_NO_PAD.encode(&b[zeros..])
                };
                let public: ring::rsa::PublicKeyComponents<Vec<u8>> = key.public().into();
                let (n, e) = (part(&public.n), part(&public.e));
                (
                    200,
                    json!({ "keys": [{ "kty": "RSA", "kid": "k", "n": n, "e": e }] }),
                )
            }
            "/token" => {
                let mut said = json!({
                    "access_token": format!("access-{n}"), "refresh_token": format!("refresh-{n}"),
                    "token_type": "Bearer", "expires_in": 3600,
                    "scope": self.scope.lock().unwrap().clone(),
                });
                if fields["grant_type"] == "authorization_code" {
                    said["id_token"] = json!(self.id_token(&fields["client_id"]));
                }
                (200, said)
            }
            "/revoke" => (200, json!({})),
            "/v1/models" => (
                200,
                json!({ "models": [
                    { "slug": "gpt-9-sol", "display_name": "GPT-9 Sol", "visibility": "list" },
                    { "slug": "gpt-9-luna", "display_name": "GPT-9 Luna", "visibility": "list" },
                    { "slug": "gpt-9-luna-x", "display_name": "Secret", "visibility": "hide" },
                ] }),
            ),
            _ => (404, json!({})),
        }
    }

    fn id_token(&self, client: &str) -> String {
        let mut claims = json!({
            "iss": self.at, "aud": client, "sub": "someone", "email": "someone@example.com",
            "exp": now() + 3600, "iat": now(), "nonce": self.nonce.lock().unwrap().clone(),
        });
        for (k, v) in self.twist.lock().unwrap().as_object().unwrap() {
            claims[k] = v.clone();
        }
        let mut head = json!({ "alg": "RS256", "kid": "k" });
        if let Some(alg) = claims["alg"].as_str() {
            head["alg"] = json!(alg);
        }
        let part = |v: &Value| URL_SAFE_NO_PAD.encode(v.to_string());
        let mut text = format!("{}.{}", part(&head), part(&claims));
        let key = pair();
        let mut signature = vec![0; key.public().modulus_len()];
        key.sign(
            &ring::signature::RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            text.as_bytes(),
            &mut signature,
        )
        .unwrap();
        if claims["forged"] == true {
            text = format!("{}.{}", part(&head), part(&json!({ "sub": "another" })));
        }
        format!("{text}.{}", URL_SAFE_NO_PAD.encode(signature))
    }

    /// A browser whose user says yes, and is sent back with `more`.
    pub fn browser(&self, address: String, more: &str) -> Fields {
        let (_, query) = address.split_once('?').unwrap();
        let ask: Fields = query
            .split('&')
            .filter_map(|f| f.split_once('='))
            .map(|(k, v)| (k.to_string(), unsafe_text(v)))
            .collect();
        *self.nonce.lock().unwrap() = ask["nonce"].clone();
        let back = format!("{}?state={}&{more}", ask["redirect_uri"], ask["state"]);
        std::thread::spawn(move || call(&back));
        ask
    }

    pub fn sent(&self, path: &str) -> Vec<Fields> {
        let heard = self.heard.lock().unwrap();
        heard
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, f)| f.clone())
            .collect()
    }

    /// Signed in, as an app new to it.
    pub fn signed_in(&self, dir: &Path) -> Accounts {
        let accounts = Accounts::at(dir, Site::stand_in(&self.at));
        let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
            self.browser(a, "code=c&client_id=oaiapp_1");
        });
        assert!(done.unwrap());
        accounts
    }
}

fn call(url: &str) -> String {
    let agent = ureq::Agent::config_builder().build().new_agent();
    let mut said = agent.get(url).call().unwrap();
    said.body_mut().read_to_string().unwrap()
}

#[test]
fn signing_in_asks_as_openai_says_and_keeps_what_comes() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = Accounts::at(&dir.0, Site::stand_in(&openai.at));
    assert_eq!(accounts.who(), None);
    assert_eq!(accounts.token(None), Err(Without::SignedOut));

    let mut ask = Fields::new();
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        assert!(a.starts_with(&format!("{}/authorize?", openai.at)));
        ask = openai.browser(a, "code=the%2Fcode&client_id=oaiapp_1");
    });
    assert!(done.unwrap());
    assert_eq!(ask["client_id"], "dynamic_agent_client");
    assert_eq!(ask["agent_name_hint"], "profold");
    assert_eq!(ask["response_type"], "code");
    assert_eq!(ask["resource"], format!("{}/v1", openai.at));
    assert_eq!(ask["code_challenge_method"], "S256");
    assert!(ask["ext_agent_host_id"].starts_with("urn:uuid:"));
    assert!(ask["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(ask["redirect_uri"].ends_with("/auth/callback"));

    let trade = &openai.sent("/token")[0];
    assert_eq!(trade["client_id"], "oaiapp_1");
    assert_eq!(trade["code"], "the/code");
    assert_eq!(trade["redirect_uri"], ask["redirect_uri"]);
    assert_eq!(trade["resource"], ask["resource"]);
    assert!(!trade.contains_key("client_secret"));
    use sha2::Digest;
    let proof = sha2::Sha256::digest(trade["code_verifier"].as_bytes());
    assert_eq!(URL_SAFE_NO_PAD.encode(proof), ask["code_challenge"]);

    let who = accounts.who().unwrap();
    assert_eq!(who.email.as_deref(), Some("someone@example.com"));
    assert!(who.plan);
    let token = accounts.token(None).unwrap();
    assert!(token.starts_with("access-"));
    // Good for a while, so nothing more is asked.
    assert_eq!(openai.sent("/token").len(), 1);
    let models = accounts.models(&token).unwrap();
    let slugs: Vec<&str> = models.iter().map(|m| m.slug.as_str()).collect();
    assert_eq!(slugs, ["gpt-9-sol", "gpt-9-luna"]);
    let bearer = &openai.sent("/v1/models")[0]["authorization"];
    assert_eq!(*bearer, format!("Bearer {token}"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&accounts.file()), 0o600);
        assert_eq!(mode(&dir.0), 0o700);
    }

    // Again, it is known who asks, and which of their accounts.
    let mut again = Fields::new();
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        again = openai.browser(a, "code=c");
    });
    assert!(done.unwrap());
    assert_eq!(again["client_id"], "oaiapp_1");
    assert!(again.contains_key("id_token_hint"));
    assert!(!again.contains_key("agent_name_hint"));
    assert_eq!(again["ext_agent_host_id"], ask["ext_agent_host_id"]);
    for fresh in ["state", "nonce", "code_challenge"] {
        assert_ne!(again[fresh], ask[fresh]);
    }
}

#[test]
fn a_sign_in_that_is_not_right_is_turned_down() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = Accounts::at(&dir.0, Site::stand_in(&openai.at));
    for (twist, why) in [
        (
            json!({ "iss": "https://elsewhere.example" }),
            "not for profold",
        ),
        (json!({ "aud": "oaiapp_2" }), "not for profold"),
        (
            json!({ "aud": ["oaiapp_1", "oaiapp_2"] }),
            "not for profold",
        ),
        (json!({ "exp": 1000 }), "expired"),
        (json!({ "nonce": "older" }), "not the one asked for"),
        (json!({ "sub": "" }), "not the one asked for"),
        (json!({ "alg": "none" }), "not signed as it should be"),
        (json!({ "forged": true }), "not signed by OpenAI"),
    ] {
        *openai.twist.lock().unwrap() = twist.clone();
        let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
            openai.browser(a, "code=c&client_id=oaiapp_1");
        });
        let e = done.unwrap_err().to_string();
        assert!(e.contains(why), "{twist}: {e}");
        assert_eq!(accounts.who(), None, "{twist}");
    }
    *openai.twist.lock().unwrap() = json!({});
    for (more, why) in [
        ("error=access_denied", "did not allow it"),
        ("code=c", "did not finish"),
        ("code=c&client_id=dynamic_agent_client", "did not finish"),
    ] {
        let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
            openai.browser(a, more);
        });
        let e = done.unwrap_err().to_string();
        assert!(e.contains(why), "{more}: {e}");
    }
    let cancelled = accounts.sign_in(false, &AtomicBool::new(true), |_| {});
    assert!(cancelled.unwrap_err().to_string().contains("cancelled"));
}

#[test]
fn only_the_browser_it_sent_is_listened_to() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = Accounts::at(&dir.0, Site::stand_in(&openai.at));
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        let back = a.split("redirect_uri=").nth(1).unwrap();
        let back = unsafe_text(back.split('&').next().unwrap());
        let that = openai.clone();
        std::thread::spawn(move || {
            // A page guessing at the port, and one that knows the way but
            // not the word.
            let root = back.trim_end_matches(CALLBACK).to_string();
            assert!(call(&format!("{root}/")).contains("nothing here"));
            let not = "not the sign-in";
            assert!(call(&format!("{back}?code=x&state=guess")).contains(not));
            assert!(call(&format!("{back}?error=access_denied&state=guess")).contains(not));
            that.browser(a, "code=c&client_id=oaiapp_1");
        });
    });
    assert!(done.unwrap());
}

#[test]
fn a_token_near_its_end_or_refused_is_changed_once() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = openai.signed_in(&dir.0);
    let first = accounts.token(None).unwrap();
    let mut is = accounts.read();
    let old = is["refresh_token"].as_str().unwrap().to_string();
    is["ends"] = json!(now() + 60);
    accounts.write(&is).unwrap();

    // Asked by four at a time, as two windows may.
    let all: Vec<_> = (0..4)
        .map(|_| {
            let a = accounts.clone();
            std::thread::spawn(move || a.token(None).unwrap())
        })
        .collect();
    let got: Vec<String> = all.into_iter().map(|t| t.join().unwrap()).collect();
    assert!(got.iter().all(|t| *t == got[0] && *t != first));
    let sent = openai.sent("/token");
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["grant_type"], "refresh_token");
    assert_eq!(sent[1]["refresh_token"], old);
    assert_eq!(sent[1]["client_id"], "oaiapp_1");
    assert!(!sent[1].contains_key("scope"));
    assert_ne!(accounts.read()["refresh_token"], old);

    // One turned down is changed whatever its age; one that was already
    // changed for another is not changed again.
    let next = accounts.token(Some(&got[0])).unwrap();
    assert_ne!(next, got[0]);
    assert_eq!(accounts.token(Some(&got[0])).unwrap(), next);

    // It cannot be renewed for now: nothing is forgotten, and what still
    // has a while is used.
    openai
        .instead
        .lock()
        .unwrap()
        .insert("/token".into(), (503, json!({})));
    assert!(matches!(
        accounts.token(Some(&next)),
        Err(Without::Other(_))
    ));
    let mut is = accounts.read();
    is["ends"] = json!(now() + 300);
    accounts.write(&is).unwrap();
    assert_eq!(accounts.token(None).unwrap(), next);
    // Ended for good: signed out, and the tokens gone.
    let ended = json!({ "error": "invalid_grant" });
    openai
        .instead
        .lock()
        .unwrap()
        .insert("/token".into(), (400, ended));
    assert_eq!(accounts.token(Some(&next)), Err(Without::SignedOut));
    assert_eq!(accounts.who(), None);
    let kept = std::fs::read_to_string(accounts.file()).unwrap();
    assert!(
        !kept.contains("access-") && !kept.contains("refresh-"),
        "{kept}"
    );
    assert_eq!(accounts.before().as_deref(), Some("someone@example.com"));
}

#[test]
fn the_plan_is_used_only_if_allowed() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = Accounts::at(&dir.0, Site::stand_in(&openai.at));
    *openai.scope.lock().unwrap() = "openid profile email offline_access".into();
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        openai.browser(a, "code=c&client_id=oaiapp_1");
    });
    assert!(!done.unwrap());
    assert_eq!(accounts.token(None), Err(Without::NoPlan));
    // Asked again, ChatGPT is to ask about the plan again.
    *openai.scope.lock().unwrap() = SCOPES.into();
    let mut ask = Fields::new();
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        ask = openai.browser(a, "code=c");
    });
    assert!(done.unwrap());
    assert_eq!(ask["prompt"], "consent");
    assert!(accounts.token(None).is_ok());
}

#[test]
fn signing_out_ends_it_there_and_here() {
    let (dir, openai) = (Scratch::new(), StandIn::new());
    let accounts = openai.signed_in(&dir.0);
    let refresh = accounts.read()["refresh_token"].clone();
    assert!(accounts.sign_out().unwrap());
    let told = &openai.sent("/revoke")[0];
    assert_eq!(told["token"], refresh);
    assert_eq!(told["token_type_hint"], "refresh_token");
    assert_eq!(told["client_id"], "oaiapp_1");
    assert_eq!(accounts.who(), None);
    let kept = accounts.read();
    assert_eq!(kept["client_id"], "oaiapp_1");
    for gone in ["access_token", "refresh_token", "id_token"] {
        assert!(kept[gone].is_null(), "{gone}");
    }
    // Another person at the same registration is not let in by mistake.
    *openai.twist.lock().unwrap() = json!({ "sub": "another" });
    let done = accounts.sign_in(false, &AtomicBool::new(false), |a| {
        openai.browser(a, "code=c");
    });
    assert!(done.unwrap_err().to_string().contains("another account"));
    // But is as one new here.
    let done = accounts.sign_in(true, &AtomicBool::new(false), |a| {
        openai.browser(a, "code=c&client_id=oaiapp_2");
    });
    assert!(done.unwrap());

    // OpenAI cannot be told: signed out here all the same, and it is said.
    openai
        .instead
        .lock()
        .unwrap()
        .insert("/revoke".into(), (500, json!({})));
    assert!(!accounts.sign_out().unwrap());
    assert_eq!(accounts.who(), None);
}

#[test]
fn what_is_said_of_an_error_repeats_nothing_secret() {
    let said = json!({ "error": "bad thing <b>refresh-1</b>", "refresh_token": "refresh-1" });
    assert_eq!(code(400, &said), "400, badthingbrefresh-1b");
    assert_eq!(code(400, &json!({ "message": "refresh-1" })), "400");
}
