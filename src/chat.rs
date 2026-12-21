//! The studio conversation: turns rendered as a live activity timeline
//! (thinking, reading, building with each change ticking in, writing), with
//! selectable messages, hover actions (copy, edit, retry), code blocks with a
//! copy button, drag-and-drop and pasted images, a status pill over the 3D
//! view, and a conversation that survives restarts.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    div, hsla, img, px, rgb, Animation, AnimationExt as _, AnyElement, Context, Entity, ExternalPaths, FontWeight, Hsla, SharedString,
};
use serde::{Deserialize, Serialize};

use crate::app::{ToastKind, Twinhaus};
use crate::studio::{ChatItem, Role};
use crate::text_input::{Pasted, TextInput};
use crate::ui::{self, *};

pub const MONO: &str = "Consolas";
/// Gap between changes ticking in (chat list and 3D view stay in step).
pub fn stagger_for(n: usize) -> f32 {
    if n <= 1 {
        0.0
    } else {
        (1.6 / n as f32).min(0.14)
    }
}

/// One tool call inside a turn.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Step {
    pub tool: String,
    pub done: bool,
    pub failed: bool,
    pub secs: f32,
    #[serde(skip)]
    pub started: Option<Instant>,
}

impl Step {
    pub fn label(&self) -> String {
        let (doing, done) = match self.tool.as_str() {
            "home_read" => ("Reading your home", "Read your home"),
            "home_apply" => ("Building", "Built"),
            "catalog" => ("Looking through the catalog", "Looked through the catalog"),
            "devices" => ("Checking your devices", "Checked your devices"),
            other => return if self.done { format!("Used {other}") } else { format!("Using {other}") },
        };
        if self.failed {
            format!("{done} (with a problem)")
        } else if self.done {
            done.to_string()
        } else {
            doing.to_string()
        }
    }
}

/// A selectable piece of a message: prose or a code block.
pub struct BlockView {
    pub code: Option<String>,
    pub text: String,
    pub view: Entity<TextInput>,
}

/// Splits a reply into prose and fenced code blocks.
pub fn parse_blocks(text: &str) -> Vec<(Option<String>, String)> {
    let mut out = Vec::new();
    let mut prose = String::new();
    let mut code: Option<(String, String)> = None;
    for line in text.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("```") {
            match code.take() {
                Some((lang, body)) => out.push((Some(lang), body.trim_end_matches('\n').to_string())),
                None => {
                    if !prose.trim().is_empty() {
                        out.push((None, crate::studio::plain(prose.trim())));
                    }
                    prose.clear();
                    code = Some((rest.trim().to_string(), String::new()));
                }
            }
            continue;
        }
        match &mut code {
            Some((_, body)) => {
                body.push_str(line);
                body.push('\n');
            }
            None => {
                prose.push_str(line);
                prose.push('\n');
            }
        }
    }
    // An unterminated fence while streaming still shows as code.
    if let Some((lang, body)) = code {
        out.push((Some(lang), body.trim_end_matches('\n').to_string()));
    }
    if !prose.trim().is_empty() {
        out.push((None, crate::studio::plain(prose.trim())));
    }
    out
}

/// What the conversation looks like on disk.
#[derive(Serialize, Deserialize, Default)]
struct SavedChat {
    items: Vec<ChatItem>,
    /// Stable OriginLM conversation id, so a restart seeds the same transcript.
    #[serde(default)]
    conversation: Option<String>,
}

fn chat_path() -> PathBuf {
    crate::app::data_dir().join("chat.json")
}

fn lerp(a: Hsla, b: Hsla, t: f32) -> Hsla {
    Hsla { h: a.h + (b.h - a.h) * t, s: a.s + (b.s - a.s) * t, l: a.l + (b.l - a.l) * t, a: a.a + (b.a - a.a) * t }
}

fn verb_glyph(line: &str) -> (&'static str, u32) {
    let t = line.trim_start();
    if t.starts_with("added") || t.starts_with("new room") {
        ("add", 0x86d3a0)
    } else if t.starts_with("moved") || t.starts_with("opened") {
        ("move", 0x9cc2ff)
    } else if t.starts_with("rotated") {
        ("turn", 0x9cc2ff)
    } else if t.starts_with("updated") || t.starts_with("renamed") {
        ("edit", 0xe9b35f)
    } else if t.starts_with("removed") || t.starts_with("template none") {
        ("remove", 0xe8826a)
    } else if t.starts_with("room") || t.starts_with("template") {
        ("room", 0xf3a35c)
    } else if t.starts_with("light") || t.starts_with("scene") {
        ("check", 0xffbd7f)
    } else {
        ("check", 0x7c7165)
    }
}

