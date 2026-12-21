//! The user's own AI, via OriginLM.
//!
//! OriginLM discovers the agents already installed and signed in on this
//! machine (Claude Code, Codex, OpenCode, …) and runs them on the user's
//! existing plan — no API keys, nothing billed to us.  This thread owns the
//! `LocalAi` runtime: it discovers providers, opens a session with the
//! Twinhaus MCP server attached (only our tools are allowed; read-only
//! otherwise), uploads room photos and streams events back to the UI.
//!
//! Token economy: OriginLM keeps the canonical transcript for the whole
//! conversation. The skill and the live home summary go out once as app
//! instructions when a provider session opens; every later turn is just the
//! user's words, and the agent edits through one batched `home_apply` call
//! instead of generating geometry. Changing model carries the same transcript
//! to the new model with `sessions.switchModel`, and reconnecting with the same
//! conversation id seeds it again.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use base64::Engine as _;
use serde_json::json;

use crate::mcp::{McpInfo, TOOLS};

pub const SKILL: &str = include_str!("../skills/twinhaus/SKILL.md");

/// Providers we probe for models and plans (probing briefly starts each CLI).
const PROBED: [&str; 3] = ["claude_code", "codex", "opencode"];

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub revision: String,
    pub is_default: bool,
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub connection_id: String,
    pub route_id: String,
    pub provider: String,
    pub name: String,
    pub plan: Option<String>,
    pub signed_in: bool,
    pub subscription: bool,
    pub models: Vec<ModelInfo>,
}

impl Provider {
    /// A good default for room building: capable but light on the plan.
    pub fn preferred_model(&self) -> Option<&ModelInfo> {
        let pick = |needle: &str| self.models.iter().find(|m| m.name.contains(needle));
        pick("Sonnet 5.5").or_else(|| pick("Sonnet")).or_else(|| self.models.iter().find(|m| m.is_default)).or_else(|| self.models.first())
    }
}

pub enum Cmd {
    Discover,
    /// Open the conversation on this model, or switch the live session to it.
    /// `context` is the current home summary that becomes app instructions;
    /// `conversation_id` ties sessions (and restarts) to one transcript.
    Connect {
        connection_id: String,
        model_id: String,
        context: String,
        conversation_id: String,
    },
    Send {
        prompt: String,
        context: String,
        images: Vec<PathBuf>,
    },
    Cancel,
    Disconnect,
}

#[derive(Debug)]
pub enum Event {
    Discovering,
    Providers(Vec<Provider>),
    /// Detected clients that are installed but not probed (shown as "also found").
    Others(Vec<String>),
    Connected {
        label: String,
    },
    Text(String),
    Tool {
        name: String,
        status: String,
    },
    Usage {
        input: u64,
        output: u64,
    },
    TurnDone,
    Error(String),
}

pub struct Agent {
    tx: mpsc::Sender<Cmd>,
}

