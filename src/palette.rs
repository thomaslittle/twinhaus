//! Ctrl+K: one box for everything. Rooms, objects, scenes, daylight, views,
//! history, import and export; anything else you type goes to the AI.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, Context, Entity, KeyDownEvent, SharedString, Window};

use crate::app::Twinhaus;
use crate::ui::*;
use gpui::Focusable;
use gpui_kit::component::input::{Input, InputEvent, InputState};

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Demo,
    OpenRoom(usize),
    NewRoom,
    Preset(&'static str),
    Focus(usize),
    Scene(usize),
    Daylight(&'static str),
    Walls,
    Layout,
    ResetView,
    History,
    Rooms,
    HouseView,
    SaveVersion,
    Mirror(bool),
    ImportPlan,
    ExportHouse,
    ImportHouse,
    NewChat,
    Studio,
    Controls,
    Keys,
    Ask(String),
}

pub struct Palette {
    pub input: Entity<InputState>,
    pub index: usize,
}

#[derive(Clone)]
pub struct Item {
    pub label: String,
    pub hint: &'static str,
    pub action: Action,
}

/// Subsequence match score (higher is better); None if it doesn't match.
pub fn score(query: &str, label: &str) -> Option<i32> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some(0);
    }
    let l: Vec<char> = label.to_lowercase().chars().collect();
    // Initials first: "sv" is "Save this version" before it's "Show walls overview".
    let initials: Vec<char> = label.to_lowercase().split([' ', ':']).filter_map(|w| w.chars().next()).collect();
    let mut ii = 0;
    for c in &initials {
        if ii < q.len() && *c == q[ii] {
            ii += 1;
        }
    }
    if ii == q.len() && q.len() > 1 {
        return Some(200 + q.len() as i32 * 10 - l.len() as i32 / 4);
    }
    let mut qi = 0;
    let mut score = 0;
    let mut last: Option<usize> = None;
    for (i, c) in l.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            score += 10;
            if last == Some(i.wrapping_sub(1)) {
                score += 8; // consecutive
            }
            if i == 0 || l[i - 1] == ' ' || l[i - 1] == ':' {
                score += 12; // word start
            }
            last = Some(i);
            qi += 1;
        }
    }
    (qi == q.len()).then_some(score - l.len() as i32 / 4)
}

impl Twinhaus {
    pub fn palette_items(&self) -> Vec<Item> {
        let mut v = Vec::new();
        let it = |label: String, hint: &'static str, action: Action| Item { label, hint, action };
        for (i, r) in self.house.rooms.iter().enumerate() {
            if i != self.house.active {
                v.push(it(format!("Open room: {}", r.name), "Room", Action::OpenRoom(i)));
            }
        }
        v.push(it("New room".into(), "Room", Action::NewRoom));
        v.push(it("Open the demo home".into(), "Home", Action::Demo));
        for (key, label) in crate::presets::PRESETS {
            v.push(it(format!("New furnished room: {label}"), "Room", Action::Preset(key)));
        }
        v.push(it("Rooms".into(), "Sheet", Action::Rooms));
        v.push(it(
            if self.house_view.is_some() { "Back to the room".into() } else { "See the whole house".into() },
            "V",
            Action::HouseView,
        ));
        v.push(it("History".into(), "H", Action::History));
        v.push(it("Save this version".into(), "History", Action::SaveVersion));
        v.push(it(if self.cutaway { "Show walls".into() } else { "Cutaway".into() }, "W", Action::Walls));
        v.push(it("Layout mode".into(), "L", Action::Layout));
        v.push(it("Reset view".into(), "R", Action::ResetView));
        for (i, s) in crate::app::SCENES.iter().enumerate() {
            v.push(it(format!("Scene: {}", s.label), "Hue", Action::Scene(i)));
        }
        for (key, label) in
            [("live", "Daylight: live"), ("day", "Daylight: day"), ("evening", "Daylight: golden hour"), ("night", "Daylight: night")]
        {
            v.push(it(label.into(), "Sun", Action::Daylight(key)));
        }
        v.push(it(
            if self.cfg.mirror_screens { "Stop mirroring my screens".into() } else { "Mirror my screens".into() },
            "Live",
            Action::Mirror(!self.cfg.mirror_screens),
        ));
        v.push(it("Import a floor plan".into(), "File", Action::ImportPlan));
        v.push(it("Export this house".into(), "File", Action::ExportHouse));
        v.push(it("Import a house".into(), "File", Action::ImportHouse));
        v.push(it("New chat".into(), "Studio", Action::NewChat));
        v.push(it("Open the studio".into(), "Panel", Action::Studio));
        v.push(it("Open controls".into(), "Panel", Action::Controls));
        v.push(it("Keyboard shortcuts".into(), "?", Action::Keys));
        for i in 0..self.layout.len() {
            v.push(it(format!("Go to {}", self.label(i)), "Object", Action::Focus(i)));
        }
        v
    }

