//! A scripted Ollama-shaped provider for the end-to-end suite.
//!
//! The model-switch e2e has to prove that a mid-conversation switch carries the
//! first model's turns to the second model through OriginLM's real HTTP adapter
//! and handoff renderer, not through a UI fake. This module is the only stand-in:
//! a loopback HTTP server that speaks the three Ollama endpoints OriginLM probes
//! and chats with (`/api/tags`, `/api/show`, `/api/chat`) and records every chat
//! body it receives so the suite can assert on exactly what each model was sent.
//!
//! It is inert unless the suite is running (`TWINHAUS_SELFTEST=1`) and either
//! `TWINHAUS_E2E_AI=<base-url>` was set, or `start()` was called by the e2e
//! phase itself. Nothing here is reachable in a normal launch or a normal test.

use std::io::Read as _;
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{json, Value};

/// The two models the scripted provider offers.
pub const MODELS: [&str; 2] = ["e2e-model-a", "e2e-model-b"];

/// The reply each model gives, so the suite can tell the two apart in a handoff.
pub fn reply(model: &str) -> String {
    format!("{model} acknowledged your request.")
}

struct Fake {
    base: String,
    chats: Arc<Mutex<Vec<Value>>>,
}

static FAKE: OnceLock<Fake> = OnceLock::new();

/// The loopback endpoint the in-process OriginLM runtime should use, if any.
/// Parentheses are deliberate: the e2e suite owns this, nothing else.
pub fn endpoint() -> Option<String> {
    if !crate::e2e::running() {
        return None;
    }
    if let Some(base) = std::env::var_os("TWINHAUS_E2E_AI") {
        let base = base.to_string_lossy().trim().to_string();
        if !base.is_empty() {
            return Some(base);
        }
    }
    FAKE.get().map(|f| f.base.clone())
}

/// True when discovery and prompting must stay off the real providers.
pub fn active() -> bool {
    endpoint().is_some()
}

/// Starts the scripted provider on a free loopback port and returns its base URL.
pub fn start() -> Result<String, String> {
    if let Some(fake) = FAKE.get() {
        return Ok(fake.base.clone());
    }
    let (base, chats) = serve()?;
    // A lost race means another caller already installed an equal server; keep
    // the first one rather than leaking this one.
    let _ = FAKE.set(Fake { base: base.clone(), chats });
    Ok(FAKE.get().map(|f| f.base.clone()).unwrap_or(base))
}

/// Every `/api/chat` body the provider has received, oldest first.
pub fn chats() -> Vec<Value> {
    FAKE.get().and_then(|f| f.chats.lock().ok().map(|c| c.clone())).unwrap_or_default()
}

/// The shared list of recorded chat bodies.
type Recorder = Arc<Mutex<Vec<Value>>>;

/// Binds the server and answers on a background thread for the process lifetime.
fn serve() -> Result<(String, Recorder), String> {
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| e.to_string())?;
    let addr = server.server_addr().to_ip().ok_or("the scripted provider needs a loopback address")?;
    let base = format!("http://{addr}/");
    let chats = Arc::new(Mutex::new(Vec::new()));
    let recorder = chats.clone();
    std::thread::Builder::new()
        .name("twinhaus-e2e-ai".into())
        .spawn(move || {
            for request in server.incoming_requests() {
                answer(request, &recorder);
            }
        })
        .map_err(|e| e.to_string())?;
    Ok((base, chats))
}

fn answer(mut request: tiny_http::Request, chats: &Mutex<Vec<Value>>) {
    let mut body = String::new();
    let _ = request.as_reader().take(1 << 20).read_to_string(&mut body);
    let path = request.url().split('?').next().unwrap_or("").to_string();
    let (status, content_type, text) = match (request.method(), path.as_str()) {
        (tiny_http::Method::Get, "/api/tags") => (200, "application/json", tags()),
        (tiny_http::Method::Post, "/api/show") => (200, "application/json", show(&body)),
        (tiny_http::Method::Post, "/api/chat") => {
            let value: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let model = value["model"].as_str().unwrap_or(MODELS[0]).to_string();
            if let Ok(mut list) = chats.lock() {
                list.push(value);
            }
            (200, "application/x-ndjson", chat(&model))
        }
        _ => (404, "application/json", json!({ "error": "not found" }).to_string()),
    };
    let content = tiny_http::Header::from_bytes(&b"Content-Type"[..], content_type.as_bytes()).expect("a plain header");
    let response = tiny_http::Response::from_string(text).with_status_code(status).with_header(content);
    let _ = request.respond(response);
}

/// The catalog OriginLM probes. Only `name` is read for Ollama.
fn tags() -> String {
    let models: Vec<Value> = MODELS.iter().map(|name| json!({ "name": name, "model": name })).collect();
    json!({ "models": models }).to_string()
}

/// Model metadata. A generous context window keeps the switch from folding, so
/// the handoff lands as whole, verbatim turns.
fn show(body: &str) -> String {
    let model = serde_json::from_str::<Value>(body).ok().and_then(|v| v["model"].as_str().map(str::to_string)).unwrap_or_default();
    let name = MODELS.iter().find(|m| **m == model).copied().unwrap_or(MODELS[0]);
    json!({
        "modelfile": format!("FROM {name}"),
        "capabilities": ["completion"],
        "model_info": { "general.architecture": "e2e", "e2e.context_length": 32768 },
    })
    .to_string()
}

/// One newline-delimited Ollama frame: the model names itself, then finishes.
fn chat(model: &str) -> String {
    json!({
        "model": model,
        "created_at": "2026-01-01T00:00:00Z",
        "message": { "role": "assistant", "content": reply(model) },
        "done": true,
        "prompt_eval_count": 12,
        "eval_count": 6,
    })
    .to_string()
        + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_provider_answers_the_ollama_shapes_and_records_chats() {
        let (base, chats) = serve().expect("a loopback provider");
        let tags: Value = ureq::get(&format!("{base}api/tags")).call().unwrap().body_mut().read_json().unwrap();
        assert_eq!(tags["models"].as_array().map(Vec::len), Some(MODELS.len()));
        let show: Value =
            ureq::post(&format!("{base}api/show")).send_json(json!({ "model": "e2e-model-b" })).unwrap().body_mut().read_json().unwrap();
        assert!(show["capabilities"].as_array().is_some_and(|c| c.iter().any(|v| v == "completion")));
        let body = json!({"model": "e2e-model-b", "messages": [{"role": "user", "content": "hello"}], "stream": true});
        let reply_text = ureq::post(&format!("{base}api/chat")).send_json(body).unwrap().body_mut().read_to_string().unwrap();
        assert!(reply_text.contains("\"done\":true") && reply_text.contains("e2e-model-b acknowledged"));
        assert_eq!(chats.lock().unwrap()[0]["model"], "e2e-model-b");
    }
}