/// Op results in words: "added loft_strip (light.strip 3.5x0.15x0.15)"
/// reads "Added loft strip, an LED strip"; a room line reads
/// "Room 16 × 10 ft, 7 ft walls, arched to 10 ft".
pub fn humanize(line: &str) -> String {
    let t = line.trim();
    let cap = |s: String| {
        let mut c = s.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    };
    if let Some(rest) = t.strip_prefix("room ") {
        let mut words = rest.split_whitespace();
        let dims: Vec<&str> = words.next().unwrap_or("").split('x').collect();
        let mut out = match dims.as_slice() {
            [w, d, h] => format!("Room {w} × {d} ft, {h} ft walls"),
            _ => "Reshaped the room".to_string(),
        };
        let kv: Vec<(&str, &str)> = words.filter_map(|w| w.split_once('=')).collect();
        let get = |k: &str| kv.iter().find(|(a, _)| *a == k).map(|(_, v)| *v);
        if let (Some(roof), Some(peak)) = (get("roof"), get("peak")) {
            let shape = match roof {
                "arch" => "arched",
                "gable" => "peaked",
                "shed" => "sloped",
                other => other,
            };
            out.push_str(&format!(", {shape} to {peak} ft"));
        }
        if let Some(w) = get("walls") {
            out.push_str(&format!(", {w} walls"));
        }
        return out;
    }
    if let Some(rest) = t.strip_prefix("added ") {
        let id = rest.split(" (").next().unwrap_or(rest).replace('_', " ");
        let kind = rest.split(" (").nth(1).and_then(|k| k.split_whitespace().next()).unwrap_or("");
        let pretty = crate::prefabs::pretty(kind);
        let simple = pretty.to_lowercase();
        if kind.is_empty() || id.to_lowercase().contains(&simple) || simple.contains(&id.to_lowercase()) {
            return format!("Added {}", if id.len() > simple.len() { id } else { simple });
        }
        let pretty = if pretty.starts_with("LED") || pretty.starts_with("TV") || pretty.starts_with("PC") { pretty } else { simple };
        // "an LED strip", "a TV", "an armchair".
        let article = if pretty.starts_with(['a', 'e', 'i', 'o', 'u']) || pretty.starts_with("LED") { "an" } else { "a" };
        return format!("Added {id}, {article} {pretty}");
    }
    let t = t.split(" (").next().unwrap_or(t).replace('_', " ");
    cap(t)
}

impl Twinhaus {
    // ---- persistence ----------------------------------------------------------------

    pub fn load_chat(&mut self) {
        if let Some(saved) = std::fs::read_to_string(chat_path()).ok().and_then(|t| serde_json::from_str::<SavedChat>(&t).ok()) {
            self.studio.chat = saved.items;
            self.studio.conversation = saved.conversation;
            for i in &mut self.studio.chat {
                for s in &mut i.steps {
                    s.done = true;
                }
            }
        }
    }

    pub fn save_chat(&self) {
        let saved = SavedChat {
            items: self.studio.chat.iter().filter(|c| c.role != Role::Note || !c.text.starts_with("Connected to")).cloned().collect(),
            conversation: self.studio.conversation.clone(),
        };
        if let Ok(t) = serde_json::to_string(&saved) {
            let p = chat_path();
            let tmp = p.with_extension("tmp");
            if std::fs::write(&tmp, t).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }

    // ---- files in: drops and pastes ---------------------------------------------------

    /// Files dropped or pasted into the studio: photos become attachments.
    pub fn take_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut images = Vec::new();
        let mut plans = Vec::new();
        let mut other = 0;
        for p in paths {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            match ext.as_str() {
                "jpg" | "jpeg" | "png" | "webp" | "heic" | "bmp" | "gif" => images.push(p),
                _ if crate::plans::is_plan_ext(&ext) => plans.push(p),
                _ => other += 1,
            }
        }
        let before = self.studio.attachments.len();
        let room = 4usize.saturating_sub(before);
        let extra = images.len().saturating_sub(room);
        let images: Vec<PathBuf> = images.into_iter().map(|p| normalize_image(&p).unwrap_or(p)).collect();
        self.add_attachments(images);
        let added = self.studio.attachments.len() - before;
        if extra > 0 {
            self.toast(format!("Up to 4 photos per message. {extra} left out."), ToastKind::Warn, cx);
        }
        for p in plans {
            self.import_plan(p, cx);
        }
        if other > 0 {
            self.toast("Twinhaus takes photos and floor plans (DXF, SVG, IFC, RoomPlan JSON).", ToastKind::Info, cx);
        }
        if added > 0 {
            self.studio.tab = crate::studio::Tab::Studio;
        }
        cx.notify();
    }

    /// Images and files from Ctrl+V in the composer.
    pub fn take_pasted(&mut self, pasted: Vec<Pasted>, cx: &mut Context<Self>) {
        let dir = crate::app::data_dir().join("attachments");
        let _ = std::fs::create_dir_all(&dir);
        let mut paths = Vec::new();
        for p in pasted {
            match p {
                Pasted::Files(f) => paths.extend(f),
                Pasted::Image(ext, bytes) => {
                    let stamp = crate::house::now();
                    let n = paths.len();
                    // Anything the AI can't read directly becomes a PNG.
                    let path = if matches!(ext.as_str(), "png" | "jpg" | "webp") {
                        let p = dir.join(format!("paste-{stamp}-{n}.{ext}"));
                        std::fs::write(&p, &bytes).ok().map(|_| p)
                    } else {
                        let p = dir.join(format!("paste-{stamp}-{n}.png"));
                        image::load_from_memory(&bytes).ok().and_then(|i| i.save(&p).ok()).map(|_| p)
                    };
                    match path {
                        Some(p) => paths.push(p),
                        None => self.toast("Couldn't read that image", ToastKind::Warn, cx),
                    }
                }
            }
        }
        self.take_files(paths, cx);
    }