impl Agent {
    pub fn spawn(mcp: Option<McpInfo>, events: futures::channel::mpsc::UnboundedSender<Event>) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("twinhaus-agent".into()).spawn(move || run(rx, mcp, events)).expect("agent thread");
        Self { tx }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

struct Live {
    session: String,
    connection_id: String,
    model_id: String,
    sub: originlm::EventSubscription,
    busy: bool,
    turn: u64,
}

fn run(rx: mpsc::Receiver<Cmd>, mcp: Option<McpInfo>, events: futures::channel::mpsc::UnboundedSender<Event>) {
    let emit = |e: Event| {
        let _ = events.unbounded_send(e);
    };
    let mut ai: Option<originlm::LocalAi> = None;
    let mut providers: Vec<Provider> = Vec::new();
    let mut live: Option<Live> = None;
    // OriginLM keeps one execution grant per app and cannot revoke it, so it
    // is made once, for every connection in the AI menu. A model switch to a
    // different provider then needs no new grant.
    let mut granted = false;

    loop {
        let cmd = match rx.recv_timeout(Duration::from_millis(if live.as_ref().is_some_and(|l| l.busy) { 60 } else { 250 })) {
            Ok(c) => Some(c),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match cmd {
            Some(Cmd::Discover) => {
                emit(Event::Discovering);
                match discover() {
                    Ok((runtime, found, others)) => {
                        providers = found.clone();
                        ai = Some(runtime);
                        // A new runtime has its own grant table, so the grant
                        // we made for the previous one no longer applies.
                        granted = false;
                        emit(Event::Others(others));
                        emit(Event::Providers(found));
                    }
                    Err(e) => emit(Event::Error(format!("AI discovery failed: {e}"))),
                }
            }
            Some(Cmd::Connect { connection_id, model_id, context, conversation_id }) => {
                let Some(rt) = ai.as_mut() else {
                    emit(Event::Error("Run discovery first".into()));
                    continue;
                };
                let (p, m) = match choice(&providers, &connection_id, &model_id) {
                    Ok(pair) => pair,
                    Err(e) => {
                        emit(Event::Error(e));
                        continue;
                    }
                };
                let label = format!("{} · {}", p.name, m.name);
                let instructions = instructions(&context);
                // Same model already live: keep the provider session and the
                // history it already has. Re-seeding would duplicate it.
                if live.as_ref().is_some_and(|l| l.connection_id == connection_id && l.model_id == model_id) {
                    emit(Event::Connected { label });
                    continue;
                }
                // A different model on a live conversation switches in place:
                // OriginLM opens the new provider session from the canonical
                // transcript and closes the old one only after it succeeds.
                let opened = match live.as_ref() {
                    Some(l) => switch_model(rt, &l.session, p, m, &instructions),
                    None => connect(
                        rt,
                        &providers,
                        Opening {
                            provider: p,
                            model: m,
                            instructions: &instructions,
                            conversation_id: &conversation_id,
                            mcp: mcp.as_ref(),
                        },
                        &mut granted,
                    ),
                };
                match opened {
                    Ok(session) => match rt.subscribe_events(Some(&session)) {
                        Ok(sub) => {
                            live = Some(Live { session, connection_id, model_id, sub, busy: false, turn: 0 });
                            emit(Event::Connected { label });
                        }
                        Err(e) => {
                            // The old session is gone after a successful
                            // switch, so start clean on the next connect.
                            let _ = rt.close_session(&session);
                            live = None;
                            emit(Event::Error(friendly(&format!("{e:?}"))));
                        }
                    },
                    Err(e) => emit(Event::Error(e)),
                }
            }
            Some(Cmd::Send { prompt, context, images }) => {
                let (Some(rt), Some(l)) = (ai.as_mut(), live.as_mut()) else {
                    emit(Event::Error("Connect an AI first".into()));
                    continue;
                };
                l.turn += 1;
                let mut inputs = Vec::new();
                for path in images.iter().take(originlm_max_inputs()) {
                    match stage_image(rt, &l.session, path) {
                        Ok(id) => inputs.push(originlm::TurnInputRef { input_id: id }),
                        Err(e) => emit(Event::Error(format!("{}: {e}", path.display()))),
                    }
                }
                let full = if context.is_empty() { prompt } else { format!("{prompt}\n\n{context}") };
                // Billing and auth evidence goes stale after the freshness
                // window. Refresh this connection before the turn so a
                // long-lived session does not fail with
                // BillingConsentRequired/unknown.
                if let Err(e) = rt.call("connections.probe", json!({ "connectionId": l.connection_id })) {
                    log::info!("probe before turn: {e:?}");
                }
                match rt.start_turn(originlm::TurnStartParams {
                    session_id: l.session.clone(),
                    prompt: full,
                    request_id: format!("turn-{}", l.turn),
                    inputs,
                }) {
                    Ok(_) => {
                        l.busy = true;
                    }
                    Err(e) => emit(Event::Error(friendly(&format!("{e:?}")))),
                }
            }
            Some(Cmd::Cancel) => {
                if let (Some(rt), Some(l)) = (ai.as_mut(), live.as_mut()) {
                    if l.busy {
                        let _ = rt.cancel_turn(&format!("turn-{}", l.turn));
                    }
                }
            }
            Some(Cmd::Disconnect) => {
                if let (Some(rt), Some(l)) = (ai.as_mut(), live.take()) {
                    let _ = rt.close_session(&l.session);
                }
            }
            None => {}
        }

        // Stream events of the running turn.
        if let (Some(rt), Some(l)) = (ai.as_mut(), live.as_mut()) {
            if l.busy {
                match l.sub.poll(rt) {
                    Ok(batch) => {
                        let mut input = 0u64;
                        let mut output = 0u64;
                        for e in batch {
                            use originlm_payload as P;
                            match P::kind(&e) {
                                P::Kind::Text(t) => emit(Event::Text(t)),
                                P::Kind::Tool(name, status) => emit(Event::Tool { name, status }),
                                P::Kind::Usage(unit, used) => {
                                    if unit.contains("input") {
                                        input += used;
                                    } else if unit.contains("output") {
                                        output += used;
                                    }
                                }
                                P::Kind::Error(msg) => emit(Event::Error(friendly(&msg))),
                                P::Kind::Final => {
                                    l.busy = false;
                                    emit(Event::TurnDone);
                                }
                                P::Kind::Other => {}
                            }
                        }
                        if input + output > 0 {
                            emit(Event::Usage { input, output });
                        }
                    }
                    Err(e) => {
                        l.busy = false;
                        emit(Event::Error(friendly(&format!("{e:?}"))));
                        emit(Event::TurnDone);
                    }
                }
            }
        }
    }
}

fn originlm_max_inputs() -> usize {
    4
}

/// Turns runtime errors into something a person can act on.
fn friendly(raw: &str) -> String {
    if raw.contains("LocalAccessDenied") {
        "Permission for this AI wasn't granted. Reconnect it from the AI menu.".into()
    } else if raw.contains("BillingConsent") {
        "OriginLM could not verify this route's billing. Pick another signed-in client, or allow unknown-billing routes.".into()
    } else if raw.contains("RateLimit") || raw.contains("quota") {
        "Your plan's usage limit was reached. Try again later or pick another model.".into()
    } else if raw.contains("Auth") || raw.contains("auth") {
        "That AI isn't signed in. Open it once (e.g. run `claude` or `codex`) and sign in.".into()
    } else {
        raw.chars().take(240).collect()
    }
}

mod originlm_payload {
    use originlm::Event;

    pub enum Kind {
        Text(String),
        Tool(String, String),
        Usage(String, u64),
        Error(String),
        Final,
        Other,
    }

    /// Reads the tagged payload through serde so we don't depend on the
    /// contracts crate's enum paths directly.
    pub fn kind(e: &Event) -> Kind {
        let v = serde_json::to_value(&e.payload).unwrap_or_default();
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "text_delta" => Kind::Text(s("text")),
            "tool" => Kind::Tool(s("name"), s("status")),
            "usage" => Kind::Usage(s("unit"), s("used").parse().unwrap_or(0)),
            "error" => Kind::Error(format!("{}: {}", s("code"), s("message"))),
            "final" => Kind::Final,
            _ => Kind::Other,
        }
    }
}

fn discover() -> Result<(originlm::LocalAi, Vec<Provider>, Vec<String>), String> {
    // The e2e suite points OriginLM at its own loopback provider. An empty test
    // home and an explicit endpoint registry mean no real client is ever
    // discovered or probed, and only that one connection is contacted.
    let fake = crate::e2e_ai::endpoint();
    let mut opts = originlm::StartOptions {
        execution: true,
        required_mode: Some(originlm::Mode::InProcess),
        app_label: Some("twinhaus".into()),
        state_dir: Some(crate::app::data_dir().join("originlm")),
        ..Default::default()
    };
    let mut policy = originlm::ClientPolicy::passive();
    if let Some(base) = &fake {
        let home = crate::app::data_dir().join("e2e-ai-home");
        std::fs::create_dir_all(&home).map_err(|e| format!("e2e AI home: {e}"))?;
        opts.home = Some(home);
        let document = json!({ "endpoints": [{ "id": "e2e", "label": "E2E local model", "kind": "ollama", "baseUrl": base }] });
        opts.endpoints = originlm::EndpointRegistry::parse(&document.to_string(), "twinhaus").map_err(|e| format!("{e:?}"))?;
        policy.probe_provider_ids.insert("ollama".into());
    } else {
        for p in PROBED {
            policy.probe_provider_ids.insert(p.into());
        }
    }
    opts.policy = policy;
    let mut ai = originlm::LocalAi::start_with(opts).map_err(|e| format!("{e:?}"))?;
    let snap = ai.scan().map_err(|e| format!("{e:?}"))?;
    let defaults: Vec<String> = snap
        .connections
        .iter()
        .filter(|c| match &fake {
            Some(_) => c.provider_id == "ollama",
            None => PROBED.contains(&c.provider_id.as_str()) && c.display_name.ends_with("Default profile"),
        })
        .map(|c| c.id.clone())
        .collect();
    for id in &defaults {
        if let Err(e) = ai.call("connections.probe", json!({ "connectionId": id })) {
            log::info!("probe {id}: {e:?}");
        }
    }
    let snap = ai.snapshot().map_err(|e| format!("{e:?}"))?;
    let known = |v: &serde_json::Value| v.get("state").and_then(|s| s.as_str()) == Some("known");
    let mut found = Vec::new();
    for c in snap.connections.iter().filter(|c| defaults.contains(&c.id)) {
        let Some(route) = snap.routes.iter().find(|r| r.connection_id == c.id) else { continue };
        let models: Vec<ModelInfo> = snap
            .models
            .iter()
            .filter(|m| m.route_id == route.id)
            .map(|m| ModelInfo { id: m.id.clone(), name: m.name.clone(), revision: m.revision.clone(), is_default: m.is_default })
            .collect();
        if models.is_empty() {
            continue;
        }
        let auth = serde_json::to_value(&c.auth).unwrap_or_default();
        let plan = serde_json::to_value(&c.plan).unwrap_or_default();
        let billing = serde_json::to_value(&route.billing).unwrap_or_default();
        let provider_name = snap.providers.iter().find(|p| p.id == c.provider_id).map(|p| p.name.clone()).unwrap_or(c.provider_id.clone());
        found.push(Provider {
            connection_id: c.id.clone(),
            route_id: route.id.clone(),
            provider: c.provider_id.clone(),
            name: provider_name,
            plan: known(&plan).then(|| plan["value"]["label"].as_str().unwrap_or("").to_string()).filter(|s| !s.is_empty()),
            signed_in: known(&auth) && auth["value"].as_str() == Some("authenticated"),
            subscription: known(&billing) && billing["value"].as_str() == Some("subscription"),
            models,
        });
    }
    // Claude Code first, then Codex, then the rest.
    found.sort_by_key(|p| PROBED.iter().position(|x| *x == p.provider).unwrap_or(9));
    let mut others: Vec<String> = snap
        .providers
        .iter()
        .filter(|p| !found.iter().any(|f| f.provider == p.id) && snap.connections.iter().any(|c| c.provider_id == p.id))
        .map(|p| p.name.clone())
        .collect();
    others.dedup();
    Ok((ai, found, others))
}

/// The skill and the current home summary are app instructions. OriginLM
/// sends them once when a provider session opens, keeps them out of the
/// trimmed transcript, and carries them across a model switch.
pub fn instructions(context: &str) -> String {
    let context = context.trim();
    if context.is_empty() {
        SKILL.to_string()
    } else {
        format!("{SKILL}\n\n## Current home\n{context}")
    }
}

/// The provider and model the user picked.
fn choice<'a>(providers: &'a [Provider], connection_id: &str, model_id: &str) -> Result<(&'a Provider, &'a ModelInfo), String> {
    let p = providers.iter().find(|p| p.connection_id == connection_id).ok_or("unknown AI")?;
    let m = p.models.iter().find(|m| m.id == model_id).ok_or("unknown model")?;
    Ok((p, m))
}

