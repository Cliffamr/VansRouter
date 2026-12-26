//! Devin's command line program: port of `executors/devin-cli.js` and of
//! `resolveDevinBin`. Each request starts the program the user has installed
//! and signed in to, and talks to it in ACP (JSON-RPC, a message per line).

use crate::executor::{Ready, Request, Upstream};
use crate::log;
use bytes::Bytes;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;
use vr_core::js::{self, J, JMut, Value};
use vr_core::obj;

const PLACE: &str = "devin://acp/stdio";
/// What the program gets to see of the environment.
const SEEN: [&str; 13] = [
    "PATH", "HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP", "SystemRoot", "WINDIR", "LANG", "LC_ALL", "XDG_CONFIG_HOME", "DEVIN_API_KEY", "WINDSURF_API_KEY",
];
/// After it said that it is done, more may still be on the way.
const AFTER_STOP: Duration = Duration::from_millis(100);
/// How long the program may take to end by itself.
const TO_END: Duration = Duration::from_secs(2);

pub fn serves(provider: &str) -> bool {
    provider == "devin-cli"
}

/// `resolveDevinBin()`
pub fn program() -> PathBuf {
    let env = |name: &str| js::env(name).map(|v| js::trim(&v).to_owned()).filter(|v| !v.is_empty());
    if let Some(own) = env("CLI_DEVIN_BIN") {
        return own.into();
    }
    let home = PathBuf::from(env("HOME").or_else(|| env("USERPROFILE")).unwrap_or_default());
    let usual = if cfg!(windows) {
        let local = env("LOCALAPPDATA").map_or_else(|| home.join("AppData").join("Local"), PathBuf::from);
        vec![local.join("devin").join("cli").join("bin").join("devin.exe")]
    } else {
        vec![home.join(".local/share/devin/bin/devin"), home.join(".devin/bin/devin")]
    };
    usual.into_iter().find(|p| p.exists()).unwrap_or_else(|| if cfg!(windows) { "devin.exe".into() } else { "devin".into() })
}
/// `buildPromptText(messages)`
fn prompt(messages: &Value) -> String {
    let mut parts = vec![];
    for m in messages.arr() {
        let text = match m.g("content") {
            Value::String(s) => s.clone(),
            content => content.arr().iter().filter(|p| p.g("type") == "text").map(|p| if p.g("text").t() { js::to_string(p.g("text")) } else { String::new() }).collect(),
        };
        if js::trim(&text).is_empty() {
            continue;
        }
        let who = match m.g("role").s() {
            "system" => "System",
            "assistant" => "Assistant",
            _ => "User",
        };
        parts.push(format!("[{who}]\n{text}"));
    }
    if parts.is_empty() { "(empty)".into() } else { parts.join("\n\n") }
}
/// `extractResultText(result)`
fn text_of(result: &Value) -> String {
    let own = [result.g("content"), result.g("text"), result.g("message").g("content")];
    if let Some(text) = own.into_iter().find_map(|v| v.as_str()) {
        return text.to_owned();
    }
    let said = result.g("messages").arr().iter().filter(|m| m.g("role") == "assistant");
    said.map(|m| if m.g("content").t() { js::to_string(m.g("content")) } else { String::new() }).collect::<Vec<_>>().join("\n")
}

pub fn ready(r: &Request<'_>) -> Ready {
    let body = obj! { "model": r.model, "promptLength": js::len(&prompt(r.body.g("messages"))) };
    Ready { body: Arc::new(body), seen: Arc::new(r.body.clone()), url: PLACE.into(), headers: vec![], text: Bytes::new() }
}
/// Starts the program. What it says comes as the events of a chat.
pub fn execute(r: &Request<'_>) -> Upstream {
    let (tell, events) = mpsc::channel(64);
    let bin = program();
    log::info("DEVIN", format!("devin acp → model={}, bin={}", r.model, bin.display()));
    let talk = Talk {
        tell,
        model: r.model.to_owned(),
        prompt: prompt(r.body.g("messages")),
        id: format!("chatcmpl-devin-{}", js::now_ms()),
        created: js::now_s(),
        said: String::new(),
        begun: false,
        secrets: ["DEVIN_API_KEY", "WINDSURF_API_KEY"].into_iter().filter_map(js::env).filter(|s| !s.is_empty()).collect(),
        asked: vec![],
        dir: std::env::temp_dir().join(format!("9router-devin-{}", js::random_base36(10))),
    };
    tokio::spawn(talk.run(bin));
    Upstream::of_events(events, PLACE)
}