    // ---- actions --------------------------------------------------------------------

    pub fn copy_text(&mut self, id: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.studio.copied = Some((id, Instant::now()));
        cx.notify();
    }

    fn copied(&self, id: &str) -> bool {
        self.studio.copied.as_ref().is_some_and(|(c, t)| c == id && t.elapsed() < Duration::from_millis(1500))
    }

    /// Puts a sent message back in the composer.
    pub fn edit_message(&mut self, i: usize, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(item) = self.studio.chat.get(i) else { return };
        let text = item.text.clone();
        self.studio.attachments = item.images.iter().filter(|p| p.exists()).cloned().collect();
        if let Some(c) = &self.studio.composer {
            c.update(cx, |c, cx| c.set_text(text, cx));
            let fh = c.read(cx).focus_handle();
            fh.focus(window, cx);
        }
        cx.notify();
    }

    /// Runs the last prompt again (its earlier answer stays in History).
    pub fn retry_last(&mut self, cx: &mut Context<Self>) {
        if self.studio.busy {
            return;
        }
        let Some(u) = self.studio.chat.iter().rposition(|c| c.role == Role::User) else { return };
        let (text, images) = (self.studio.chat[u].text.clone(), self.studio.chat[u].images.clone());
        self.studio.chat.truncate(u + 1);
        self.studio.chat[u].reply_secs = None;
        self.studio.chat[u].reply_tokens = 0;
        self.studio.turn_started = Some(Instant::now());
        if self.studio.connected.is_some() {
            self.studio.chat[u].model = self.studio.connected.clone();
            self.resend(text, images, cx);
        }
        cx.notify();
    }

    // ---- views --------------------------------------------------------------------

    /// Keeps a selectable view per message block, in step with the text.
    pub fn sync_chat_views(&mut self, cx: &mut Context<Self>) {
        for item in &mut self.studio.chat {
            if !matches!(item.role, Role::User | Role::Assistant) || item.text.is_empty() {
                continue;
            }
            let blocks = if item.role == Role::User { vec![(None, item.text.clone())] } else { parse_blocks(&item.text) };
            item.views.truncate(blocks.len());
            for (k, (code, text)) in blocks.into_iter().enumerate() {
                if let Some(b) = item.views.get_mut(k) {
                    if b.text != text || b.code != code {
                        let t = text.clone();
                        b.view.update(cx, |v, cx| v.set_text(t, cx));
                        b.text = text;
                        b.code = code;
                    }
                    continue;
                }
                let size = if code.is_some() { 12.0 } else { 13.5 };
                let t = text.clone();
                let view = cx.new(|cx| {
                    let mut v = TextInput::new(cx);
                    v.set_read_only(true);
                    v.set_text_size(size);
                    v.set_text_color(rgb(TEXT).into());
                    v.set_text(t, cx);
                    v
                });
                item.views.push(BlockView { code, text, view });
            }
        }
    }