fn selection(p: &Provider, m: &ModelInfo) -> originlm::Selection {
    originlm::Selection { route_id: p.route_id.clone(), model_id: m.id.clone(), revision: m.revision.clone(), options: Default::default() }
}

/// What a new provider session needs besides the runtime and the grant.
struct Opening<'a> {
    provider: &'a Provider,
    model: &'a ModelInfo,
    instructions: &'a str,
    conversation_id: &'a str,
    mcp: Option<&'a McpInfo>,
}

fn connect(ai: &mut originlm::LocalAi, providers: &[Provider], opening: Opening<'_>, granted: &mut bool) -> Result<String, String> {
    let p = opening.provider;
    let m = opening.model;
    let workspace = crate::app::data_dir().join("agent-workspace");
    let _ = std::fs::create_dir_all(&workspace);
    // Exactly the connections the user can pick, an empty scratch workspace,
    // no writes outside our MCP tools. Native clients often do not report a
    // billing class for an existing subscription, so OriginLM needs explicit
    // consent before it will start the route. The user picked this client and
    // model in the AI menu; Twinhaus only offers installed, signed-in native
    // clients, never a metered API.
    if !*granted {
        let mut grant = originlm::ExecutionGrant::default();
        for q in providers {
            grant.connection_ids.insert(q.connection_id.clone());
        }
        grant.workspaces.insert("twinhaus".into(), workspace);
        grant.allow_paid = true;
        match ai.authorize_execution(grant) {
            Ok(()) => {}
            // Already granted earlier in this runtime: that grant stands.
            Err(e) if e.code == originlm::ErrorCode::Conflict => {}
            Err(e) => return Err(friendly(&format!("{e:?}"))),
        }
        *granted = true;
    }
    // HTTP endpoints expose text-only execution and reject host MCP servers, so
    // the e2e's scripted provider runs without them.
    let host_mcp_servers = if crate::e2e_ai::active() {
        Vec::new()
    } else {
        opening
            .mcp
            .map(|m| {
                vec![originlm::HostMcpServer {
                    name: "twinhaus".into(),
                    url: m.url.clone(),
                    bearer_token: m.token.clone(),
                    allowed_tools: TOOLS.iter().map(|t| t.to_string()).collect(),
                }]
            })
            .unwrap_or_default()
    };
    let session = ai
        .create_session(originlm::SessionCreateParams {
            selection: selection(p, m),
            workspace_id: "twinhaus".into(),
            permission_mode: None,
            review_requests: false,
            allow_paid: true,
            host_mcp_servers,
            persistent: false,
            conversation_id: Some(opening.conversation_id.to_string()),
            instructions: Some(opening.instructions.to_string()),
        })
        .map_err(|e| friendly(&format!("{e:?}")))?;
    Ok(session.id)
}