/// How a talk ends: well, or with this complaint.
type End = Result<(), String>;
struct Talk {
    tell: mpsc::Sender<Bytes>,
    model: String,
    prompt: String,
    id: String,
    created: i64,
    said: String,
    begun: bool,
    /// Keys that must not show up in a complaint.
    secrets: Vec<String>,
    /// The questions so far; an answer names its place here, from 1.
    asked: Vec<Option<&'static str>>,
    dir: PathBuf,
}
impl Talk {
    async fn event(&self, event: &Value) {
        let _ = self.tell.send(format!("data: {}\n\n", js::stringify(event)).into()).await;
    }
    async fn chunk(&self, delta: Value) {
        self.event(&obj! {
            "id": self.id.as_str(), "object": "chat.completion.chunk", "created": self.created, "model": self.model.as_str(),
            "choices": Value::from(vec![obj! { "index": 0, "delta": delta, "finish_reason": Value::Null }]),
        })
        .await;
    }
    async fn say(&mut self, text: &str) {
        if !self.begun {
            self.chunk(obj! { "role": "assistant", "content": "" }).await;
            self.begun = true;
        }
        self.said.push_str(text);
        self.chunk(obj! { "content": text }).await;
    }
    fn hide(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_owned(), |text, secret| text.replace(secret, "[REDACTED]"))
    }

    async fn run(mut self, bin: PathBuf) {
        let limit = js::env("DEVIN_CLI_TIMEOUT_MS").and_then(|v| js::parse_int(&v)).filter(|n| *n != 0.0).unwrap_or(120_000.0).clamp(1000.0, 600_000.0);
        let end = match self.start(&bin) {
            Err(why) => Err(why),
            Ok(mut child) => {
                let gone = self.tell.clone();
                let end = tokio::select! {
                    end = self.talk(&mut child) => end,
                    // Nobody listens any more.
                    () = gone.closed() => Ok(()),
                    () = tokio::time::sleep(Duration::from_millis(limit as u64)) => Err(format!("Devin CLI timed out after {}ms", js::num_to_string(limit))),
                };
                tokio::spawn(stop(child, self.dir.clone()));
                end
            }
        };
        match end {
            Err(why) => self.event(&obj! { "error": obj! { "message": self.hide(&why), "type": "devin_cli_error" } }).await,
            Ok(()) => {
                let tokens = |n: usize| (n as f64 / 4.0).ceil() as i64;
                let (asked, said) = (js::len(&self.prompt), js::len(&self.said));
                self.event(&obj! {
                    "id": self.id.as_str(), "object": "chat.completion.chunk", "created": self.created, "model": self.model.as_str(),
                    "choices": Value::from(vec![obj! { "index": 0, "delta": js::empty(), "finish_reason": "stop" }]),
                    "usage": obj! { "prompt_tokens": tokens(asked), "completion_tokens": tokens(said), "total_tokens": tokens(asked + said), "estimated": true },
                })
                .await;
            }
        }
        let _ = self.tell.send("data: [DONE]\n\n".into()).await;
    }
    fn start(&self, bin: &std::path::Path) -> Result<Child, String> {
        let mut folder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder.create(&self.dir).map_err(|e| format!("Devin CLI spawn error: {e}"))?;
        let mut command = Command::new(bin);
        command.args(["acp", "--agent-type", "summarizer"]).current_dir(&self.dir).env_clear();
        command.envs(SEEN.iter().filter_map(|name| Some((name, js::env(name)?))));
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        command.spawn().map_err(|e| {
            let _ = std::fs::remove_dir_all(&self.dir);
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("Devin CLI not found: {}. Install via https://cli.devin.ai or set CLI_DEVIN_BIN env var.", bin.display())
            } else {
                format!("Devin CLI spawn error: {e}")
            }
        })
    }

    async fn talk(&mut self, child: &mut Child) -> End {
        let (Some(mut to), Some(from), Some(mut errors)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else { return Err("Devin CLI spawn error: no pipes".into()) };
        let secrets = self.secrets.clone();
        tokio::spawn(async move {
            let mut part = [0; 4096];
            while let Ok(n @ 1..) = errors.read(&mut part).await {
                log::debug("DEVIN", || {
                    let text = secrets.iter().fold(String::from_utf8_lossy(&part[..n]).into_owned(), |text, secret| text.replace(secret, "[REDACTED]"));
                    format!("stderr: {}", js::head(&text, 200))
                });
            }
        });
        let hello = obj! { "protocolVersion": "0.3", "clientInfo": obj! { "name": "9router", "version": "1.0" }, "capabilities": js::empty() };
        self.ask(&mut to, "initialize", hello).await;
        let mut lines = BufReader::new(from).split(b'\n');
        let mut last = None;
        loop {
            let line = match last {
                None => lines.next_segment().await,
                Some(until) => match tokio::time::timeout_at(until, lines.next_segment()).await {
                    Ok(line) => line,
                    Err(_) => return Ok(()),
                },
            };
            let Ok(Some(line)) = line else { break };
            // The program may greet in plain text.
            let Ok(said) = js::parse(js::trim(&String::from_utf8_lossy(&line))) else { continue };
            match self.hear(&said, &mut to).await {
                Heard::More => {}
                Heard::Last => last = last.or(Some(tokio::time::Instant::now() + AFTER_STOP)),
                Heard::End(end) => return end,
            }
        }
        let code = child.wait().await.ok().map(|s| s.code());
        match code {
            Some(Some(0)) | None => Ok(()),
            _ if self.begun => Ok(()),
            Some(code) => Err(format!("Devin CLI exited with code {}", code.map_or("null".into(), |c| c.to_string()))),
        }
    }
    async fn ask(&mut self, to: &mut ChildStdin, method: &'static str, params: Value) {
        self.asked.push(Some(method));
        let line = js::stringify(&obj! { "jsonrpc": "2.0", "method": method, "params": params, "id": self.asked.len() });
        // When it does not listen, it ends, and that is noticed.
        let _ = to.write_all(format!("{line}\n").as_bytes()).await;
        let _ = to.flush().await;
    }
    async fn hear(&mut self, said: &Value, to: &mut ChildStdin) -> Heard {
        let (result, error) = (said.opt("result"), said.opt("error"));
        if let Some(id) = said.opt("id").filter(|_| (result.is_some() || error.is_some()) && !said.g("method").t()) {
            let place = id.as_u64().and_then(|n| usize::try_from(n).ok()?.checked_sub(1));
            let Some(method) = place.and_then(|n| self.asked.get_mut(n)?.take()) else {
                return Heard::End(Err(format!("Devin ACP: unknown response id {}", js::to_string(id))));
            };
            if let Some(error) = error.filter(|e| e.t()) {
                let why = if error.g("message").t() { js::to_string(error.g("message")) } else { "protocol error".into() };
                return Heard::End(Err(format!("Devin ACP {method} failed: {why}")));
            }
            let result = result.cloned().unwrap_or_default();
            return match method {
                "initialize" => {
                    let mut params = obj! { "cwd": self.dir.to_string_lossy().into_owned() };
                    params.set_opt("model", Some(self.model.as_str()).filter(|m| !m.is_empty()).map(Value::from));
                    self.ask(to, "session/new", params).await;
                    Heard::More
                }
                "session/new" => {
                    let id = result.g("sessionId");
                    if !id.t() {
                        return Heard::End(Err("Devin ACP: session/new returned no sessionId".into()));
                    }
                    let content = Value::from(vec![obj! { "type": "text", "text": self.prompt.as_str() }]);
                    self.ask(to, "session/prompt", obj! { "sessionId": id.clone(), "content": content }).await;
                    Heard::More
                }
                _ => {
                    let text = text_of(&result);
                    if !self.begun && !text.is_empty() {
                        self.say(&text).await;
                    }
                    if js::or(result.g("stopReason"), result.g("stop_reason")) == "cancelled" { Heard::More } else { Heard::End(Ok(())) }
                }
            };
        }
        if matches!(said.g("method").s(), "session/update" | "$/update") {
            let params = said.g("params");
            match params.g("type").s() {
                "message_delta" | "text_delta" | "content_delta" => {
                    let text = js::or(params.g("content"), js::or(params.g("delta"), params.g("text")));
                    if text.t() {
                        self.say(&js::to_string(text)).await;
                    }
                }
                "message_stop" | "stop" | "done" => return Heard::Last,
                "error" => {
                    let why = js::or(params.g("message"), params.g("error"));
                    return Heard::End(Err(if why.t() { js::to_string(why) } else { "Devin ACP error".into() }));
                }
                _ => {}
            }
            return Heard::More;
        }
        // An answer that does not say to what.
        if let Some(result) = result.filter(|r| r.t() && !said.g("method").t() && self.asked.len() > 2) {
            let text = text_of(result);
            if !self.begun && !text.is_empty() {
                self.said.clear();
                self.say(&text).await;
                self.begun = false;
            }
            if result.g("stopReason").t() && result.g("stopReason") != "cancelled" {
                return Heard::End(Ok(()));
            }
        }
        if let Some(error) = error.filter(|e| e.t()) {
            return Heard::End(Err(format!("Devin ACP error {}: {}", js::opt_to_string(error.opt("code")), js::opt_to_string(error.opt("message")))));
        }
        Heard::More
    }
}
enum Heard {
    More,
    /// It says that it is done.
    Last,
    End(End),
}
/// Ends the program, which nobody talks to any more, and takes its folder away.
async fn stop(mut child: Child, dir: PathBuf) {
    if tokio::time::timeout(TO_END, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
    let _ = std::fs::remove_dir_all(dir);
}