    /// The conversation, grouped into turns.
    pub fn chat_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.sync_chat_views(cx);
        let mut list = div().flex().flex_col().gap(px(18.0)).px(px(16.0)).py(px(16.0));
        let n = self.studio.chat.len();
        let mut i = 0;
        let last_user = self.studio.chat.iter().rposition(|c| c.role == Role::User);
        while i < n {
            if self.studio.chat[i].role == Role::User {
                list = list.child(self.user_message(i, cx));
                let start = i + 1;
                let mut end = start;
                while end < n && self.studio.chat[end].role != Role::User {
                    end += 1;
                }
                let live = Some(i) == last_user && (self.studio.busy || self.studio.connecting);
                if end > start || live {
                    list = list.child(self.turn(i, start..end, live, cx));
                }
                i = end;
            } else {
                // Items before any prompt (external agents, notes).
                let start = i;
                let mut end = i;
                while end < n && self.studio.chat[end].role != Role::User {
                    end += 1;
                }
                list = list.child(self.turn(usize::MAX, start..end, false, cx));
                i = end;
            }
        }
        list.into_any_element()
    }

    fn action(&self, id: String, label: &'static str, done_label: &'static str) -> gpui_kit::base::Button {
        let copied = self.copied(&id);
        crate::ui::base_button(SharedString::from(id))
            .accessibility_label(if copied { done_label } else { label })
            .line_height(gpui::phi())
            .hover(|s| s.bg(rgb(CARD_HI)).text_color(rgb(TEXT)))
            .px(px(7.0))
            .py(px(3.0))
            .rounded(px(6.0))
            .text_size(px(T_XS))
            .text_color(if copied { rgb(OK) } else { rgb(DIM) })
            .cursor_pointer()
            .child(div().text_size(px(T_XS)).child(if copied { done_label } else { label }))
    }

    fn hover_action(&self, id: String, label: &'static str, done_label: &'static str, group: SharedString) -> gpui_kit::base::Button {
        self.action(id, label, done_label)
            .opacity(0.0)
            .group_hover(group, |s| s.opacity(1.0))
            .focus_visible(|s| crate::ui::keyboard_focus(s.opacity(1.0).text_color(rgb(TEXT))))
    }

    fn user_message(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.studio.chat[i];
        let group: SharedString = format!("msg-{i}").into();
        let text = item.text.clone();
        let when = clock(item.at);
        div()
            .id(SharedString::from(format!("user-{i}")))
            .group(group.clone())
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.0))
            .when(!item.images.is_empty(), |el| {
                el.child(div().flex().gap(px(6.0)).children(item.images.iter().map(|p| {
                    div()
                        .w(px(76.0))
                        .h(px(56.0))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .child(img(p.clone()).size_full().object_fit(gpui::ObjectFit::Cover))
                })))
            })
            .when_some(item.views.first().map(|b| b.view.clone()), |el, view| {
                el.child(div().w_full().max_w(px(340.0)).px(px(13.0)).py(px(9.0)).rounded(px(14.0)).bg(rgb(CARD_HI)).child(view))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(T_XS))
                            .text_color(rgb(DIM))
                            .px(px(6.0))
                            .opacity(0.0)
                            .group_hover(group.clone(), |s| s.opacity(1.0))
                            .child(when),
                    )
                    .child(self.hover_action(format!("copy-u{i}"), "Copy", "Copied", group.clone()).on_click(cx.listener(
                        move |this, _, _, cx| {
                            crate::kit_gate::record_intent("chat.rs:1");
                            this.copy_text(format!("copy-u{i}"), text.clone(), cx)
                        },
                    )))
                    .child(self.hover_action(format!("edit-u{i}"), "Edit", "Edit", group.clone()).on_click(cx.listener(
                        move |this, _, window, cx| {
                            crate::kit_gate::record_intent("chat.rs:2");
                            this.edit_message(i, window, cx)
                        },
                    ))),
            )
            .into_any_element()
    }

    /// One reply: header, the timeline of steps and changes, the text.
    fn turn(&self, user: usize, range: std::ops::Range<usize>, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let st = &self.studio;
        let meta = st.chat.get(user);
        let model = meta.and_then(|m| m.model.clone()).or_else(|| st.connected.clone()).unwrap_or_else(|| "Your AI".into());
        let expanded = st.expanded.contains(&user) || live;
        let elapsed = if live { st.turn_started.map(|t| t.elapsed().as_secs_f32()) } else { meta.and_then(|m| m.reply_secs) };
        let steps: Vec<&Step> = st.chat[range.clone()].iter().flat_map(|c| c.steps.iter()).collect();
        let edits =
            st.chat[range.clone()].iter().filter(|c| c.role == Role::Edit).map(|c| c.lines.iter().filter(|l| l.0).count()).sum::<usize>();
        let group: SharedString = format!("turn-{user}-{}", range.start).into();

        // Header: who, what it's doing, how long.
        let status = if live { self.live_status().0 } else { String::new() };
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(agent_mark(live))
            .child(div().text_size(px(T_SM)).font_weight(FontWeight::MEDIUM).text_color(rgb(MUTED)).child(model))
            .when(live, |el| {
                el.child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(status).with_animation(
                    SharedString::from(format!("shimmer-{user}")),
                    Animation::new(Duration::from_millis(1800)).repeat(),
                    |el, v| {
                        let t = (v * std::f32::consts::TAU).sin() * 0.5 + 0.5;
                        el.text_color(lerp(rgb(DIM).into(), rgb(TEXT).into(), t))
                    },
                ))
            })
            .child(div().flex_1())
            .when_some(elapsed, |el, s| el.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(fmt_secs(s))));

        let mut body = div().flex().flex_col().gap(px(10.0)).pl(px(24.0));
        // Finished turns fold their tool steps into one line.
        if !expanded && !steps.is_empty() {
            let mut parts: Vec<String> = Vec::new();
            for s in &steps {
                let l = if s.tool == "home_apply" && edits > 0 {
                    format!("built {edits} {}", if edits == 1 { "change" } else { "changes" })
                } else {
                    s.label().to_lowercase()
                };
                if !parts.contains(&l) {
                    parts.push(l);
                }
            }
            let mut summary = crate::studio::join_and(&parts);
            if let Some(c) = summary.get_mut(0..1) {
                c.make_ascii_uppercase();
            }
            body = body.child(
                crate::ui::base_button(SharedString::from(format!("fold-{user}")))
                    .accessibility_label("Show steps")
                    .justify_start()
                    .line_height(gpui::phi())
                    .hover(|s| s.text_color(rgb(TEXT)))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(T_XS))
                    .text_color(rgb(DIM))
                    .cursor_pointer()
                    .child(div().text_size(px(T_XS)).child(summary))
                    .child(icon("right", 11.0, rgb(DIM)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("chat.rs:3");
                        {
                            this.focus_shell(window, cx);
                            this.studio.expanded.insert(user);
                            cx.notify();
                        }
                    })),
            );
        }
        for k in range.clone() {
            let item = &st.chat[k];
            match item.role {
                Role::Assistant => {
                    if expanded {
                        let has_edit = st.chat[range.clone()].iter().any(|c| c.role == Role::Edit);
                        for (j, s) in item.steps.iter().enumerate() {
                            if s.tool == "home_apply" && (has_edit || (s.done && !s.failed)) {
                                continue; // the change card says it better
                            }
                            body = body.child(step_row(k, j, s));
                        }
                    }
                    for (b, block) in item.views.iter().enumerate() {
                        body = body.child(self.block(k, b, block, cx));
                    }
                }
                Role::Edit => body = body.child(self.edit_node(k, cx)),
                Role::Note => body = body.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(item.text.clone())),
                Role::Error => {
                    body = body.child(
                        div()
                            .px(px(12.0))
                            .py(px(9.0))
                            .rounded(px(10.0))
                            .bg(rgb(0x2a1612))
                            .text_size(px(T_SM))
                            .line_height(px(18.0))
                            .text_color(rgb(0xffb4a2))
                            .child(item.text.clone()),
                    )
                }
                Role::User => {}
            }
        }
        if live && self.thinking() {
            body = body.child(thinking_row(user));
        }
        // Hover actions for a finished reply.
        let reply_text: String =
            st.chat[range.clone()].iter().filter(|c| c.role == Role::Assistant).map(|c| c.text.clone()).collect::<Vec<_>>().join("\n\n");
        let is_last = range.end == st.chat.len() && user != usize::MAX;
        let actions = (!live && !reply_text.trim().is_empty()).then(|| {
            let id = format!("copy-t{user}");
            let text = reply_text.clone();
            div()
                .flex()
                .gap(px(2.0))
                .pl(px(20.0))
                .child(self.hover_action(id.clone(), "Copy", "Copied", group.clone()).on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("chat.rs:4");
                    this.copy_text(id.clone(), text.clone(), cx)
                })))
                .when(is_last && st.connected.is_some(), |el| {
                    el.child(self.hover_action(format!("retry-{user}"), "Retry", "Retry", group.clone()).on_click(cx.listener(
                        |this, _, _, cx| {
                            crate::kit_gate::record_intent("chat.rs:5");
                            this.retry_last(cx)
                        },
                    )))
                })
                .when(expanded && !live && !steps.is_empty(), |el| {
                    el.child(self.hover_action(format!("fold-btn-{user}"), "Hide steps", "Hide steps", group.clone()).on_click(
                        cx.listener(move |this, _, window, cx| {
                            crate::kit_gate::record_intent("chat.rs:1001");
                            this.focus_shell(window, cx);
                            this.studio.expanded.remove(&user);
                            cx.notify();
                        }),
                    ))
                })
        });

        let suggest = is_last && !live && edits > 0 && !self.studio.busy;
        div()
            .id(SharedString::from(format!("turn-{user}-{}", range.start)))
            .group(group)
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.0))
            // The rail that ties a turn's steps together.
            .child(div().absolute().left(px(7.0)).top(px(22.0)).bottom(px(4.0)).w(px(1.0)).bg(rgb(LINE_SOFT)))
            .child(header)
            .child(body)
            .when_some(actions, |el, a| el.child(a))
            .when(suggest, |el| el.child(self.suggestions(cx)))
            .into_any_element()
    }

    /// Next steps after a build: prompts, plus one look you can try at once.
    fn suggestions(&self, cx: &mut Context<Self>) -> AnyElement {
        let has = |k: &str| self.layout.meta.entities.iter().any(|e| e.kind.starts_with(k));
        let mut prompts: Vec<&'static str> = Vec::new();
        prompts.push("Make it feel cozier");
        if has("bed") && !has("lamp.table") {
            prompts.push("Add bedside lamps");
        }
        if has("tv") {
            prompts.push("Set it up for movie night");
        }
        prompts.push("Is there a better layout?");
        prompts.truncate(2);
        let night = self.cfg.daylight != "night";
        let chip = |id: String, label: &'static str| {
            crate::ui::base_button(SharedString::from(id))
                .accessibility_label(label)
                .line_height(gpui::phi())
                .hover(|s| s.bg(rgb(CARD_HI)).text_color(rgb(TEXT)))
                .w_full()
                .justify_start()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .text_size(px(T_SM))
                .text_color(rgb(MUTED))
                .cursor_pointer()
                .child(div().text_size(px(T_SM)).child(label))
        };
        let mut row = div().flex().flex_col().pl(px(14.0));
        for (k, p) in prompts.into_iter().enumerate() {
            row = row.child(chip(format!("sugg-{k}"), p).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("chat.rs:6");
                {
                    if !this.studio.busy {
                        this.send_prompt(p.to_string(), Vec::new(), cx);
                    }
                }
            })));
        }
        row = row.child(chip("sugg-night".into(), if night { "See it at night" } else { "Back to the real time of day" }).on_click(
            cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("chat.rs:7");
                {
                    this.cfg.daylight = if night { "night".into() } else { "live".into() };
                    this.cfg.save();
                    cx.notify();
                }
            }),
        ));
        row.with_animation("sugg-in", Animation::new(Duration::from_millis(420)).with_easing(gpui::ease_out_quint()), |el, v| el.opacity(v))
            .into_any_element()
    }

    fn block(&self, k: usize, b: usize, block: &BlockView, cx: &mut Context<Self>) -> AnyElement {
        let Some(lang) = &block.code else {
            return div().child(block.view.clone()).into_any_element();
        };
        let id = format!("code-{k}-{b}");
        let text = block.text.clone();
        let group: SharedString = id.clone().into();
        div()
            .group(group.clone())
            .flex()
            .flex_col()
            .rounded(px(10.0))
            .bg(rgb(0x0f0e0d))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(10.0))
                    .py(px(5.0))
                    .bg(rgb(CARD))
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(if lang.is_empty() {
                        "text".to_string()
                    } else {
                        lang.clone()
                    }))
                    .child(self.action(id.clone(), "Copy", "Copied").on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("chat.rs:8");
                        this.copy_text(id.clone(), text.clone(), cx)
                    }))),
            )
            .child(div().px(px(12.0)).py(px(10.0)).font_family(MONO).child(block.view.clone()))
            .into_any_element()
    }

    /// A batch of changes, ticking in alongside the 3D view.
    fn edit_node(&self, k: usize, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.studio.chat[k];
        let ok = item.lines.iter().filter(|l| l.0).count();
        let total = item.lines.len();
        let stagger = item.stagger;
        let fresh = item.shown.is_some_and(|t| t.elapsed().as_secs_f32() < stagger * total as f32 + 0.6);
        let revealed = match item.shown {
            Some(t) if stagger > 0.0 => ((t.elapsed().as_secs_f32() / stagger) as usize + 1).min(total),
            _ => total,
        };
        let title = if item.undone {
            "Undone".to_string()
        } else if fresh && revealed < total {
            format!("Building · {revealed} of {total}")
        } else if ok == total {
            format!("Built {total} {}", if total == 1 { "change" } else { "changes" })
        } else {
            format!("Built {ok} of {total} changes")
        };
        let latest_edit = self.studio.chat.iter().rposition(|c| c.role == Role::Edit) == Some(k);
        let big = item.removed >= 3 || total >= 6;
        let undo_btn = item.undo_to.filter(|_| !item.undone).map(|to| {
            crate::ui::base_button(SharedString::from(format!("undo-{k}")))
                .h(px(24.0))
                .line_height(gpui::phi())
                .accessibility_label(if latest_edit { "Undo" } else { "Revert to before" })
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .text_size(px(T_XS))
                .cursor_pointer()
                .when(big, |el| el.bg(rgb(ACCENT_SOFT)).text_color(rgb(ACCENT)))
                .when(!big, |el| el.text_color(rgb(DIM)))
                .child(div().text_size(px(T_XS)).child(if latest_edit { "Undo" } else { "Revert to before" }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("chat.rs:9");
                    this.undo_edit(k, to, cx)
                }))
        });
        let redo_btn = item.redo_to.filter(|_| item.undone).map(|to| {
            crate::ui::base_button(SharedString::from(format!("redo-{k}")))
                .h(px(24.0))
                .line_height(gpui::phi())
                .accessibility_label("Redo")
                .px(px(9.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .text_size(px(T_XS))
                .text_color(rgb(DIM))
                .cursor_pointer()
                .child(div().text_size(px(T_XS)).child("Redo"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("chat.rs:10");
                    this.redo_edit(k, to, cx)
                }))
        });
        let nonce = item.at;
        let mut lines = div().flex().flex_col().gap(px(3.0));
        for (j, (good, text)) in item.lines.iter().enumerate().take(24) {
            let (glyph, color) = if *good { verb_glyph(text) } else { ("close", BAD) };
            let row =
                div().flex().items_center().gap(px(8.0)).child(icon(glyph, 14.0, rgb(color))).child(
                    div().text_size(px(T_SM)).text_color(if *good { rgb(MUTED) } else { rgb(BAD) }).truncate().child(humanize(text)),
                );
            if fresh {
                let delay = j as f32 * stagger;
                let dur = delay + 0.28;
                lines = lines.child(row.with_animation(
                    SharedString::from(format!("line-{k}-{j}-{nonce}")),
                    Animation::new(Duration::from_secs_f32(dur)).with_easing(gpui::ease_out_quint()),
                    move |el, v| {
                        let t = ((v * dur - delay) / 0.28).clamp(0.0, 1.0);
                        el.opacity(t).ml(px((1.0 - t) * 10.0))
                    },
                ));
            } else {
                lines = lines.child(row);
            }
        }
        if total > 24 {
            lines = lines.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(format!("and {} more", total - 24)));
        }
        div()
            .relative()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .rounded(px(12.0))
            .bg(rgb(CARD))
            .when(item.undone, |el| el.opacity(0.55))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(node(if item.undone {
                        Node::Idle
                    } else if fresh && revealed < total {
                        Node::Running
                    } else if item.removed >= 3 {
                        Node::Warn
                    } else {
                        Node::Done
                    }))
                    .child(div().flex_1().text_size(px(T_SM)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).child(title))
                    .when_some(undo_btn, |el, b| el.child(b))
                    .when_some(redo_btn, |el, b| el.child(b)),
            )
            .when(fresh && revealed < total, |el| {
                let frac = revealed as f32 / total.max(1) as f32;
                el.child(
                    div()
                        .h(px(2.0))
                        .rounded_full()
                        .bg(rgb(CARD_HI))
                        .child(div().h_full().rounded_full().bg(rgb(ACCENT)).w(gpui::relative(frac))),
                )
            })
            .when(item.removed >= 3 && !item.undone, |el| {
                el.child(div().text_size(px(T_XS)).text_color(rgb(WARN)).child(format!("Took {} pieces out of the room", item.removed)))
            })
            .child(lines)
            .into_any_element()
    }

    // ---- live status ----------------------------------------------------------------

    fn thinking(&self) -> bool {
        let st = &self.studio;
        if !st.busy {
            return st.connecting;
        }
        let running = st.chat.iter().rev().take_while(|c| c.role != Role::User).any(|c| c.steps.iter().any(|s| !s.done));
        let writing = st.last_text_at.is_some_and(|t| t.elapsed() < Duration::from_millis(900));
        !running && !writing && !self.building().is_some()
    }

    /// (revealed, total, current line) while a batch is still ticking in.
    fn building(&self) -> Option<(usize, usize, String)> {
        let item = self.studio.chat.iter().rev().find(|c| c.role == Role::Edit)?;
        let t = item.shown?.elapsed().as_secs_f32();
        let total = item.lines.len();
        if item.stagger <= 0.0 || t > item.stagger * total as f32 + 0.2 {
            return None;
        }
        let k = ((t / item.stagger) as usize).min(total.saturating_sub(1));
        Some((k + 1, total, humanize(&item.lines.get(k).map(|l| l.1.clone()).unwrap_or_default())))
    }

    /// What the agent is doing now, and progress 0..1 when it's building.
    pub fn live_status(&self) -> (String, Option<f32>) {
        let st = &self.studio;
        if st.connecting {
            return ("Connecting".into(), None);
        }
        if let Some((k, n, line)) = self.building() {
            return (format!("Building · {line}"), Some(k as f32 / n as f32));
        }
        if let Some(s) = st.chat.iter().rev().take_while(|c| c.role != Role::User).flat_map(|c| c.steps.iter()).find(|s| !s.done) {
            return (s.label(), None);
        }
        if st.last_text_at.is_some_and(|t| t.elapsed() < Duration::from_millis(900)) {
            return ("Writing".into(), None);
        }
        ("Thinking".into(), None)
    }

    /// Glass pill over the 3D view while the agent works.
    pub fn status_pill(&self) -> Option<AnyElement> {
        let st = &self.studio;
        let present = (st.busy || st.connecting || self.building().is_some()) && !st.onboarding();
        let f = self.motions.sample("status-pill", crate::motion::pop(present));
        if !f.is_mounted() {
            return None;
        }
        // While leaving, keep showing what it last said.
        let (text, progress) = if present { self.live_status() } else { ("Done".to_string(), None) };
        let secs = st
            .turn_started
            .map(|t| t.elapsed().as_secs_f32())
            .or(st.chat.iter().rev().find(|c| c.role == Role::User).and_then(|c| c.reply_secs))
            .unwrap_or(0.0);
        Some(
            div()
                .absolute()
                .top(px(74.0 + f.target().y_px()))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .opacity(f.target().alpha())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .min_w(px(260.0))
                        .px(px(16.0))
                        .py(px(9.0))
                        .rounded(px(14.0))
                        .bg(ui::glass(0.9))
                        .shadow(ui::soft_shadow())
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(agent_mark(true))
                                .child(div().flex_1().max_w(px(380.0)).truncate().text_size(px(T_SM)).text_color(rgb(TEXT)).child(text))
                                .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(fmt_secs(secs))),
                        )
                        .when_some(progress, |el, p| {
                            el.child(
                                div()
                                    .h(px(2.0))
                                    .rounded_full()
                                    .bg(rgb(CARD_HI))
                                    .child(div().h_full().rounded_full().bg(rgb(ACCENT)).w(gpui::relative(p))),
                            )
                        }),
                )
                .into_any_element(),
        )
    }

    /// Drop target over the whole studio panel.
    pub fn drop_layer(&self) -> AnyElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::hsla(0.07, 0.4, 0.06, 0.88))
            .border_2()
            .border_color(rgb(ACCENT))
            .rounded(px(12.0))
            .opacity(0.0)
            .group_drag_over::<ExternalPaths>("studio-drop", |s| s.opacity(1.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().font_family(TITLE_FONT).text_size(px(26.0)).text_color(rgb(TEXT)).child("Drop it here"))
                    .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child("Photos of your room, or a floor plan to import")),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Node {
    Running,
    Done,
    Warn,
    Idle,
}