/// Opens the replacement session from the conversation's canonical transcript.
/// OriginLM closes the old provider session after the new one is ready.
fn switch_model(ai: &mut originlm::LocalAi, session: &str, p: &Provider, m: &ModelInfo, instructions: &str) -> Result<String, String> {
    let value = ai
        .call(
            "sessions.switchModel",
            json!({
                "sessionId": session,
                "selection": selection(p, m),
                "instructions": instructions,
            }),
        )
        .map_err(|e| friendly(&format!("{e:?}")))?;
    let switched: originlm::Session = serde_json::from_value(value).map_err(|e| format!("Could not read the new session: {e}"))?;
    Ok(switched.id)
}

/// Downscales to ≤1568 px (what vision models actually use), encodes JPEG and
/// stages it with `inputs.put`.  Returns the input id.
fn stage_image(ai: &mut originlm::LocalAi, session: &str, path: &PathBuf) -> Result<String, String> {
    let img = image::open(path).map_err(|e| e.to_string())?;
    let img = if img.width().max(img.height()) > 1568 { img.resize(1568, 1568, image::imageops::FilterType::Triangle) } else { img };
    let mut bytes = Vec::new();
    let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 82);
    img.to_rgb8().write_with_encoder(enc).map_err(|e| e.to_string())?;
    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let res = ai
        .call(
            "inputs.put",
            json!({
                "sessionId": session,
                "mediaType": "image/jpeg",
                "dataBase64": data,
                "displayName": path.file_name().and_then(|n| n.to_str()).unwrap_or("photo"),
            }),
        )
        .map_err(|e| format!("{e:?}"))?;
    res.get("inputId").and_then(|v| v.as_str()).map(str::to_string).ok_or("no input id".into())
}