    /// Items matching the query, best first; free text can always be asked.
    pub fn palette_results(&self, query: &str) -> Vec<Item> {
        let mut scored: Vec<(i32, Item)> =
            self.palette_items().into_iter().filter_map(|i| score(query, &i.label).map(|s| (s, i))).collect();
        scored.sort_by_key(|s| std::cmp::Reverse(s.0));
        let mut out: Vec<Item> = scored.into_iter().map(|(_, i)| i).take(40).collect();
        let q = query.trim();
        if q.len() > 2 {
            let ask = Item { label: format!("Ask the AI: {q}"), hint: "Enter", action: Action::Ask(q.to_string()) };
            if out.is_empty() || q.split_whitespace().count() > 2 {
                out.insert(0, ask);
            } else {
                out.push(ask);
            }
        }
        out
    }

    pub fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to a room or object, change the light, or ask the AI"));
        cx.subscribe_in(&input, window, |app, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => app.run_palette(window, cx),
            InputEvent::Change => {
                if let Some(p) = &mut app.palette {
                    p.index = 0;
                }
                cx.notify();
            }
            _ => {}
        })
        .detach();
        let fh = input.focus_handle(cx);
        fh.focus(window, cx);
        self.motions.reset("palette");
        self.palette = Some(Palette { input, index: 0 });
        cx.notify();
    }

    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette = None;
        self.focus_shell(window, cx);
        cx.notify();
    }

    fn palette_query(&self, cx: &Context<Self>) -> String {
        self.palette.as_ref().map(|p| p.input.read(cx).value().to_string()).unwrap_or_default()
    }

    pub fn run_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.palette_query(cx);
        let results = self.palette_results(&q);
        let i = self.palette.as_ref().map(|p| p.index).unwrap_or(0);
        self.close_palette(window, cx);
        if let Some(item) = results.get(i).or(results.first()).cloned() {
            self.run_palette_action(item.action, cx);
        }
        cx.notify();
    }

    pub fn run_palette_action(&mut self, action: Action, cx: &mut Context<Self>) {
        use crate::house_ui::Sheet;
        match action {
            Action::OpenRoom(i) => self.switch_room(i, cx),
            Action::Preset(k) => {
                self.add_preset_room(k, cx);
            }
            Action::Demo => self.open_demo(cx),
            Action::NewRoom => {
                self.add_room(None, cx);
                self.house_ui.sheet = Sheet::Rooms;
            }
            Action::Focus(i) => {
                self.select(Some(i), cx);
                self.focus_on(i, cx);
                self.studio.tab = crate::studio::Tab::Controls;
            }
            Action::Scene(i) => self.apply_scene(i, cx),
            Action::Daylight(k) => {
                self.cfg.daylight = k.into();
                self.cfg.save();
            }
            Action::Walls => self.cutaway = !self.cutaway,
            Action::Layout => self.layout_mode = !self.layout_mode,
            Action::ResetView => self.reset_view(cx),
            Action::History => self.house_ui.sheet = Sheet::History,
            Action::Rooms => self.house_ui.sheet = Sheet::Rooms,
            Action::HouseView => self.toggle_house_view(cx),
            Action::SaveVersion => {
                let label = format!("Saved {}", crate::daylight::clock_label());
                self.save_version(&label, cx);
            }
            Action::Mirror(on) => self.set_mirroring(on, cx),
            Action::ImportPlan => self.pick_plan(cx),
            Action::ExportHouse => self.export_house(cx),
            Action::ImportHouse => self.import_house(cx),
            Action::NewChat => self.new_chat(cx),
            Action::Studio => self.studio.tab = crate::studio::Tab::Studio,
            Action::Controls => self.studio.tab = crate::studio::Tab::Controls,
            Action::Keys => self.help_open = true,
            Action::Ask(q) => {
                self.studio.tab = crate::studio::Tab::Studio;
                if !self.studio.busy {
                    self.send_prompt(q, Vec::new(), cx);
                }
            }
        }
        cx.notify();
    }

    fn palette_key(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let n = self.palette_results(&self.palette_query(cx)).len().max(1);
        let Some(p) = &mut self.palette else { return };
        match ev.keystroke.key.as_str() {
            "down" => p.index = (p.index + 1) % n,
            "up" => p.index = (p.index + n - 1) % n,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn palette_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette.as_ref()?;
        let input = p.input.clone();
        let index = p.index;
        let q = self.palette_query(cx);
        let results = self.palette_results(&q);
        let mut list = div().flex().flex_col().gap(px(1.0));
        let start = index.saturating_sub(7);
        for (k, item) in results.iter().enumerate().skip(start).take(9) {
            let active = k == index;
            let action = item.action.clone();
            list = list.child(
                crate::ui::base_button(SharedString::from(format!("pal-{k}")))
                    .accessibility_label(item.label.clone())
                    .selected(active)
                    .aria_selected(active)
                    .min_h(px(37.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(9.0))
                    .when(active, |el| el.bg(rgb(CARD_HI)))
                    .hover(|s| s.bg(rgb(CARD_HI)))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .truncate()
                            .text_size(px(T_MD))
                            .text_color(if active { rgb(TEXT) } else { rgb(MUTED) })
                            .child(item.label.clone()),
                    )
                    .child(div().flex_none().text_size(px(T_XS)).text_color(rgb(DIM)).child(item.hint))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("palette.rs:1");
                        {
                            this.close_palette(window, cx);
                            this.run_palette_action(action.clone(), cx);
                        }
                    })),
            );
        }
        if results.is_empty() {
            list = list.child(
                div().px(px(12.0)).py(px(10.0)).text_size(px(T_SM)).text_color(rgb(DIM)).child("Type a few more letters to ask the AI."),
            );
        }
        let content = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(gpui::hsla(0.07, 0.2, 0.02, 0.45))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(110.0))
            .id("palette-backdrop")
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
            .child(
                div()
                    .id("palette")
                    .opacity(self.motions.sample("palette", crate::motion::pop(true)).target().alpha())
                    .mt(px(self.motions.sample("palette", crate::motion::pop(true)).target().y_px()))
                    .w(px(560.0))
                    .max_h(px(460.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .p(px(10.0))
                    .rounded(px(16.0))
                    .bg(glass(0.98))
                    .shadow(soft_shadow())
                    .capture_key_down(cx.listener(Self::palette_key))
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div().px(px(10.0)).pt(px(8.0)).pb(px(7.0)).child(
                            Input::new(&input)
                                .aria_label("Command palette")
                                .appearance(false)
                                .bordered(false)
                                .px(px(0.0))
                                .py(px(0.0))
                                .text_size(px(15.0))
                                .line_height(gpui::relative(1.5)),
                        ),
                    )
                    .child(div().h(px(1.0)).bg(rgb(LINE_SOFT)))
                    .child(list)
                    .child(
                        div()
                            .px(px(10.0))
                            .pt(px(2.0))
                            .text_size(px(T_XS))
                            .text_color(rgb(DIM))
                            .child("Up and down to move · Enter to run · Esc to close"),
                    ),
            )
            .into_any_element();
        Some(
            gpui_kit::base::Dialog::new(cx)
                // Match the shell palette layer above viewport chrome (priority60).
                .layer(50, true)
                .close_on_backdrop_press(false)
                .on_close(cx.listener(|this, _, window, cx| this.close_palette(window, cx)))
                .popup(content)
                .into_any_element(),
        )
    }
}