fn node(kind: Node) -> AnyElement {
    let base = div().w(px(15.0)).h(px(15.0)).flex_none().rounded_full().flex().items_center().justify_center();
    match kind {
        Node::Running => base
            .border_2()
            .border_color(rgb(ACCENT))
            .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(rgb(ACCENT)))
            .with_animation("node-run", Animation::new(Duration::from_millis(1000)).repeat(), |el, v| {
                el.opacity(0.45 + 0.55 * (v * std::f32::consts::PI).sin())
            })
            .into_any_element(),
        Node::Done => base.bg(hsla(0.39, 0.35, 0.22, 1.0)).child(icon("check", 10.0, rgb(OK))).into_any_element(),
        Node::Warn => {
            base.bg(hsla(0.1, 0.5, 0.22, 1.0)).child(div().text_size(px(9.0)).text_color(rgb(WARN)).child("!")).into_any_element()
        }
        Node::Idle => base.bg(rgb(CARD_HI)).into_any_element(),
    }
}

fn step_row(k: usize, j: usize, s: &Step) -> AnyElement {
    let secs = s.started.map(|t| t.elapsed().as_secs_f32()).unwrap_or(s.secs);
    div()
        .id(SharedString::from(format!("step-{k}-{j}")))
        .flex()
        .items_center()
        .gap(px(8.0))
        .ml(px(-24.0))
        .child(node(if !s.done {
            Node::Running
        } else if s.failed {
            Node::Warn
        } else {
            Node::Done
        }))
        .child(div().text_size(px(T_SM)).text_color(if s.done { rgb(MUTED) } else { rgb(TEXT) }).child(s.label()))
        .when(!s.done && secs > 1.0, |el| el.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(fmt_secs(secs))))
        .with_animation(
            SharedString::from(format!("step-in-{k}-{j}")),
            Animation::new(Duration::from_millis(260)).with_easing(gpui::ease_out_quint()),
            |el, v| el.opacity(v),
        )
        .into_any_element()
}

