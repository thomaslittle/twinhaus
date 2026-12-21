//! The product layer: first-run onboarding, the agent studio, and the bridge
//! between the user's AI (via OriginLM + our MCP tools) and the live home.
//!
//! Flow: Welcome → "Let's see what you've got" (LAN device scan + the AI the
//! user already has) → "Tell us about the room" (prompt + photos)
//! → the studio: chat on the right, the live 3D room on the left, edits
//! appearing as the agent works.  Returning users land in the studio and can
//! prompt again at any time.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{
    div, hsla, img, px, rgb, Animation, AnimationExt as _, AnyElement, Context, Entity, ExternalPaths, FontWeight, PathPromptOptions,
    ScrollHandle, SharedString, Window,
};
use gpui_kit::base::TestSupportExt as _;
use serde_json::Value;

use crate::agent::{self, Agent, Cmd, Provider};
use crate::app::{Twinhaus, SCENES};
use crate::home::{self, Home};
use crate::kit_composer::KitComposer as TextInput;
use crate::mcp::{self, McpInfo, ToolCall, ToolReply};
use crate::prefabs;
use crate::scan::{self, DeviceKind, FoundDevice};
use crate::text_input::TextInputEvent;
use crate::ui::{self, *};

/// What the prompt box suggests before there is a room, and once there is one.
const FIRST_ROOM_HINT: &str = "About 12 by 14 ft, bed against the long wall, desk by the window…";
const CHANGE_HINT: &str = "Move the bed under the window…";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    Welcome,
    Discover,
    Create,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Studio,
    Controls,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AiState {
    Idle,
    Discovering,
    Ready,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Role {
    User,
    Assistant,
    Edit,
    Note,
    Error,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ChatItem {
    pub role: Role,
    pub text: String,
    #[serde(default)]
    pub images: Vec<PathBuf>,
    #[serde(default)]
    pub lines: Vec<(bool, String)>,
    #[serde(default)]
    pub tools: Vec<String>,
    /// Unix seconds.
    #[serde(default)]
    pub at: u64,
    /// Tool calls in this part of a reply.
    #[serde(default)]
    pub steps: Vec<crate::chat::Step>,
    /// User messages: who answered, how long it took, what it cost.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reply_secs: Option<f32>,
    #[serde(default)]
    pub reply_tokens: u64,
    /// Edit cards: when the changes started ticking in, and the gap between them.
    #[serde(skip)]
    pub shown: Option<Instant>,
    #[serde(default)]
    pub stagger: f32,
    /// Selectable views of the text (rebuilt on demand).
    #[serde(skip)]
    pub views: Vec<crate::chat::BlockView>,
    /// For edit cards: the revision to restore to undo this batch, and the
    /// revision the batch produced (for redo).
    #[serde(default)]
    pub undo_to: Option<u64>,
    #[serde(default)]
    pub redo_to: Option<u64>,
    #[serde(default)]
    pub undone: bool,
    /// Pieces this batch took out of the home.
    #[serde(default)]
    pub removed: usize,
}

impl Clone for crate::chat::BlockView {
    fn clone(&self) -> Self {
        Self { code: self.code.clone(), text: self.text.clone(), view: self.view.clone() }
    }
}

impl ChatItem {
    pub(crate) fn new(role: Role, text: impl Into<String>) -> Self {
        Self {
            role,
            text: text.into(),
            images: Vec::new(),
            lines: Vec::new(),
            tools: Vec::new(),
            undo_to: None,
            redo_to: None,
            undone: false,
            removed: 0,
            at: crate::house::now(),
            steps: Vec::new(),
            model: None,
            reply_secs: None,
            reply_tokens: 0,
            shown: None,
            stagger: 0.0,
            views: Vec::new(),
        }
    }
}

/// One line for the history list, in words: "Agent: reshaped the room,
/// added a loft and 4 more".
pub fn summarize_batch(outcomes: &[home::OpOutcome]) -> String {
    let mut phrases: Vec<String> = Vec::new();
    for o in outcomes.iter().filter(|o| o.ok) {
        let t = o.text.as_str();
        let word = |s: &str| s.split([' ', '(']).next().unwrap_or("").replace('_', " ");
        let p = if t.starts_with("room ") {
            "reshaped the room".to_string()
        } else if let Some(rest) = t.strip_prefix("added ") {
            format!("added {}", word(rest))
        } else if let Some(rest) = t.strip_prefix("moved ") {
            format!("moved {}", word(rest))
        } else if let Some(rest) = t.strip_prefix("rotated ") {
            format!("turned {}", word(rest))
        } else if let Some(rest) = t.strip_prefix("updated ") {
            format!("restyled {}", word(rest))
        } else if let Some(rest) = t.strip_prefix("removed room ") {
            format!("removed {}", rest.split(" (").next().unwrap_or(rest))
        } else if let Some(rest) = t.strip_prefix("removed ") {
            format!("removed {}", word(rest))
        } else if let Some(rest) = t.strip_prefix("light ") {
            format!("set the {} light", word(rest))
        } else if let Some(rest) = t.strip_prefix("scene ") {
            format!("{} scene", rest)
        } else if let Some(rest) = t.strip_prefix("new room ") {
            format!("added {}", rest.split(" (").next().unwrap_or(rest))
        } else if let Some(rest) = t.strip_prefix("opened ") {
            format!("opened {rest}")
        } else if let Some(rest) = t.strip_prefix("renamed ") {
            format!("renamed {rest}")
        } else if t.starts_with("template") {
            "swapped the template".to_string()
        } else {
            continue;
        };
        if !phrases.contains(&p) {
            phrases.push(p);
        }
    }
    match phrases.len() {
        0 => "Agent edit (nothing applied)".into(),
        1 => format!("Agent: {}", phrases[0]),
        2 => format!("Agent: {} and {}", phrases[0], phrases[1]),
        n => format!("Agent: {}, {} and {} more", phrases[0], phrases[1], n - 2),
    }
}

pub struct Studio {
    pub screen: Screen,
    pub tab: Tab,
    pub devices: Vec<FoundDevice>,
    pub scanning: bool,
    pub scan_started: Option<Instant>,
    pub ai: AiState,
    pub providers: Vec<Provider>,
    pub others: Vec<String>,
    /// When a ChatGPT sign-in (codex login) was started.
    pub signin_started: Option<Instant>,
    pub chosen: Option<(String, String)>,
    pub connected: Option<String>,
    pub connecting: bool,
    pub busy: bool,
    pub chat: Vec<ChatItem>,
    pub attachments: Vec<PathBuf>,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Stable OriginLM conversation identity for this chat. Persisted with
    /// chat.json so a restart seeds the same canonical transcript.
    pub conversation: Option<String>,
    pub agent: Option<Agent>,
    pub mcp: Option<McpInfo>,
    pub composer: Option<Entity<TextInput>>,
    pub pending: Option<(String, Vec<PathBuf>)>,
    pub model_menu: bool,
    /// The user changed the home by hand since the agent last looked.
    pub home_changed: bool,
    pub scroll: ScrollHandle,
    pub drop_hover: bool,
    /// The copy button that just copied (shows "Copied" briefly).
    pub copied: Option<(String, Instant)>,
    /// Finished turns whose steps are unfolded (by user message index).
    pub expanded: std::collections::HashSet<usize>,
    pub turn_started: Option<Instant>,
    pub last_text_at: Option<Instant>,
    /// The selected object the user took out of the next prompt's context.
    pub chip_dismissed: Option<usize>,
}

impl Studio {
    pub fn new(first_run: bool) -> Self {
        Self {
            screen: if first_run { Screen::Welcome } else { Screen::Done },
            tab: Tab::Controls,
            devices: Vec::new(),
            scanning: false,
            scan_started: None,
            ai: AiState::Idle,
            providers: Vec::new(),
            others: Vec::new(),
            signin_started: None,
            chosen: None,
            connected: None,
            connecting: false,
            busy: false,
            chat: Vec::new(),
            attachments: Vec::new(),
            tokens_in: 0,
            tokens_out: 0,
            conversation: None,
            agent: None,
            mcp: None,
            composer: None,
            pending: None,
            model_menu: false,
            home_changed: false,
            scroll: ScrollHandle::new(),
            drop_hover: false,
            copied: None,
            expanded: Default::default(),
            turn_started: None,
            last_text_at: None,
            chip_dismissed: None,
        }
    }

    pub fn onboarding(&self) -> bool {
        self.screen != Screen::Done
    }

    fn provider(&self) -> Option<&Provider> {
        let (conn, _) = self.chosen.as_ref()?;
        self.providers.iter().find(|p| &p.connection_id == conn)
    }

    fn model_name(&self) -> Option<String> {
        let (_, model) = self.chosen.as_ref()?;
        self.provider()?.models.iter().find(|m| &m.id == model).map(|m| m.name.clone())
    }
}

/// Wires the MCP server, the agent thread, the composer and (for first runs)
/// the device scan into the app.
pub fn start(app: &mut Twinhaus, window: &mut Window, cx: &mut Context<Twinhaus>) {
    // Tool calls from the agent run on the UI thread against the live home.
    if !crate::app::manual_fixture() {
        let (call_tx, mut call_rx) = futures::channel::mpsc::unbounded::<ToolCall>();
        match mcp::start(call_tx) {
            Ok(info) => app.studio.mcp = Some(info),
            Err(e) => log::error!("MCP server failed: {e:#}"),
        }
        cx.spawn(async move |this, cx| {
            while let Some(call) = call_rx.next().await {
                let reply = this
                    .update(cx, |app, cx| app.handle_tool(&call.name, &call.args, cx))
                    .unwrap_or(ToolReply { text: "app closed".into(), is_error: true });
                let _ = call.reply.send(reply);
            }
        })
        .detach();

        let (ev_tx, mut ev_rx) = futures::channel::mpsc::unbounded::<agent::Event>();
        app.studio.agent = Some(Agent::spawn(app.studio.mcp.clone(), ev_tx));
        cx.spawn(async move |this, cx| {
            while let Some(first) = ev_rx.next().await {
                let mut batch = vec![first];
                while let Ok(more) = ev_rx.try_recv() {
                    batch.push(more);
                }
                if this
                    .update(cx, |app, cx| {
                        for e in batch {
                            app.on_agent_event(e, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    let composer = cx.new(|cx| {
        let mut t = TextInput::new(window, cx);
        t.set_placeholder(if app.studio.onboarding() { FIRST_ROOM_HINT } else { CHANGE_HINT });
        t.set_text_size(14.0);
        t.set_max_lines(8);
        t
    });
    cx.subscribe(&composer, |app, input, ev: &TextInputEvent, cx| match ev {
        TextInputEvent::Submit => app.submit_composer(cx),
        TextInputEvent::Pasted => {
            let pasted = input.update(cx, |t, _| t.take_pasted());
            app.take_pasted(pasted, cx);
        }
        TextInputEvent::RecallLast => {
            if let Some(last) = app.studio.chat.iter().rev().find(|c| c.role == Role::User).map(|c| c.text.clone()) {
                input.update(cx, |t, cx| t.set_text(last, cx));
            }
        }
        _ => {}
    })
    .detach();
    app.load_chat();
    app.studio.composer = Some(composer);
    let _ = window;

    if !app.studio.onboarding() {
        app.studio.tab = Tab::Controls;
    }
}

impl Twinhaus {
    // ---- discovery ------------------------------------------------------------

    pub fn begin_discovery(&mut self, cx: &mut Context<Self>) {
        self.begin_scan(cx);
        if self.studio.ai == AiState::Idle {
            self.studio.ai = AiState::Discovering;
            if let Some(a) = &self.studio.agent {
                a.send(Cmd::Discover);
            }
        }
        cx.notify();
    }

    /// The LAN device scan (SSDP + mDNS, about 5 s), once per launch.
    pub fn begin_scan(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("scan:devices") {
            return;
        }
        // Staged screenshots and e2e use isolated fixtures, never LAN discovery.
        if crate::app::manual_fixture()
            || ["TWINHAUS_SELFTEST", "TWINHAUS_SHOW"].iter().any(|key| std::env::var_os(key).is_some_and(|value| !value.is_empty()))
        {
            self.studio.scan_started.get_or_insert_with(Instant::now);
            self.studio.scanning = false;
            return;
        }
        if !self.studio.scanning && self.studio.scan_started.is_none() {
            self.studio.scanning = true;
            self.studio.scan_started = Some(Instant::now());
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<FoundDevice>>();
            std::thread::spawn(move || {
                let all = scan::scan(Duration::from_secs(5), |d| {
                    let _ = tx.unbounded_send(Some(d.clone()));
                });
                for d in all {
                    let _ = tx.unbounded_send(Some(d));
                }
                let _ = tx.unbounded_send(None);
            });
            cx.spawn(async move |this, cx| {
                while let Some(msg) = rx.next().await {
                    let done = msg.is_none();
                    let _ = this.update(cx, |app, cx| {
                        match msg {
                            Some(d) => match app.studio.devices.iter_mut().find(|x| x.id == d.id) {
                                Some(x) => *x = d,
                                None => app.studio.devices.push(d),
                            },
                            None => app.studio.scanning = false,
                        }
                        cx.notify();
                    });
                    if done {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub fn on_agent_event(&mut self, e: agent::Event, cx: &mut Context<Self>) {
        // Reading the home shows as a light sweeping across the room.
        if let agent::Event::Tool { name, status } = &e {
            if name.ends_with("home_read") {
                self.set_scanning(status == "started" || status == "running" || status == "in_progress");
            }
        }
        if matches!(e, agent::Event::TurnDone | agent::Event::Error(_)) {
            self.set_scanning(false);
        }
        let st = &mut self.studio;
        match e {
            agent::Event::Discovering => st.ai = AiState::Discovering,
            agent::Event::Others(o) => st.others = o,
            agent::Event::Providers(list) => {
                st.ai = AiState::Ready;
                let saved =
                    self.cfg.ai.clone().filter(|(c, m)| list.iter().any(|p| &p.connection_id == c && p.models.iter().any(|x| &x.id == m)));
                st.chosen = saved.or_else(|| {
                    let p = list.iter().find(|p| p.signed_in).or(list.first())?;
                    Some((p.connection_id.clone(), p.preferred_model()?.id.clone()))
                });
                st.providers = list;
                // A prompt typed while we were still looking goes out now.
                if st.pending.is_some() && st.connected.is_none() && !st.connecting {
                    self.connect_ai(cx);
                }
            }
            agent::Event::Connected { label } => {
                st.connecting = false;
                st.connected = Some(label.clone());
                if let Some(u) = st.chat.iter().rposition(|c| c.role == Role::User) {
                    st.chat[u].model.get_or_insert(label.clone());
                }
                if let Some((prompt, images)) = st.pending.take() {
                    self.dispatch_prompt(prompt, images, cx);
                }
            }
            agent::Event::Text(t) => {
                if st.chat.last().map(|c| c.role) != Some(Role::Assistant) {
                    st.chat.push(ChatItem::new(Role::Assistant, ""));
                }
                if let Some(last) = st.chat.last_mut() {
                    last.text.push_str(&t);
                }
                st.last_text_at = Some(Instant::now());
                follow(&st.scroll);
            }
            agent::Event::Tool { name, status } => {
                let short = name.rsplit("__").next().unwrap_or(&name).to_string();
                let s = status.to_ascii_lowercase();
                let starting = s == "started" || s == "running" || s == "in_progress" || s == "pending";
                if starting {
                    if st.chat.last().map(|c| c.role) != Some(Role::Assistant) {
                        st.chat.push(ChatItem::new(Role::Assistant, ""));
                    }
                    if let Some(last) = st.chat.last_mut() {
                        last.tools.push(short.clone());
                        last.steps.push(crate::chat::Step {
                            tool: short,
                            done: false,
                            failed: false,
                            secs: 0.0,
                            started: Some(Instant::now()),
                        });
                    }
                } else {
                    let failed = s.contains("fail") || s.contains("error");
                    if let Some(step) = st
                        .chat
                        .iter_mut()
                        .rev()
                        .take_while(|c| c.role != Role::User)
                        .flat_map(|c| c.steps.iter_mut())
                        .find(|x| x.tool == short && !x.done)
                    {
                        step.done = true;
                        step.failed = failed;
                        step.secs = step.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                    }
                }
                follow(&st.scroll);
            }
            agent::Event::Usage { input, output } => {
                st.tokens_in += input;
                st.tokens_out += output;
                if let Some(u) = st.chat.iter().rposition(|c| c.role == Role::User) {
                    st.chat[u].reply_tokens += input + output;
                }
            }
            agent::Event::TurnDone => {
                st.busy = false;
                for step in st.chat.iter_mut().rev().take_while(|c| c.role != Role::User).flat_map(|c| c.steps.iter_mut()) {
                    if !step.done {
                        step.done = true;
                        step.secs = step.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                    }
                }
                if let (Some(u), Some(t)) = (st.chat.iter().rposition(|c| c.role == Role::User), st.turn_started.take()) {
                    st.chat[u].reply_secs = Some(t.elapsed().as_secs_f32());
                }
                follow(&st.scroll);
                self.save_chat();
            }
            agent::Event::Error(msg) => {
                st.busy = false;
                st.connecting = false;
                if st.ai == AiState::Discovering {
                    st.ai = AiState::Failed(msg.clone());
                }
                st.chat.push(ChatItem::new(Role::Error, msg));
                st.turn_started = None;
                self.save_chat();
            }
        }
        cx.notify();
    }

    // ---- prompting --------------------------------------------------------------

    fn composer_text(&self, cx: &mut Context<Self>) -> String {
        self.studio.composer.as_ref().map(|c| c.read(cx).text().trim().to_string()).unwrap_or_default()
    }

    pub fn submit_composer(&mut self, cx: &mut Context<Self>) {
        let text = self.composer_text(cx);
        if text.is_empty() && self.studio.attachments.is_empty() {
            return;
        }
        if self.studio.busy {
            return;
        }
        if let Some(c) = &self.studio.composer {
            c.update(cx, |c, cx| c.clear(cx));
        }
        let images = std::mem::take(&mut self.studio.attachments);
        if self.studio.screen == Screen::Create {
            self.finish_onboarding(false, cx);
        }
        let text = if text.is_empty() { "Recreate my room from these photos.".to_string() } else { text };
        self.send_prompt(text, images, cx);
    }

    pub fn send_prompt(&mut self, text: String, images: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut item = ChatItem::new(Role::User, text.clone());
        item.images = images.clone();
        item.model = self.studio.connected.clone();
        self.studio.chat.push(item);
        self.studio.tab = Tab::Studio;
        self.studio.turn_started = Some(Instant::now());
        follow(&self.studio.scroll);
        self.save_chat();
        if self.studio.connected.is_some() {
            self.dispatch_prompt(text, images, cx);
            return;
        }
        self.studio.pending = Some((text, images));
        self.connect_ai(cx);
    }

    fn connect_ai(&mut self, cx: &mut Context<Self>) {
        // The suite normally never opens a provider session. With a scripted
        // loopback provider it drives the real connect path end to end.
        if crate::e2e::running() && !crate::e2e_ai::active() {
            return;
        }
        match (&self.studio.ai, self.studio.chosen.clone()) {
            (AiState::Ready, Some((connection_id, model_id))) => {
                self.studio.connecting = true;
                self.cfg.ai = Some((connection_id.clone(), model_id.clone()));
                self.cfg.save();
                let context = self.agent_context();
                let conversation_id = self.ensure_conversation();
                if let Some(a) = &self.studio.agent {
                    a.send(Cmd::Connect { connection_id, model_id, context, conversation_id });
                }
            }
            (AiState::Idle, _) => {
                self.begin_discovery(cx);
                self.studio.chat.push(ChatItem::new(Role::Note, "Looking for the AI you already use…"));
            }
            (AiState::Discovering, _) => {
                self.studio.chat.push(ChatItem::new(Role::Note, "Still looking for your AI. This goes out as soon as it's connected."));
            }
            _ => {
                self.studio.pending = None;
                self.studio.chat.push(ChatItem::new(
                    Role::Error,
                    "No signed-in AI yet. Open the AI menu above to sign in with ChatGPT or Claude. You can still build by hand in Controls.",
                ));
            }
        }
        cx.notify();
    }

    /// Turns `"image": 1` (the first photo in the user's latest message) or a
    /// file path into a picture stored with the house.
    pub(crate) fn resolve_image_refs(&mut self, ops: &mut [Value]) {
        let recent: Vec<PathBuf> = self.studio.chat.iter().rev().filter(|c| c.role == Role::User).flat_map(|c| c.images.clone()).collect();
        let latest: Vec<PathBuf> =
            self.studio.chat.iter().rev().find(|c| c.role == Role::User).map(|c| c.images.clone()).unwrap_or_default();
        for op in ops.iter_mut() {
            let Some(obj) = op.as_object_mut() else { continue };
            for (_, v) in obj.iter_mut() {
                let Some(img) = v.get_mut("image") else { continue };
                let n = img.as_u64().or_else(|| {
                    img.as_str().and_then(|s| s.trim().trim_start_matches(['#', ' ']).trim_start_matches("image").trim().parse().ok())
                });
                let src = match (n, img.as_str()) {
                    (Some(n), _) if n >= 1 => latest.get(n as usize - 1).or(recent.get(n as usize - 1)).cloned(),
                    (_, Some("latest" | "attached" | "photo")) => latest.first().or(recent.first()).cloned(),
                    (_, Some(p)) if std::path::Path::new(p).exists() => Some(PathBuf::from(p)),
                    _ => None,
                };
                if let Some(stored) = src.and_then(|p| crate::edit_ui::store_picture(&p)) {
                    *img = Value::String(stored.to_string_lossy().into_owned());
                }
            }
        }
    }

    /// The selected object that goes along with the next prompt.
    pub fn chip_target(&self) -> Option<usize> {
        self.selected.filter(|i| Some(*i) != self.studio.chip_dismissed && *i < self.layout.len())
    }

    /// Sends a prompt that is already in the chat (Retry).
    pub(crate) fn resend(&mut self, text: String, images: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.dispatch_prompt(text, images, cx);
    }

    fn dispatch_prompt(&mut self, text: String, images: Vec<PathBuf>, cx: &mut Context<Self>) {
        if crate::e2e::running() && !crate::e2e_ai::active() {
            log::info!("E2E: not sending a prompt to a real AI");
            return;
        }
        let mut context = String::new();
        if self.studio.home_changed {
            context.push_str("(home changed since your last turn)\n");
            context.push_str(&self.agent_context());
        }
        if !images.is_empty() {
            let names: Vec<String> = images
                .iter()
                .enumerate()
                .map(|(k, p)| format!("{} ({})", k + 1, p.file_name().and_then(|n| n.to_str()).unwrap_or("photo")))
                .collect();
            context.push_str(&format!(
                "attached images: {}. To show one in the room use \"image\":N on art, poster or photo.frame.\n",
                names.join(", ")
            ));
        }
        // "This", "it" and "here" mean the object the user has selected.
        if let Some(i) = self.chip_target() {
            let e = &self.layout.meta.entities[i];
            let p = self.layout.placements[i].pos;
            context.push_str(&format!(
                "selected: {} ({}, \"{}\") @{:.1},{:.1}. \"this\"/\"it\" means it.\n",
                e.name,
                e.kind,
                self.label(i),
                p.x,
                p.z
            ));
        }
        self.studio.home_changed = false;
        self.studio.busy = true;
        if let Some(a) = &self.studio.agent {
            a.send(Cmd::Send { prompt: text, context, images });
        }
        cx.notify();
    }

    /// What the agent sees about the home and devices up front (once).
    fn agent_context(&self) -> String {
        let mut s = self.house_line();
        s.push_str(&home::summary(&self.home, &self.layout.meta, &self.layout.placements, false));
        s.push_str(&self.devices_text());
        s
    }

    /// The stable OriginLM conversation id for this chat. Created on first
    /// use and saved with the chat, so a restart seeds the same transcript.
    pub fn ensure_conversation(&mut self) -> String {
        if let Some(id) = &self.studio.conversation {
            return id.clone();
        }
        let id = format!("twinhaus-{}-{:016x}", crate::house::now(), rand::random::<u64>());
        self.studio.conversation = Some(id.clone());
        self.save_chat();
        id
    }

    /// Picks the model for this conversation. The live session switches with
    /// `sessions.switchModel` on the next turn, so the chat and its transcript
    /// stay together.
    pub fn choose_model(&mut self, connection_id: String, model_id: String, cx: &mut Context<Self>) {
        let pick = (connection_id, model_id);
        if self.studio.chosen.as_ref() != Some(&pick) {
            self.studio.chosen = Some(pick.clone());
            self.studio.connected = None;
            self.cfg.ai = Some(pick);
            self.cfg.save();
        }
        self.studio.model_menu = false;
        cx.notify();
    }

    pub fn new_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(a) = &self.studio.agent {
            a.send(Cmd::Disconnect);
        }
        self.studio.connected = None;
        self.studio.chat.clear();
        self.studio.expanded.clear();
        self.studio.conversation = None;
        let _ = std::fs::remove_file(crate::app::data_dir().join("chat.json"));
        self.studio.busy = false;
        cx.notify();
    }

    pub fn attach_photos(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:photos") {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Add room photos".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                let _ = this.update(cx, |app, cx| {
                    app.add_attachments(paths);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn add_attachments(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp" | "heic")
                && self.studio.attachments.len() < 4
                && !self.studio.attachments.contains(&p)
            {
                self.studio.attachments.push(p);
            }
        }
    }

    pub fn finish_onboarding(&mut self, sample: bool, cx: &mut Context<Self>) {
        self.studio.screen = Screen::Done;
        if let Some(c) = &self.studio.composer {
            c.update(cx, |c, _| c.set_placeholder(CHANGE_HINT));
        }
        self.cfg.onboarded = true;
        self.cfg.save();
        if sample {
            self.home = Home::sample();
            self.studio.tab = Tab::Controls;
        } else {
            self.home = Home::empty("Main room");
            self.studio.tab = Tab::Studio;
        }
        self.house = crate::house::House::with_room(self.home.clone());
        if sample {
            match crate::demo::house(&self.template) {
                Ok(h) => {
                    self.home = h.rooms[h.active].clone();
                    self.house = h;
                }
                Err(e) => log::warn!("demo home: {e}"),
            }
        }
        self.rebuild_home();
        self.cam = self.default_camera();
        self.record(if sample { "Opened the demo home" } else { "Started a new home" }, "start");
        if sample {
            self.match_monitors(cx);
        }
        cx.notify();
    }

    // ---- tool calls from the agent ------------------------------------------------

    pub fn handle_tool(&mut self, name: &str, args: &Value, cx: &mut Context<Self>) -> ToolReply {
        let ok = |text: String| ToolReply { text, is_error: false };
        match name {
            "home_read" => {
                let plan = args.get("plan").and_then(Value::as_bool).unwrap_or(false);
                let mut s = self.house_line();
                s.push_str(&home::summary(&self.home, &self.layout.meta, &self.layout.placements, plan));
                s.push_str(&self.lights_text());
                ok(s)
            }
            "catalog" => ok(prefabs::catalog_text()),
            "devices" => ok(self.devices_text()),
            "home_apply" => {
                let ops: Vec<Value> = match args.get("ops") {
                    Some(Value::Array(a)) => a.clone(),
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_default(),
                    _ => Vec::new(),
                };
                if ops.is_empty() {
                    return ToolReply { text: "ops must be a non-empty array".into(), is_error: true };
                }
                let mut ops = ops;
                self.resolve_image_refs(&mut ops);
                // Edits happen in a room, not the whole-house view.
                if self.house_view.is_some() {
                    self.exit_house_view(None, cx);
                }
                // Snapshot first so "Undo" returns to exactly this state, then
                // keep intermediate steps out of the history.
                self.sync_layout();
                let base = self.record("Your changes", "you");
                let placed_before = self.placements_by_name();
                self.batching = true;
                let template = self.template.clone();
                let start_room = self.house.active;
                let rooms_before = self.house.rooms.len();
                let before = self.home.count(&template);
                let outcomes = self.run_ops(ops, cx);
                self.sync_layout();
                self.batching = false;
                let after = if self.house.active == start_room && self.house.rooms.len() == rooms_before {
                    self.home.count(&template)
                } else {
                    before
                };
                let rev = self.record(summarize_batch(&outcomes), "agent");
                let stagger = crate::chat::stagger_for(outcomes.len());
                if self.house.active == start_room {
                    self.animate_changes(&placed_before, stagger);
                    self.frame_changes();
                } else {
                    // A new or different room: everything in it builds in.
                    let n = self.layout.len().max(1);
                    self.animate_changes(&Default::default(), crate::chat::stagger_for(n).min(0.09));
                }
                let mut item = ChatItem::new(Role::Edit, "");
                item.shown = Some(Instant::now());
                item.stagger = stagger;
                item.undo_to = (rev != base).then_some(base);
                item.redo_to = Some(rev);
                item.removed = before.saturating_sub(after);
                item.lines = outcomes.iter().map(|o| (o.ok, o.text.clone())).collect();
                self.studio.chat.push(item);
                follow(&self.studio.scroll);
                self.save_chat();
                cx.notify();
                let failed = outcomes.iter().filter(|o| !o.ok).count();
                let mut text: String = outcomes.iter().map(|o| format!("{} {}\n", if o.ok { "ok" } else { "ERR" }, o.text)).collect();
                // Cheap layout feedback so the agent can fix problems in the
                // same turn without another read.
                let warnings = self.layout_warnings();
                for w in warnings.iter().take(8) {
                    text.push_str(&format!("warn {w}\n"));
                }
                text.push_str(&match after {
                    1 => format!("1 item in {}", self.home.name),
                    n => format!("{n} items in {}", self.home.name),
                });
                if after < before {
                    text.push_str(&format!(" (was {before}; {} removed. The user can undo this batch from its card.)", before - after));
                }
                ToolReply { text, is_error: failed == outcomes.len() }
            }
            _ => ToolReply { text: format!("unknown tool {name}"), is_error: true },
        }
    }

    /// Runs a batch: house ops (new_room, open_room, ...) switch rooms, and the
    /// ops between them apply to whichever room is open.
    pub(crate) fn run_ops(&mut self, ops: Vec<Value>, cx: &mut Context<Self>) -> Vec<home::OpOutcome> {
        let mut outcomes = Vec::new();
        let mut pending: Vec<Value> = Vec::new();
        for op in ops {
            let key = op.as_object().and_then(|o| o.keys().next().cloned()).unwrap_or_default();
            if key == "ha" {
                if !pending.is_empty() {
                    outcomes.extend(self.apply_room_ops(std::mem::take(&mut pending), cx));
                }
                outcomes.push(self.ha_op(&op["ha"], cx));
            } else if matches!(key.as_str(), "new_room" | "open_room" | "rename_room" | "remove_room") {
                if !pending.is_empty() {
                    outcomes.extend(self.apply_room_ops(std::mem::take(&mut pending), cx));
                }
                let (outcome, follow) = self.house_op(&key, &op[&key], cx);
                outcomes.push(outcome);
                pending.extend(follow);
            } else {
                pending.push(op);
            }
        }
        if !pending.is_empty() {
            outcomes.extend(self.apply_room_ops(pending, cx));
        }
        outcomes
    }

    /// Applies a run of in-room ops to the open room.
    pub(crate) fn apply_room_ops(&mut self, ops: Vec<Value>, cx: &mut Context<Self>) -> Vec<home::OpOutcome> {
        let template = self.template.clone();
        let ceiling_before = (self.home.room.roof.clone(), self.home.room.h, self.home.room.peak());
        let (outcomes, fx) = home::apply(&mut self.home, &ops, &template);
        let moved_items = fx.moves.iter().any(|(id, _, _)| self.home.item(id).is_some());
        if fx.geometry || moved_items {
            self.rebuild_home();
        }
        // Sample-room fixtures that hang from the ceiling follow it.
        if ceiling_before != (self.home.room.roof.clone(), self.home.room.h, self.home.room.peak()) {
            for i in 0..self.layout.len() {
                if self.layout.meta.entities[i].mount == crate::scene_meta::Mount::Ceiling
                    && self.home.item(&self.layout.meta.entities[i].name).is_none()
                {
                    let p = self.layout.placements[i];
                    self.layout.set_carrying(i, p);
                }
            }
        }
        for (id, pos, yaw) in &fx.moves {
            if self.home.item(id).is_some() {
                continue;
            }
            if let Some(i) = self.layout.meta.index(id) {
                let mut p = self.layout.placements[i];
                if pos[0].is_finite() && pos[2].is_finite() {
                    p.pos.x = pos[0];
                    p.pos.z = pos[2];
                }
                if pos[1].is_finite() {
                    p.pos.y = pos[1];
                }
                if let Some(y) = yaw {
                    p.yaw = y.to_radians();
                }
                self.layout.set_carrying(i, p);
            }
        }
        for (id, v) in &fx.lights {
            self.agent_light(id, v, cx);
        }
        if let Some(sc) = &fx.scene {
            if let Some(i) = SCENES.iter().position(|s| s.key == sc.as_str()) {
                self.apply_scene(i, cx);
            }
        }
        if let Some(f) = &fx.focus {
            if let Some(i) = self.layout.meta.index(f) {
                self.focus_on(i, cx);
            }
        }
        outcomes
    }

    /// House-level ops: new_room, open_room, rename_room, remove_room.
    /// Returns the outcome and any ops to run in the (new) open room.
    fn house_op(&mut self, key: &str, v: &Value, cx: &mut Context<Self>) -> (home::OpOutcome, Vec<Value>) {
        let ok = |text: String| home::OpOutcome { ok: true, text };
        let err = |text: String| home::OpOutcome { ok: false, text };
        let name_of = |v: &Value| v.as_str().map(str::to_string).or_else(|| v.get("name").and_then(Value::as_str).map(str::to_string));
        let rooms = |app: &Self| app.house.rooms.iter().map(|r| r.name.clone()).collect::<Vec<_>>().join(", ");
        match key {
            "new_room" => {
                let name = name_of(v);
                let i = self.add_room(name.as_deref(), cx);
                let made = self.house.rooms[i].name.clone();
                // Size, finishes and roof in the same op apply to the new room.
                let mut follow = Vec::new();
                if let Some(obj) = v.as_object() {
                    let mut room = obj.clone();
                    room.remove("name");
                    if !room.is_empty() {
                        follow.push(serde_json::json!({ "room": room }));
                    }
                }
                (ok(format!("new room {made} (now open)")), follow)
            }
            "open_room" => match name_of(v).and_then(|n| self.house.find(&n)) {
                Some(i) => {
                    self.switch_room(i, cx);
                    (ok(format!("opened {}", self.home.name)), Vec::new())
                }
                None => (err(format!("no room {} (rooms: {})", name_of(v).unwrap_or_default(), rooms(self))), Vec::new()),
            },
            "rename_room" => {
                let (index, to) = match (v.as_str(), v.get("from").and_then(Value::as_str), v.get("to").and_then(Value::as_str)) {
                    (Some(to), _, _) => (Some(self.house.active), to.to_string()),
                    (None, Some(from), Some(to)) => (self.house.find(from), to.to_string()),
                    (None, None, Some(to)) => (Some(self.house.active), to.to_string()),
                    _ => return (err("rename_room needs a name, or {from,to}".into()), Vec::new()),
                };
                match index {
                    Some(i) if !to.trim().is_empty() => {
                        let old = self.house.rooms[i].name.clone();
                        self.rename_room(i, &to, cx);
                        (ok(format!("renamed {old} to {}", self.house.rooms[i].name)), Vec::new())
                    }
                    _ => (err(format!("no such room (rooms: {})", rooms(self))), Vec::new()),
                }
            }
            "remove_room" => match name_of(v).and_then(|n| self.house.find(&n)) {
                Some(_) if self.house.rooms.len() <= 1 => (err("can't remove the only room".into()), Vec::new()),
                Some(i) => {
                    let name = self.house.rooms[i].name.clone();
                    self.delete_room(i, cx);
                    (ok(format!("removed room {name} (undo restores it)")), Vec::new())
                }
                None => (err(format!("no room {} (rooms: {})", name_of(v).unwrap_or_default(), rooms(self))), Vec::new()),
            },
            _ => (err(format!("unknown op {key}")), Vec::new()),
        }
    }

    /// One line naming every room, the open one marked.
    pub fn house_line(&self) -> String {
        let rooms: Vec<String> = self
            .house
            .rooms
            .iter()
            .enumerate()
            .map(|(i, r)| if i == self.house.active { format!("{} (open)", r.name) } else { r.name.clone() })
            .collect();
        format!("house rooms: {}\n", rooms.join(" | "))
    }

    /// Puts the house back the way it was before an agent batch.
    pub fn undo_edit(&mut self, chat: usize, to: u64, cx: &mut Context<Self>) {
        if !self.restore_to(to, "Undid an agent edit", cx) {
            return;
        }
        if let Some(c) = self.studio.chat.get_mut(chat) {
            c.undone = true;
        }
        self.studio.chat.push(ChatItem::new(Role::Note, "Undone. The room is back to how it was before those edits."));
        follow(&self.studio.scroll);
        cx.notify();
    }

    pub fn redo_edit(&mut self, chat: usize, to: u64, cx: &mut Context<Self>) {
        if !self.restore_to(to, "Redid an agent edit", cx) {
            return;
        }
        if let Some(c) = self.studio.chat.get_mut(chat) {
            c.undone = false;
        }
        cx.notify();
    }

    /// Footprint overlaps between floor furniture that can't stack.
    fn layout_warnings(&self) -> Vec<String> {
        let n = self.layout.len();
        let floor: Vec<usize> = (0..n)
            .filter(|&i| {
                let e = &self.layout.meta.entities[i];
                e.mount == crate::scene_meta::Mount::Floor
                    && !self.layout.can_stack(i)
                    && !matches!(e.kind.as_str(), "rug" | "chair.office" | "chair" | "loft")
            })
            .collect();
        let mut out = Vec::new();
        for (a_i, &a) in floor.iter().enumerate() {
            let (alo, ahi) = self.layout.world_bounds(a);
            for &b in &floor[a_i + 1..] {
                let (blo, bhi) = self.layout.world_bounds(b);
                let ox = ahi.x.min(bhi.x) - alo.x.max(blo.x);
                let oz = ahi.z.min(bhi.z) - alo.z.max(blo.z);
                // A bed up on a loft doesn't collide with the desk below it.
                let oy = ahi.y.min(bhi.y) - alo.y.max(blo.y);
                if ox > 0.25 && oz > 0.25 && oy > 0.2 {
                    out.push(format!(
                        "{} overlaps {} by {:.1}x{:.1} ft",
                        self.layout.meta.entities[a].name, self.layout.meta.entities[b].name, ox, oz
                    ));
                }
            }
        }
        out
    }

    fn agent_light(&mut self, id: &str, v: &Value, cx: &mut Context<Self>) {
        let Some(entity) = self.layout.meta.index(id) else { return };
        if let Some(h) = v.get("hue").and_then(Value::as_str) {
            self.bind_device(entity, h.to_string(), cx);
        }
        if v.get("on").and_then(Value::as_bool) == Some(false) {
            self.set_power(entity, false, cx);
            return;
        }
        if let Some(bri) = v.get("bri").and_then(Value::as_f64) {
            self.set_brightness(entity, (bri as f32 / 100.0).clamp(0.01, 1.0), cx);
        }
        if let Some(k) = v.get("ct").and_then(Value::as_f64) {
            let mired = (1_000_000.0 / k.max(1000.0)) as f32;
            self.set_ct(entity, ((mired - 153.0) / 347.0).clamp(0.0, 1.0), cx);
        }
        if let Some(c) = v.get("color").and_then(Value::as_str) {
            if let Some((h, s)) = color_to_hs(c) {
                self.set_color(entity, (h * 65535.0) as u16, (s * 254.0) as u8, cx);
            } else if c == "warm" {
                self.set_ct(entity, 0.62, cx);
            } else if c == "white" || c == "cool" {
                self.set_ct(entity, 0.15, cx);
            }
        }
        if v.get("on").and_then(Value::as_bool) == Some(true) {
            self.set_power(entity, true, cx);
        }
    }

    fn lights_text(&self) -> String {
        let mut s = String::from("lights: ");
        let parts: Vec<String> = self
            .light_devs
            .iter()
            .map(|d| {
                let name = &self.layout.meta.entities[d.entity].name;
                match self.state_of(d.entity) {
                    Some(st) if st.on => format!(
                        "{name}=on {}%{}",
                        (st.bri as f32 / 2.54) as i32,
                        d.hue_id.as_ref().map(|h| format!(" hue#{h}")).unwrap_or_default()
                    ),
                    Some(_) => format!("{name}=off"),
                    None => format!("{name}=unbound"),
                }
            })
            .collect();
        s.push_str(&if parts.is_empty() { "none".into() } else { parts.join(" | ") });
        s.push('\n');
        s
    }

    pub fn devices_text(&self) -> String {
        let mut s = self.monitors_text();
        if !self.studio.devices.is_empty() {
            s.push_str("network: ");
            let v: Vec<String> = self
                .studio
                .devices
                .iter()
                .filter(|d| !matches!(d.kind, DeviceKind::Router | DeviceKind::Computer))
                .map(|d| format!("{} ({}{})", d.name, d.kind.label(), d.model.as_ref().map(|m| format!(" {m}")).unwrap_or_default()))
                .collect();
            s.push_str(&v.join("; "));
            s.push('\n');
        }
        if !self.light_names.is_empty() {
            let mut ids: Vec<(&String, &String)> = self.light_names.iter().filter(|(id, _)| !id.starts_with("ha:")).collect();
            ids.sort();
            let v: Vec<String> = ids
                .iter()
                .map(|(id, name)| {
                    let bound = self
                        .light_devs
                        .iter()
                        .find(|d| d.hue_id.as_deref() == Some(id.as_str()))
                        .map(|d| self.layout.meta.entities[d.entity].name.clone());
                    format!("#{id} \"{name}\"{}", bound.map(|b| format!("→{b}")).unwrap_or_default())
                })
                .collect();
            s.push_str(&format!("hue lights: {}\n", v.join(", ")));
        }
        if !self.ha.entities.is_empty() {
            let entities: Vec<String> = self
                .ha
                .entities
                .iter()
                .take(60)
                .map(|entity| format!("{} \"{}\" {}", entity.id, entity.name(), entity.reading()))
                .collect();
            s.push_str(&format!("home assistant: {}\n", entities.join("; ")));
        }
        s
    }

    // ---- views ------------------------------------------------------------------

    pub fn side_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let tab = self.studio.tab;
        let tab_btn = |id: &'static str, label: &'static str, active: bool| {
            crate::ui::base_button(id)
                .role(gpui::Role::Tab)
                .line_height(gpui::phi())
                .aria_selected(active)
                .accessibility_label(label)
                .selected(active)
                .flex_1()
                .h(px(30.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .rounded(px(8.0))
                .text_size(px(T_SM))
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .text_color(if active { rgb(TEXT) } else { rgb(DIM) })
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(TEXT)))
                .child(label)
        };
        let content = match tab {
            Tab::Studio => self.agent_panel(cx),
            Tab::Controls => self.panel(cx),
        };
        div()
            .w(px(self.panel_w))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(PANEL))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                div().flex_none().p(px(8.0)).border_b_1().border_color(rgb(LINE_SOFT)).child(
                    gpui_kit::base::Tabs::new("studio-tabs")
                        .relative()
                        .flex()
                        .gap(px(4.0))
                        .p(px(3.0))
                        .rounded(px(10.0))
                        .bg(rgb(CARD))
                        .child({
                            // The highlight springs between tabs (gpui-motion).
                            let half = (self.panel_w - 16.0 - 6.0 - 4.0) / 2.0;
                            let x = if tab == Tab::Studio { 0.0 } else { half + 4.0 };
                            let f = self.motions.sample("tab-indicator", crate::motion::slide_to(x));
                            div()
                                .absolute()
                                .top(px(3.0))
                                .left(px(3.0 + f.target().x_px()))
                                .w(px(half))
                                .h(px(30.0))
                                .rounded(px(8.0))
                                .bg(rgb(CARD_HI))
                        })
                        .child(tab_btn("tab-studio", "Studio", tab == Tab::Studio).on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:1");
                            {
                                this.studio.tab = Tab::Studio;
                                if this.studio.ai == AiState::Idle {
                                    this.begin_discovery(cx);
                                }
                                cx.notify();
                            }
                        })))
                        .child(tab_btn("tab-controls", "Controls", tab == Tab::Controls).on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:2");
                            {
                                this.studio.tab = Tab::Controls;
                                cx.notify();
                            }
                        }))),
                ),
            )
            .child(div().flex_1().min_h(px(0.0)).child(content))
            .into_any_element()
    }

    fn ai_pill(&self, _cx: &mut Context<Self>) -> gpui_kit::base::Button {
        let st = &self.studio;
        let (dot_c, text) = match (&st.ai, &st.connected, st.provider()) {
            (_, Some(label), p) => {
                (OK, format!("{label}{}", p.and_then(|p| p.plan.clone()).map(|pl| format!(" · {pl}")).unwrap_or_default()))
            }
            (AiState::Ready, None, Some(p)) => (ACCENT, format!("{} · {}", p.name, st.model_name().unwrap_or_default())),
            (AiState::Discovering, _, _) => (WARN, "Finding your AI…".into()),
            (AiState::Failed(_), _, _) => (BAD, "No AI found".into()),
            _ => (DIM, "Choose an AI".into()),
        };
        crate::ui::base_button("ai-pill")
            .accessibility_label(format!("Choose AI model: {text}"))
            .justify_start()
            .flex()
            .items_center()
            .gap(px(7.0))
            .h(px(28.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(CARD_HI)))
            .child(dot(rgb(dot_c).into(), 7.0))
            .child(div().text_size(px(T_XS + 0.5)).text_color(rgb(MUTED)).truncate().child(text))
            .child(div().flex_1())
            .child(icon("down", 12.0, rgb(DIM)))
    }

    fn kit_model_picker(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let owner = cx.entity().downgrade();
        gpui_kit::base::Popover::new("model-picker")
            .open(self.studio.model_menu)
            .offset(px(8.0))
            .trigger(self.ai_pill(cx))
            .on_open_change(cx.listener(|this, open: &bool, _, cx| {
                this.studio.model_menu = *open;
                if *open && this.studio.ai == AiState::Idle {
                    this.begin_discovery(cx);
                }
                cx.notify();
            }))
            .content(move |_, _, cx| {
                owner
                    .update(cx, |app, cx| {
                        // Match the original panel-relative inset, independently of the pill width.
                        div().relative().left(px(-2.0)).w(px(app.panel_w - 25.0)).child(app.model_menu(cx)).into_any_element()
                    })
                    .unwrap_or_else(|_| div().into_any_element())
            })
    }

    fn model_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut col = card().gap(px(4.0)).p(px(8.0)).bg(rgb(CARD_HI)).shadow(ui::soft_shadow());
        if self.studio.providers.is_empty() {
            col = col.child(body(match &self.studio.ai {
                AiState::Discovering => "Looking for Claude Code, Codex and OpenCode…".to_string(),
                AiState::Failed(e) => e.clone(),
                _ => "No signed-in AI found yet.".into(),
            }));
        }
        for p in &self.studio.providers {
            col = col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pt(px(4.0))
                    .child(div().text_size(px(T_XS)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(MUTED)).child(p.name.clone()))
                    .when_some(p.plan.clone(), |el, plan| el.child(div().text_size(px(T_XS)).text_color(rgb(OK)).child(plan))),
            );
            for m in p.models.iter().take(7) {
                let chosen = self.studio.chosen.as_ref() == Some(&(p.connection_id.clone(), m.id.clone()));
                let pick = (p.connection_id.clone(), m.id.clone());
                col = col.child(
                    crate::ui::base_button(SharedString::from(format!("model-{}", m.id)))
                        .accessibility_label(m.name.clone())
                        .selected(chosen)
                        .aria_toggled(if chosen { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(if chosen { rgb(ACCENT_SOFT) } else { gpui::rgba(0x00000000) })
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(CARD_HOVER)))
                        .child(div().text_size(px(T_SM)).text_color(if chosen { rgb(ACCENT_HI) } else { rgb(TEXT) }).child(m.name.clone()))
                        .when(Some(&m.id) == p.preferred_model().map(|x| &x.id), |el| {
                            el.child(div().text_size(px(9.5)).text_color(rgb(DIM)).child("recommended"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:3");
                            {
                                this.choose_model(pick.0.clone(), pick.1.clone(), cx);
                            }
                        })),
                );
            }
        }
        if !self.studio.others.is_empty() {
            col = col.child(
                div()
                    .pt(px(6.0))
                    .text_size(px(T_XS))
                    .text_color(rgb(DIM))
                    .child(format!("Also installed: {}", self.studio.others.join(", "))),
            );
        }
        // Use the same tools from a terminal agent (explicit, one click each).
        col = col.child(
            div()
                .pt(px(8.0))
                .mt(px(4.0))
                .border_t_1()
                .border_color(rgb(LINE_SOFT))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(T_XS))
                        .text_color(rgb(DIM))
                        .child("Already live in a terminal? Claude Code, Codex and Cursor can work on this home from there."),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(button("copy-mcp", "Copy MCP command", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:4");
                            {
                                let exe =
                                    std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "twinhaus.exe".into());
                                let cmd = format!("claude mcp add twinhaus -- \"{exe}\" mcp");
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd));
                                this.studio.model_menu = false;
                                this.toast(
                                    "Copied. Paste it in a terminal (for Codex, add the same command to ~/.codex/config.toml)",
                                    crate::app::ToastKind::Ok,
                                    cx,
                                );
                            }
                        })))
                        .child(button("install-skill", "Install skill", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:5");
                            {
                                let msg = match install_skill() {
                                    Ok(p) => format!("Skill installed at {}", p.display()),
                                    Err(e) => format!("Couldn't install the skill: {e}"),
                                };
                                this.studio.model_menu = false;
                                this.toast(msg, crate::app::ToastKind::Info, cx);
                            }
                        }))),
                ),
        );
        col.into_any_element()
    }

    pub fn agent_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let st = &self.studio;
        let header = div()
            .flex_none()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .border_b_1()
            .border_color(rgb(LINE_SOFT))
            .child(div().flex_1().min_w(px(0.0)).child(self.kit_model_picker(cx)))
            .child(
                div().flex().items_center().gap(px(8.0)).child(
                    gpui_kit::component::button::Button::new("new-chat")
                        .map(|button| {
                            use gpui_kit::component::button::ButtonVariants;
                            button.text().compact()
                        })
                        .accessibility_label("New chat")
                        .text_size(px(T_XS))
                        .text_color(rgb(DIM))
                        .cursor_pointer()
                        .child(div().text_size(px(T_XS)).child("New chat"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:6");
                            this.new_chat(cx)
                        })),
                ),
            );

        let empty = st.chat.is_empty();
        let list = if empty { div().px(px(16.0)).py(px(16.0)).child(self.empty_studio(cx)).into_any_element() } else { self.chat_list(cx) };

        div()
            .id("studio-panel")
            .group("studio-drop")
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.take_files(paths.paths().to_vec(), cx)))
            .child(header)
            .child(ui::scroll_area(
                "chat-scroll-kit",
                &self.studio.scroll,
                div()
                    .id("chat-scroll")
                    .role(gpui::Role::ScrollView)
                    .aria_label("Conversation history")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.studio.scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .child(list),
            ))
            .when(!near_bottom(&self.studio.scroll), |el| {
                el.child(
                    div().absolute().bottom(px(118.0)).left_0().right_0().flex().justify_center().child(
                        crate::ui::base_button("jump-latest")
                            .accessibility_label("Jump to latest")
                            .px(px(12.0))
                            .py(px(6.0))
                            .rounded_full()
                            .bg(ui::glass(0.92))
                            .shadow(ui::soft_shadow())
                            .text_size(px(T_XS))
                            .text_color(rgb(MUTED))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .child(if self.studio.busy { "Jump to latest, still working" } else { "Jump to latest" })
                            .on_click(cx.listener(|this, _, window, cx| {
                                crate::kit_gate::record_intent("studio.rs:7");
                                {
                                    this.focus_shell(window, cx);
                                    this.studio.scroll.scroll_to_bottom();
                                    cx.notify();
                                }
                            })),
                    ),
                )
            })
            .child(self.composer_box(false, cx))
            .child(self.drop_layer())
            .into_any_element()
    }

    fn empty_studio(&self, cx: &mut Context<Self>) -> AnyElement {
        let ideas: [(&str, &str); 4] = [
            ("Find a spot for a reading chair", "Find a good spot for an armchair and a floor lamp, somewhere I'd actually sit and read."),
            ("Fit a bigger bed", "Swap the bed for a queen and rearrange so there's still 3 ft to walk past it."),
            ("Copy my real room from photos", "Build my room from the photos I attach."),
            ("Start from a floor plan", ""),
        ];
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .pt(px(10.0))
            .child(div().font_family(TITLE_FONT).text_size(px(26.0)).text_color(rgb(TEXT)).child("What should we change?"))
            .child(body("Say it the way you'd say it to a friend helping you move furniture. Anything can be undone."))
            .when(self.studio.ai == AiState::Ready && !self.studio.providers.iter().any(|p| p.signed_in), |el| el.child(self.get_ai(cx)))
            .child(div().flex().flex_col().children(ideas.iter().enumerate().map(|(k, (label, prompt))| {
                let prompt = prompt.to_string();
                crate::ui::base_button(SharedString::from(format!("idea-{k}")))
                    .accessibility_label(label.to_string())
                    .justify_start()
                    .py(px(9.0))
                    .border_t_1()
                    .border_color(rgb(LINE_SOFT))
                    .text_size(px(T_SM))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("studio.rs:8");
                        {
                            if prompt.is_empty() {
                                this.pick_plan(cx);
                                return;
                            }
                            if let Some(c) = &this.studio.composer {
                                let p = prompt.clone();
                                c.update(cx, |c, cx| c.set_text(p, cx));
                            }
                            cx.notify();
                        }
                    }))
            })))
            .into_any_element()
    }

    /// The prompt box: used in the studio and (large) on the Create screen.
    fn composer_box(&self, large: bool, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.studio.busy;
        let thumbs = div().flex().gap(px(6.0)).children(self.studio.attachments.iter().enumerate().map(|(k, p)| {
            crate::ui::base_button(SharedString::from(format!("att-{k}")))
                .accessibility_label(format!("Remove attachment {}", k + 1))
                .relative()
                .w(px(if large { 72.0 } else { 52.0 }))
                .h(px(if large { 54.0 } else { 40.0 }))
                .rounded(px(7.0))
                .overflow_hidden()
                .border_1()
                .border_color(rgb(LINE))
                .child(img(p.clone()).size_full().object_fit(gpui::ObjectFit::Cover))
                .child(
                    div()
                        .absolute()
                        .top(px(2.0))
                        .right(px(2.0))
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(ui::glass(0.85))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon("close", 10.0, rgb(TEXT))),
                )
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("studio.rs:9");
                    {
                        if k < this.studio.attachments.len() {
                            this.studio.attachments.remove(k);
                        }
                        cx.notify();
                    }
                }))
        }));
        let input = self.studio.composer.clone();
        let send_label = if busy {
            "Stop"
        } else if large {
            "Build it"
        } else {
            "Send"
        };
        div()
            .id(if large { "composer-large" } else { "composer" })
            .flex_none()
            .m(px(if large { 0.0 } else { 12.0 }))
            .p(px(if large { 16.0 } else { 10.0 }))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .rounded(px(if large { 18.0 } else { 14.0 }))
            .bg(if large { ui::glass(0.92) } else { rgb(CARD).into() })
            .border_1()
            .border_color(if self.studio.drop_hover { rgb(ACCENT) } else { rgb(LINE) })
            .when(large, |el| el.shadow(ui::soft_shadow()))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.take_files(paths.paths().to_vec(), cx);
            }))
            .when(!self.studio.attachments.is_empty(), |el| el.child(thumbs))
            .when_some(self.chip_target().filter(|_| !large), |el, i| {
                el.child(
                    div().flex().items_center().gap(px(6.0)).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(7.0))
                            .bg(rgb(CARD_HI))
                            .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(rgb(ACCENT)))
                            .child(div().text_size(px(T_XS)).text_color(rgb(MUTED)).child(format!("About: {}", self.label(i))))
                            .child(
                                crate::ui::base_button("chip-x")
                                    .accessibility_label("Dismiss object context")
                                    .text_size(px(T_XS))
                                    .text_color(rgb(DIM))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(rgb(TEXT)))
                                    .child(icon("close", 11.0, rgb(MUTED)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        crate::kit_gate::record_intent("studio.rs:10");
                                        {
                                            this.studio.chip_dismissed = Some(i);
                                            cx.notify();
                                        }
                                    })),
                            ),
                    ),
                )
            })
            .when_some(input, |el, input| el.child(div().min_h(px(if large { 64.0 } else { 22.0 })).child(input)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(button("attach", "Add photos", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:11");
                                this.attach_photos(cx)
                            })))
                            .when(large, |el| el.child(self.kit_model_picker(cx))),
                    )
                    .child(button("send", send_label, if busy { Variant::Secondary } else { Variant::Primary }).on_click(cx.listener(
                        move |this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:12");
                            {
                                if this.studio.busy {
                                    if let Some(a) = &this.studio.agent {
                                        a.send(Cmd::Cancel);
                                    }
                                } else {
                                    this.submit_composer(cx);
                                }
                            }
                        },
                    ))),
            )
            .into_any_element()
    }

    // ---- onboarding -------------------------------------------------------------

    pub fn onboarding(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let screen = self.studio.screen;
        let body_el = match screen {
            Screen::Welcome => self.welcome(cx),
            Screen::Discover => self.discover(cx),
            Screen::Create => self.create(cx),
            Screen::Done => div().into_any_element(),
        };
        let inset = (self.win.x * 0.08).max(48.0);
        // Words on the dark side, the room turning on the right.
        let clear = if screen == Screen::Welcome { 0.5 } else { 0.62 };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .bg(gpui::linear_gradient(
                90.0,
                gpui::linear_color_stop(hsla(0.07, 0.25, 0.035, 0.98), if screen == Screen::Welcome { 0.0 } else { 0.3 }),
                gpui::linear_color_stop(hsla(0.07, 0.25, 0.035, 0.0), clear),
            ))
            .flex()
            .items_center()
            .justify_start()
            .pl(px(inset))
            .child(div().child(body_el).with_animation(
                SharedString::from(format!("onb-{screen:?}")),
                Animation::new(Duration::from_millis(360)).with_easing(gpui::ease_out_quint()),
                |el, v| el.opacity(v).mt(px((1.0 - v) * 18.0)),
            ))
            .into_any_element()
    }

    fn welcome(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w(px(400.0))
            .flex()
            .flex_col()
            .gap(px(22.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(logo(28.0))
                    .child(div().font_family(TITLE_FONT).text_size(px(22.0)).text_color(rgb(TEXT)).child("Twinhaus")),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .font_family(TITLE_FONT)
                            .text_size(px(56.0))
                            .line_height(px(58.0))
                            .text_color(rgb(TEXT))
                            .child("Your place,")
                            .child("in miniature."),
                    )
                    .child(div().text_size(px(T_MD + 1.5)).line_height(px(22.0)).text_color(rgb(MUTED)).child(
                        "Take a look around ours first. Then make your own from a few photos, a floor plan, or just by describing it.",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(18.0))
                    .child(button("explore-sample", "Look around", Variant::Primary).h(px(40.0)).px(px(22.0)).on_click(cx.listener(
                        |this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:14");
                            this.explore_demo(cx)
                        },
                    )))
                    .child(button("get-started", "Make my own", Variant::Secondary).h(px(40.0)).px(px(22.0)).on_click(cx.listener(
                        |this, _, _, cx| {
                            crate::kit_gate::record_intent("studio.rs:13");
                            {
                                this.studio.screen = Screen::Discover;
                                this.begin_discovery(cx);
                            }
                        },
                    ))),
            )
            .into_any_element()
    }

    fn discover(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let st = &self.studio;
        let column = |title: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .pt(px(16.0))
                .border_t_1()
                .border_color(rgb(LINE))
                .child(div().text_size(px(T_MD)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).child(title))
        };
        // ---- devices
        let mut devs = column("In your home");
        let mut shown: Vec<&FoundDevice> = st.devices.iter().collect();
        shown.sort_by_key(|d| matches!(d.kind, DeviceKind::Router | DeviceKind::Computer));
        for d in shown.iter().take(5) {
            let sub =
                [Some(d.kind.label().to_string()), d.vendor.clone(), d.model.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            devs = devs.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(T_SM)).text_color(rgb(TEXT)).truncate().child(d.name.clone()))
                            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).truncate().child(sub)),
                    )
                    .with_animation(
                        SharedString::from(format!("dev-{}", d.id)),
                        Animation::new(Duration::from_millis(280)),
                        move |el, v| el.opacity(v),
                    )
                    .into_any_element(),
            );
        }
        if shown.len() > 5 {
            devs = devs.child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(format!("and {} more", shown.len() - 5)));
        }
        if st.devices.is_empty() {
            devs = devs.child(body(if st.scanning {
                "Looking for lights, TVs and speakers. This takes a few seconds."
            } else {
                "Nothing yet. You can add things later from Controls."
            }));
        }
        if !self.light_names.is_empty() {
            devs = devs.child(
                div()
                    .pt(px(4.0))
                    .text_size(px(T_XS))
                    .text_color(rgb(OK))
                    .child(format!("Your Hue bridge is connected, with {} lights.", self.light_names.len())),
            );
        }
        // A Hue bridge on the LAN that isn't the paired one: offer pairing
        // explicitly (a configured bridge is never repointed silently).
        let paired_ip = self.cfg.bridge_ip.clone().unwrap_or_default();
        if let Some(bridge) =
            st.devices.iter().find(|d| d.kind == DeviceKind::HueBridge && d.ip.as_deref().is_some_and(|ip| !paired_ip.starts_with(ip)))
        {
            let ip = bridge.ip.clone().unwrap_or_default();
            let pairing = matches!(&self.net, crate::app::Net::Pairing(p) if *p == ip);
            devs = devs.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .mt(px(4.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(rgb(ACCENT_SOFT))
                    .child(div().flex_1().min_w(px(0.0)).text_size(px(T_SM)).line_height(px(17.0)).text_color(rgb(TEXT)).child(
                        if pairing {
                            "Now press the round button on top of the bridge.".to_string()
                        } else {
                            "There's a Hue bridge here. Connect it and the lamps in your room turn on the real ones.".to_string()
                        },
                    ))
                    .when(!pairing, |el| {
                        el.child(button("pair-found", "Connect", Variant::Primary).flex_none().on_click(cx.listener(
                            move |this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:15");
                                {
                                    this.start_pairing(ip.clone(), cx);
                                }
                            },
                        )))
                    }),
            );
        }

        // ---- AI
        let mut ai = column("Who does the building");
        match &st.ai {
            AiState::Discovering | AiState::Idle => {
                ai = ai.child(body("Checking whether Claude or ChatGPT is already set up on this PC."));
            }
            AiState::Failed(e) => {
                ai = ai.child(div().text_size(px(T_SM)).text_color(rgb(BAD)).child(e.clone()));
            }
            AiState::Ready => {}
        }
        for p in &st.providers {
            let chosen = st.chosen.as_ref().map(|c| &c.0) == Some(&p.connection_id);
            let pick = p.preferred_model().map(|m| (p.connection_id.clone(), m.id.clone()));
            let status = match (p.signed_in, &p.plan) {
                (true, Some(plan)) if p.subscription && !plan.to_lowercase().contains("subscription") => {
                    format!("{plan} plan")
                }
                (true, Some(plan)) => plan.clone(),
                (true, None) => "Signed in".into(),
                _ => "Not signed in".into(),
            };
            ai = ai.child(
                crate::ui::base_button(SharedString::from(format!("prov-{}", p.connection_id)))
                    .accessibility_label(format!("Choose {}", p.name))
                    .selected(chosen)
                    .aria_toggled(if chosen { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                    .justify_start()
                    .text_align(gpui::TextAlign::Left)
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(if chosen { rgb(ACCENT_SOFT) } else { rgb(CARD) })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(CARD_HI)))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .flex_none()
                            .rounded_full()
                            .border_2()
                            .border_color(if chosen { rgb(ACCENT) } else { rgb(LINE) })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(chosen, |el| el.child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(rgb(ACCENT)))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .child(
                                div().text_size(px(T_SM)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).truncate().child(format!(
                                    "{} · {}",
                                    p.name,
                                    p.preferred_model().map(|m| m.name.clone()).unwrap_or_default()
                                )),
                            )
                            .child(div().text_size(px(T_XS)).text_color(if p.signed_in { rgb(OK) } else { rgb(WARN) }).child(status)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("studio.rs:16");
                        {
                            this.studio.chosen = pick.clone();
                            cx.notify();
                        }
                    })),
            );
        }
        if st.ai == AiState::Ready && !st.providers.iter().any(|p| p.signed_in) {
            ai = ai.child(self.get_ai(cx));
        }
        if !st.others.is_empty() {
            ai = ai.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(format!("Also installed: {}", st.others.join(", "))));
        }
        ai = ai.child(
            div()
                .pt(px(2.0))
                .text_size(px(T_XS))
                .line_height(px(16.0))
                .text_color(rgb(DIM))
                .child("It works through your own account. It can change this home and your lights, and nothing else on your PC."),
        );

        let ready = !st.scanning && st.ai != AiState::Discovering;
        div()
            .w(px(480.0))
            .flex()
            .flex_col()
            .gap(px(22.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(div().font_family(TITLE_FONT).text_size(px(40.0)).text_color(rgb(TEXT)).child("Let's see what you've got"))
                    .child(div().text_size(px(T_MD + 1.0)).text_color(rgb(MUTED)).child(self.found_summary())),
            )
            .child(devs)
            .child(ai)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        button("disc-next", if ready { "Continue" } else { "Skip the wait" }, Variant::Primary)
                            .h(px(38.0))
                            .px(px(20.0))
                            .on_click(cx.listener(|this, _, window, cx| {
                                crate::kit_gate::record_intent("studio.rs:17");
                                {
                                    this.studio.screen = Screen::Create;
                                    if let Some(c) = &this.studio.composer {
                                        let fh = c.read(cx).focus_handle();
                                        fh.focus(window, cx);
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::ui::base_button("disc-back")
                            .accessibility_label("Back")
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .child("Back")
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:18");
                                {
                                    this.studio.screen = Screen::Welcome;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    /// No signed-in AI on this PC: sign in with ChatGPT (through Codex) or
    /// Claude, with exact steps when the app isn't installed yet.
    pub fn get_ai(&self, cx: &mut Context<Self>) -> AnyElement {
        let codex = self.studio.providers.iter().find(|p| p.provider.contains("codex") || p.name.to_lowercase().contains("codex"));
        let claude = self.studio.providers.iter().find(|p| p.provider.contains("claude") || p.name.to_lowercase().contains("claude"));
        let waiting = self.studio.signin_started.is_some_and(|t| t.elapsed() < Duration::from_secs(150));
        let option = |id: &'static str, title: &'static str, text: String, action: crate::ui::ShellButton| {
            div()
                .id(id)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .p(px(12.0))
                .rounded(px(10.0))
                .bg(rgb(CARD))
                .child(div().text_size(px(T_SM)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).child(title))
                .child(div().text_size(px(T_XS)).line_height(px(16.0)).text_color(rgb(MUTED)).child(text))
                .child(div().flex().gap(px(6.0)).child(action))
        };
        let chatgpt = match codex {
            Some(_) => option(
                "ai-chatgpt",
                "Sign in with ChatGPT",
                "We'll open the ChatGPT sign-in page. Come back here when you're done.".into(),
                button("ai-chatgpt-go", if waiting { "Waiting for sign-in" } else { "Sign in with ChatGPT" }, Variant::Primary).on_click(
                    cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("studio.rs:19");
                        this.sign_in_chatgpt(cx)
                    }),
                ),
            ),
            None => option(
                "ai-chatgpt",
                "Use ChatGPT",
                "This needs OpenAI's free Codex app. Copy the line below into a terminal to install it (you'll need Node.js).".into(),
                button("ai-chatgpt-copy", "Copy the install line", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("studio.rs:20");
                    {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string("npm install -g @openai/codex".into()));
                        this.toast(
                            "Copied. Paste it into a terminal, then come back and press Check again.",
                            crate::app::ToastKind::Ok,
                            cx,
                        );
                    }
                })),
            ),
        };
        let claude_opt = option(
            "ai-claude",
            if claude.is_some() { "Sign in to Claude" } else { "Use Claude" },
            if claude.is_some() {
                "Claude Code is here, just not signed in. Type claude in a terminal and it walks you through it.".into()
            } else {
                "This needs Claude Code. Copy the line below into a terminal to install it (you'll need Node.js), then type claude to sign in.".into()
            },
            button("ai-claude-copy", if claude.is_some() { "Copy it" } else { "Copy the install line" }, Variant::Secondary).on_click(
                cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("studio.rs:1001");
                    let installed =
                        this.studio.providers.iter().any(|p| p.provider.contains("claude") || p.name.to_lowercase().contains("claude"));
                    let cmd = if installed { "claude" } else { "npm install -g @anthropic-ai/claude-code" };
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd.into()));
                    this.toast("Copied. Paste it into a terminal, then come back and press Check again.", crate::app::ToastKind::Ok, cx);
                }),
            ),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child("You'll need one of these to build by asking."))
            .child(chatgpt)
            .child(claude_opt)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(button("ai-recheck", "Check again", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("studio.rs:21");
                        this.recheck_ai(cx)
                    })))
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child("Or skip this and place furniture yourself.")),
            )
            .into_any_element()
    }

    /// Looks for signed-in AI again (after an install or sign-in).
    pub fn recheck_ai(&mut self, cx: &mut Context<Self>) {
        self.studio.ai = AiState::Discovering;
        if crate::kit_gate::intercept_effect("ai:discover") {
            cx.notify();
            return;
        }
        if let Some(a) = &self.studio.agent {
            a.send(Cmd::Discover);
        }
        cx.notify();
    }

    /// Opens `codex login` in its own window (it opens the ChatGPT sign-in
    /// page), then checks for the signed-in plan every few seconds.
    pub fn sign_in_chatgpt(&mut self, cx: &mut Context<Self>) {
        if self.studio.signin_started.is_some_and(|t| t.elapsed() < Duration::from_secs(150)) {
            return;
        }
        if crate::kit_gate::intercept_effect("signin:chatgpt") {
            return;
        }
        #[cfg(target_os = "windows")]
        let spawned = {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            std::process::Command::new("cmd").args(["/C", "codex", "login"]).creation_flags(CREATE_NEW_CONSOLE).spawn()
        };
        #[cfg(not(target_os = "windows"))]
        let spawned = std::process::Command::new("codex").arg("login").spawn();
        match spawned {
            Ok(_) => {
                self.studio.signin_started = Some(Instant::now());
                cx.spawn(async move |this, cx| {
                    for _ in 0..30 {
                        cx.background_executor().timer(Duration::from_secs(5)).await;
                        let done = this
                            .update(cx, |app, cx| {
                                if app.studio.providers.iter().any(|p| p.signed_in) {
                                    app.studio.signin_started = None;
                                    return true;
                                }
                                app.recheck_ai(cx);
                                false
                            })
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(e) => self.toast(format!("Codex wouldn't open: {e}"), crate::app::ToastKind::Warn, cx),
        }
        cx.notify();
    }

    /// "We found 1 TV, a Hue bridge (5 lights)…", told *after* the scan.
    fn found_summary(&self) -> String {
        let st = &self.studio;
        if st.scanning && st.devices.is_empty() {
            return "Having a look around your network.".into();
        }
        let mut counts: Vec<(DeviceKind, usize)> = Vec::new();
        for d in st.devices.iter().filter(|d| !matches!(d.kind, DeviceKind::Router | DeviceKind::Computer)) {
            match counts.iter_mut().find(|(k, _)| *k == d.kind) {
                Some(c) => c.1 += 1,
                None => counts.push((d.kind, 1)),
            }
        }
        if counts.is_empty() {
            return if st.scanning {
                "Having a look around your network.".into()
            } else {
                "Not much on the network, and that's fine. You don't need any of it to start.".into()
            };
        }
        let parts: Vec<String> = counts
            .iter()
            .map(|(k, n)| {
                let label = k.label();
                let article = if label.starts_with(['A', 'E', 'I', 'O', 'U', 'a', 'e', 'i', 'o', 'u']) { "an" } else { "a" };
                let base = if *n == 1 { format!("{article} {label}") } else { format!("{n} {}", k.plural()) };
                if *k == DeviceKind::HueBridge && !self.light_names.is_empty() {
                    format!("{base} with {} lights", self.light_names.len())
                } else {
                    base
                }
            })
            .collect();
        format!("{} {}.", if st.scanning { "So far we've found" } else { "We found" }, join_and(&parts))
    }

    fn create(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let examples: [(&str, &str); 4] = [
            ("My actual room, from photos", "Build my room from these photos. Put my own devices where they really are."),
            ("A bedroom with a desk under the window", "A 12 by 14 ft bedroom. Queen bed with a brown throw, a nightstand and lamp on each side, a desk under the window and a big rug."),
            ("A studio apartment, kitchen along the back", "One open room, 20 by 16 ft: kitchen counter and fridge on the back wall, a sofa facing a 65 inch TV, a desk corner and a floor lamp."),
            ("A cabin with a sleeping loft", "A 20 by 14 ft cabin with 8 ft walls and a gable roof 13 ft at the ridge. A sleeping loft along the right wall, a sofa facing the window, and an LED strip."),
        ];
        let devices: Vec<String> = self
            .studio
            .devices
            .iter()
            .filter(|d| !matches!(d.kind, DeviceKind::Router | DeviceKind::Computer))
            .map(|d| d.name.clone())
            .collect();
        let monitors = self.live.monitors.len();
        div()
            .w(px(560.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(div().font_family(TITLE_FONT).text_size(px(44.0)).text_color(rgb(TEXT)).child("Tell us about the room"))
            .child(
                div()
                    .text_size(px(T_MD + 1.0))
                    .text_color(rgb(MUTED))
                    .child("Roughly how big it is, where the bed goes, what's on the walls. Photos help a lot."),
            )
            .child(self.composer_box(true, cx))
            .child(div().flex().flex_col().py(px(8.0)).children(examples.iter().enumerate().map(|(k, (label, prompt))| {
                let prompt = prompt.to_string();
                crate::ui::base_button(SharedString::from(format!("ex-{k}")))
                    .accessibility_label(label.to_string())
                    .justify_start()
                    .py(px(9.0))
                    .border_t_1()
                    .border_color(rgb(LINE_SOFT))
                    .text_size(px(T_SM))
                    .text_color(rgb(MUTED))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("studio.rs:22");
                        {
                            if let Some(c) = &this.studio.composer {
                                let p = prompt.clone();
                                c.update(cx, |c, cx| c.set_text(p, cx));
                            }
                            cx.notify();
                        }
                    }))
            })))
            .when(!devices.is_empty() || monitors > 0, |el| {
                let mut known = devices.clone();
                if monitors > 0 {
                    known.push(format!("your {monitors} {}", if monitors == 1 { "monitor" } else { "monitors" }));
                }
                el.child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(format!("It already knows about {}.", join_and(&known))))
            })
            .child(
                div()
                    .flex()
                    .gap(px(20.0))
                    .child(
                        crate::ui::base_button("import-plan")
                            .accessibility_label("I have a floor plan")
                            .text_size(px(T_SM))
                            .text_color(rgb(ACCENT))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(ACCENT_HI)))
                            .child("I have a floor plan")
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:23");
                                this.pick_plan(cx)
                            })),
                    )
                    .child(
                        crate::ui::base_button("skip-empty")
                            .accessibility_label("Start with an empty room")
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .child("Start with an empty room")
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:24");
                                {
                                    this.finish_onboarding(false, cx);
                                    this.studio.tab = crate::studio::Tab::Studio;
                                }
                            })),
                    )
                    .child(
                        crate::ui::base_button("skip-sample")
                            .accessibility_label("Look around the demo")
                            .text_size(px(T_SM))
                            .text_color(rgb(DIM))
                            .cursor_pointer()
                            .hover(|s| s.text_color(rgb(TEXT)))
                            .child("Look around the demo")
                            .on_click(cx.listener(|this, _, _, cx| {
                                crate::kit_gate::record_intent("studio.rs:25");
                                this.explore_demo(cx)
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// Minimal markdown cleanup for chat: drop emphasis markers and headings,
/// turn list dashes into bullets.
pub(crate) fn plain(text: &str) -> String {
    text.lines()
        .map(|l| {
            let t = l.replace("**", "").replace('`', "");
            let t = t.trim_start_matches('#').trim_start().to_string();
            match t.strip_prefix("- ") {
                Some(rest) => format!("•  {rest}"),
                None => t,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn join_and(parts: &[String]) -> String {
    match parts.len() {
        0 => String::new(),
        1 => parts[0].clone(),
        _ => format!("{} and {}", parts[..parts.len() - 1].join(", "), parts[parts.len() - 1]),
    }
}

/// "#ff8800" or a colour word -> (hue 0..1, saturation 0..1) for Hue.
fn color_to_hs(c: &str) -> Option<(f32, f32)> {
    let t = c.trim().trim_start_matches('#');
    let rgb: [f32; 3] = if t.len() == 6 && t.chars().all(|ch| ch.is_ascii_hexdigit()) {
        let v = u32::from_str_radix(t, 16).ok()?;
        [(v >> 16) & 255, (v >> 8) & 255, v & 255].map(|x| x as f32 / 255.0)
    } else {
        match c.trim().to_ascii_lowercase().as_str() {
            "red" => [1.0, 0.1, 0.05],
            "orange" | "amber" => [1.0, 0.5, 0.1],
            "yellow" => [1.0, 0.85, 0.2],
            "green" => [0.2, 0.9, 0.3],
            "teal" | "cyan" => [0.1, 0.9, 0.9],
            "blue" => [0.15, 0.3, 1.0],
            "purple" | "violet" => [0.6, 0.2, 1.0],
            "pink" | "magenta" => [1.0, 0.3, 0.7],
            _ => return None,
        }
    };
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    let d = max - min;
    let h = if d < 1e-5 {
        0.0
    } else if max == rgb[0] {
        ((rgb[1] - rgb[2]) / d).rem_euclid(6.0) / 6.0
    } else if max == rgb[1] {
        ((rgb[2] - rgb[0]) / d + 2.0) / 6.0
    } else {
        ((rgb[0] - rgb[1]) / d + 4.0) / 6.0
    };
    let s = if max < 1e-5 { 0.0 } else { d / max };
    Some((h, s))
}

/// Copies the builder skill to `~/.claude/skills/twinhaus/SKILL.md`.
fn install_skill() -> std::io::Result<PathBuf> {
    if crate::kit_gate::intercept_effect("install:skill") {
        return Ok(PathBuf::from("fixture-skill"));
    }
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).map(PathBuf::from).map_err(std::io::Error::other)?;
    let dir = home.join(".claude").join("skills").join("twinhaus");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("SKILL.md");
    std::fs::write(&path, agent::SKILL)?;
    Ok(path)
}

/// Keeps the newest message in view, unless the reader scrolled up.
pub(crate) fn follow(scroll: &ScrollHandle) {
    if near_bottom(scroll) {
        scroll.scroll_to_bottom();
    }
}

pub(crate) fn near_bottom(scroll: &ScrollHandle) -> bool {
    let max = scroll.max_offset().y;
    let at = -scroll.offset().y;
    max - at < px(160.0) || max <= px(0.0)
}