fn thinking_row(user: usize) -> AnyElement {
    let dot = |k: usize| {
        div().w(px(5.0)).h(px(5.0)).rounded_full().bg(rgb(MUTED)).with_animation(
            SharedString::from(format!("think-{user}-{k}")),
            Animation::new(Duration::from_millis(1200)).repeat(),
            move |el, v| {
                let phase = (v - k as f32 * 0.18).rem_euclid(1.0);
                el.opacity(0.25 + 0.75 * (phase * std::f32::consts::PI).sin().max(0.0))
            },
        )
    };
    div().flex().items_center().gap(px(4.0)).h(px(18.0)).child(dot(0)).child(dot(1)).child(dot(2)).into_any_element()
}

/// The agent's mark: a small warm square that breathes while it works.
fn agent_mark(live: bool) -> AnyElement {
    let m = div().flex_none().child(crate::ui::logo(16.0));
    if live {
        m.with_animation("mark-breathe", Animation::new(Duration::from_millis(1600)).repeat(), |el, v| {
            let t = (v * std::f32::consts::TAU).sin() * 0.5 + 0.5;
            el.opacity(0.55 + 0.45 * t)
        })
        .into_any_element()
    } else {
        m.into_any_element()
    }
}

pub fn fmt_secs(s: f32) -> String {
    if s < 60.0 {
        format!("{:.0}s", s.max(0.0))
    } else {
        format!("{}m {:02}s", (s / 60.0) as u32, (s % 60.0) as u32)
    }
}

/// "14:32" in local-ish time for message hover stamps.
fn clock(at: u64) -> String {
    if at == 0 {
        return String::new();
    }
    crate::house::when(at, crate::house::now())
}

/// HEIC and friends stay as they are; BMP/GIF become PNG for the AI.
fn normalize_image(p: &std::path::Path) -> Option<PathBuf> {
    let ext = p.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(ext.as_str(), "bmp" | "gif") {
        return None;
    }
    let dir = crate::app::data_dir().join("attachments");
    let _ = std::fs::create_dir_all(&dir);
    let out = dir.join(format!("{}-{}.png", p.file_stem()?.to_str()?, crate::house::now()));
    image::open(p).ok()?.save(&out).ok()?;
    Some(out)
}
