//! The control panel docked on the right: the house overview and a detail
//! panel for every kind of thing in the room.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{div, hsla, px, rgb, Animation, AnimationExt as _, AnyElement, Context, FontWeight, Hsla, SharedString};
use gpui_kit::base::TestSupportExt as _;

use crate::app::{light_color, Kind, Net, ToastKind, Twinhaus, SCENES};
use crate::devices::{self, SystemAction, TvBackend};
use crate::scene_meta::Mount;
use crate::ui::{self, *};

const PAD: f32 = 18.0;

const SWATCHES: [(f32, f32); 8] =
    [(0.09, 0.55), (0.13, 0.85), (0.02, 0.80), (0.33, 0.70), (0.53, 0.75), (0.62, 0.85), (0.78, 0.70), (0.92, 0.55)];

impl Twinhaus {
    pub fn panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let content = match self.selected {
            Some(idx) => self.device_panel(idx, cx),
            None => self.overview(cx),
        };
        let key = self.selected.map(|i| i as i64).unwrap_or(-1);
        let header = match self.selected {
            Some(i) => div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(button("back", "Back to room", Variant::Ghost).on_click(cx.listener(|this, _, window, cx| {
                    crate::kit_gate::record_intent("panels.rs:1");
                    {
                        this.focus_shell(window, cx);
                        this.select(None, cx);
                    }
                })))
                .child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(kind_label(self.kind(i))))
                .into_any_element(),
            None => div()
                .flex()
                .flex_col()
                .child(div().font_family(ui::TITLE_FONT).text_size(px(24.0)).text_color(rgb(TEXT)).truncate().child(self.home.name.clone()))
                .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(self.summary()))
                .into_any_element(),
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
                div()
                    .h(px(64.0))
                    .flex_none()
                    .px(px(PAD))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(LINE_SOFT))
                    .child(header)
                    .child(self.undo_buttons(cx)),
            )
            .child(ui::scroll_area(
                "controls-scroll-kit",
                &self.panel_scroll,
                div()
                    .id("panel-scroll")
                    .role(gpui::Role::ScrollView)
                    .aria_label("Controls")
                    .test_support()
                    .track_scroll(&self.panel_scroll)
                    .flex_1()
                    .overflow_y_scroll()
                    .px(px(PAD))
                    .py(px(16.0))
                    .child(div().child(content).with_animation(
                        SharedString::from(format!("panel-{key}")),
                        Animation::new(Duration::from_millis(160)).with_easing(gpui::ease_out_quint()),
                        |el, v| el.opacity(0.35 + 0.65 * v),
                    )),
            ))
            .when(std::env::var_os("TWINHAUS_STATS").is_some_and(|v| !v.is_empty()), |el| el.child(self.footer()))
            .into_any_element()
    }

    fn summary(&self) -> String {
        let on = self.light_devs.iter().filter(|d| self.light_on(d.entity)).count();
        format!("{on} of {} lights on · TV {}", self.light_devs.len(), if self.cfg.tv_on { "on" } else { "off" })
    }

    fn undo_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let small = |id: &'static str, enabled: bool| {
            let color = if enabled { rgb(MUTED) } else { rgb(0x4a433c) };
            crate::ui::base_button(id)
                .accessibility_label(if id == "redo" { "Redo" } else { "Undo" })
                .disabled(!enabled)
                .h(px(26.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(7.0))
                .hover(|s| s.bg(rgb(CARD_HI)))
                .child(icon(id, 15.0, color))
        };
        div()
            .flex()
            .gap(px(2.0))
            .child(small("undo", self.layout.can_undo()).on_click(cx.listener(|this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:2");
                this.undo(cx)
            })))
            .child(small("redo", self.layout.can_redo()).on_click(cx.listener(|this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:3");
                this.redo(cx)
            })))
            .into_any_element()
    }

    // ---- overview ---------------------------------------------------------------

    fn overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        // Pairing and faults come first; otherwise connections wait below the room.
        let urgent = matches!(self.net, Net::Found(_) | Net::Pairing(_) | Net::Error(_));
        div()
            .flex()
            .flex_col()
            .gap(px(18.0))
            .when(urgent, |el| el.child(self.bridge_card(cx)))
            .child(self.master_card(cx))
            .child(self.scenes(cx))
            .child(self.daylight_row(cx))
            .child(self.lights_list(cx))
            .child(self.devices_list(cx))
            .when(!urgent, |el| el.child(self.bridge_card(cx)))
            .child(self.ha_card(cx))
            .when(self.voice_available(), |el| el.child(self.voice_card(cx)))
            .child(self.furniture_list(cx))
            .into_any_element()
    }

    /// Sun and sky: follow the real clock, or pin a look.
    fn daylight_row(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::daylight::Mode;
        let current = Mode::parse(&self.cfg.daylight);
        let mut chips = div().flex().gap(px(6.0)).flex_wrap();
        for mode in [Mode::Live, Mode::Day, Mode::Evening, Mode::Night] {
            let active = mode == current;
            let label = if mode == Mode::Live { format!("Live · {}", crate::daylight::clock_label()) } else { mode.label().to_string() };
            chips = chips.child(
                crate::ui::base_button(SharedString::from(format!("daylight-{}", mode.key())))
                    .accessibility_label(label.clone())
                    .selected(active)
                    .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                    .h(px(31.0))
                    .line_height(gpui::phi())
                    .px(px(11.0))
                    .py(px(6.0))
                    .rounded_full()
                    .bg(if active { rgb(ACCENT_SOFT) } else { rgb(CARD) })
                    .text_size(px(T_SM))
                    .text_color(if active { rgb(ACCENT_HI) } else { rgb(MUTED) })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(CARD_HI)))
                    .child(div().text_size(px(T_SM)).child(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("panels.rs:4");
                        {
                            this.cfg.daylight = mode.key().into();
                            this.cfg.save();
                            cx.notify();
                        }
                    })),
            );
        }
        section("DAYLIGHT").child(chips).into_any_element()
    }

    fn bridge_card(&self, cx: &mut Context<Self>) -> AnyElement {
        type Act = Box<dyn Fn(&mut Twinhaus, &mut Context<Twinhaus>)>;
        let (title, detail, color, action): (String, String, u32, Option<(&'static str, Act)>) = match &self.net {
            Net::Linked => (
                self.bridge.as_ref().map(|b| format!("Bridge {}", b.ip)).unwrap_or_else(|| "Bridge linked".into()),
                "On your own network, with no cloud.".into(),
                OK,
                None,
            ),
            Net::Searching => ("Searching the network…".into(), "Looking for a Hue bridge. This takes a few seconds.".into(), WARN, None),
            Net::Found(ip) => (
                format!("Found a bridge at {ip}"),
                "Press the round link button on the bridge, then pair.".into(),
                WARN,
                Some((
                    "Pair bridge",
                    Box::new(|this: &mut Twinhaus, cx: &mut Context<Twinhaus>| {
                        if let Net::Found(ip) = this.net.clone() {
                            this.start_pairing(ip, cx);
                        }
                    }) as Act,
                )),
            ),
            Net::Pairing(ip) => (format!("Pairing with {ip}…"), "Press the round link button on the bridge (75 s).".into(), WARN, None),
            Net::NotFound => (
                "No Hue bridge".into(),
                "Have one? Check that it is on and on this network.".into(),
                DIM,
                Some(("Search again", Box::new(|this: &mut Twinhaus, cx: &mut Context<Twinhaus>| this.start_discovery(cx)) as Act)),
            ),
            Net::Error(e) => (
                "Bridge problem".into(),
                e.clone(),
                BAD,
                Some(match self.last_ip.clone() {
                    Some(ip) => (
                        "Pair again",
                        Box::new(move |this: &mut Twinhaus, cx: &mut Context<Twinhaus>| this.start_pairing(ip.clone(), cx)) as Act,
                    ),
                    None => ("Search again", Box::new(|this: &mut Twinhaus, cx: &mut Context<Twinhaus>| this.start_discovery(cx)) as Act),
                }),
            ),
            Net::Idle => (
                "Not connected".into(),
                "Find your Hue bridge to control the lights.".into(),
                DIM,
                Some(("Find bridge", Box::new(|this: &mut Twinhaus, cx: &mut Context<Twinhaus>| this.start_discovery(cx)) as Act)),
            ),
        };
        let busy = matches!(self.net, Net::Searching | Net::Pairing(_));
        let mut status_dot = dot(rgb(color).into(), 8.0).into_any_element();
        if busy {
            status_dot = dot(rgb(color).into(), 8.0)
                .with_animation("bridge-pulse", Animation::new(Duration::from_millis(1100)).repeat(), |el, v| {
                    el.opacity(0.35 + 0.65 * (v * std::f32::consts::PI).sin())
                })
                .into_any_element();
        }
        let mut c = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(status_dot)
                    .child(div().flex_1().text_size(px(T_MD)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).child(title)),
            )
            .child(body(detail));
        if let Some((text, f)) = action {
            let f = std::rc::Rc::new(f);
            c = c.child(button("bridge-action", text, Variant::Primary).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:5");
                f(this, cx)
            })));
        }
        c.into_any_element()
    }

    fn master_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let linked = self.light_devs.iter().filter(|d| d.hue_id.is_some()).count();
        let any_on = self.light_devs.iter().any(|d| self.light_on(d.entity));
        let vals: Vec<f32> =
            self.light_devs.iter().filter_map(|d| self.state_of(d.entity)).filter(|s| s.on).map(|s| s.bri as f32 / 254.0).collect();
        let avg = if vals.is_empty() { 0.0 } else { vals.iter().sum::<f32>() / vals.len() as f32 };
        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(px(T_MD)).font_weight(FontWeight::MEDIUM).text_color(rgb(TEXT)).child("All lights"))
                            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(match linked {
                                0 => "Only in this 3D room. No real lights are linked".to_string(),
                                1 => "1 real light linked".to_string(),
                                n => format!("{n} real lights linked"),
                            })),
                    )
                    .child(toggle("master-power", any_on).on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("panels.rs:6");
                        this.all_on(!any_on, cx)
                    }))),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(label("BRIGHTNESS"))
                    .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(format!("{:.0}%", avg * 100.0))),
            )
            .child(self.slider("master-bri", avg, hsla(0.08, 0.75, 0.62, 1.0), None, |this, v, cx| this.all_brightness(v, cx), cx))
            .into_any_element()
    }

    fn scenes(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = div().flex().flex_wrap().gap(px(6.0));
        for (i, scene) in SCENES.iter().enumerate() {
            let active = self.active_scene == Some(i);
            let (h, s, l) = scene.swatch;
            let swatch: Hsla = hsla(h, s, l, 1.0);
            let mut chip = ui::base_button(scene.key)
                // Keep keyboard ownership independent of paint animations.
                .track_focus(&self.scene_focus[i])
                .accessibility_label(scene.label)
                .selected(active)
                .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                .flex()
                .items_center()
                .gap(px(7.0))
                .h(px(32.0))
                .px(px(11.0))
                .rounded(px(9.0))
                .bg(if active { rgb(ACCENT_SOFT) } else { rgb(CARD) })
                .border_1()
                .border_color(if active { rgb(ACCENT) } else { rgb(LINE_SOFT) })
                .cursor_pointer()
                .hover(|st| st.bg(rgb(CARD_HI)).border_color(rgb(LINE)))
                .active(|st| st.opacity(0.8))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:7");
                    this.apply_scene(i, cx)
                }))
                .child(dot(swatch, 9.0).when(scene.key == "party", |el| {
                    el.bg(gpui::linear_gradient(
                        90.0,
                        gpui::linear_color_stop(hsla(0.85, 0.8, 0.6, 1.0), 0.0),
                        gpui::linear_color_stop(hsla(0.5, 0.8, 0.6, 1.0), 1.0),
                    ))
                }))
                .child(div().text_size(px(T_SM)).text_color(if active { rgb(ACCENT_HI) } else { rgb(MUTED) }).child(scene.label));
            let fresh = active && self.scene_changed.elapsed() < Duration::from_millis(900);
            if fresh {
                // Adding/removing an animation ancestor drops held-pointer state.
                // Animate the same opacity curve on the stable Kit button instead.
                let phase = (self.scene_changed.elapsed().as_secs_f32() / 0.7).min(1.0);
                chip = chip.opacity(0.55 + 0.45 * gpui::ease_out_quint()(phase));
            }
            grid = grid.child(chip);
        }
        section("SCENES").child(grid).into_any_element()
    }

    fn lights_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(6.0));
        for dev in &self.light_devs {
            let i = dev.entity;
            let st = self.state_of(i).cloned();
            let on = st.as_ref().is_some_and(|s| s.on && s.reachable);
            let c = self.device_color(i);
            let detail = match &st {
                Some(s) if s.on && s.reachable => {
                    let pct = (s.bri as f32 / 254.0 * 100.0) as i32;
                    if s.mode == "ct" {
                        format!("{pct}%, {}", white_name(s.ct))
                    } else {
                        format!("{pct}% · colour")
                    }
                }
                Some(s) if !s.reachable => "unreachable".into(),
                Some(_) => "off".into(),
                None => "not linked".into(),
            };
            list = list.child(
                row(SharedString::from(format!("light-{i}")), self.selected == Some(i))
                    .accessibility_label(format!("Select {}", self.label(i)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("panels.rs:8");
                        {
                            this.focus_shell(window, cx);
                            this.select(Some(i), cx);
                        }
                    }))
                    .child(
                        dot(if on { hsla(c.h, c.s.min(0.95), 0.62, 1.0) } else { hsla(0.0, 0.0, 0.28, 1.0) }, 10.0)
                            .when(on, |el| el.shadow(ui::glow(hsla(c.h, c.s, 0.55, 0.6)))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(value(self.label(i)))
                            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(detail)),
                    )
                    .when(st.is_some(), |el| {
                        el.child(
                            toggle(SharedString::from(format!("light-toggle-{i}")), on)
                                .accessibility_label(format!("Power {}", self.label(i)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    crate::kit_gate::record_intent("panels.rs:9");
                                    {
                                        cx.stop_propagation();
                                        this.set_power(i, !on, cx);
                                    }
                                })),
                        )
                    }),
            );
        }
        section("LIGHTS").child(list).into_any_element()
    }

    fn devices_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut list = div().flex().flex_col().gap(px(6.0));
        let mut seen = Vec::new();
        for i in 0..self.layout.len() {
            let kind = self.kind(i);
            if !matches!(kind, Kind::Tv | Kind::Pc | Kind::Monitors | Kind::Hub) || seen.contains(&kind) {
                continue;
            }
            seen.push(kind);
            let (detail, on): (String, Option<bool>) = match kind {
                Kind::Tv => (
                    match self.live.tv.conn {
                        crate::live::TvConn::Connected => format!("{} · live", self.tv_name()),
                        _ => format!("{} · {}", self.tv_name(), if self.cfg.tv_on { "on" } else { "off" }),
                    },
                    Some(self.cfg.tv_on),
                ),
                Kind::Pc => (format!("This PC · {:.0}% busy", self.live.sys.cpu * 100.0), None),
                Kind::Monitors => (self.monitors_summary(), Some(self.cfg.monitors_on)),
                Kind::Hub => (if self.cfg.hub_on { "On".into() } else { "Off".into() }, Some(self.cfg.hub_on)),
                _ => continue,
            };
            let lit = on.unwrap_or(true);
            list = list.child(
                row(SharedString::from(format!("dev-{i}")), self.selected == Some(i))
                    .accessibility_label(format!("Select {}", self.label(i)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("panels.rs:10");
                        {
                            this.focus_shell(window, cx);
                            this.select(Some(i), cx);
                        }
                    }))
                    .child(dot(if lit { rgb(COOL).into() } else { hsla(0.0, 0.0, 0.28, 1.0) }, 9.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(value(self.label(i)))
                            .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).truncate().child(detail)),
                    )
                    .when_some(on, |el, on| {
                        el.child(
                            toggle(SharedString::from(format!("dev-toggle-{i}")), on)
                                .accessibility_label(format!("Power {}", self.label(i)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    crate::kit_gate::record_intent("panels.rs:11");
                                    {
                                        cx.stop_propagation();
                                        match kind {
                                            Kind::Tv => this.set_tv(!on, cx),
                                            k => this.set_screens(k, !on, cx),
                                        }
                                    }
                                })),
                        )
                    }),
            );
        }
        section("DEVICES").child(list).into_any_element()
    }

    fn furniture_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut grid = div().flex().flex_wrap().gap(px(6.0));
        for i in 0..self.layout.len() {
            if self.kind(i) != Kind::Furniture {
                continue;
            }
            let selected = self.selected == Some(i);
            let moved = !self.layout.is_home(i);
            grid = grid.child(
                ui::base_button(SharedString::from(format!("furn-{i}")))
                    .accessibility_label(self.label(i))
                    .selected(selected)
                    .aria_toggled(if selected { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .bg(if selected { rgb(ACCENT_SOFT) } else { rgb(CARD) })
                    .border_1()
                    .border_color(if selected { rgb(ACCENT) } else { rgb(LINE_SOFT) })
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(CARD_HI)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        crate::kit_gate::record_intent("panels.rs:12");
                        {
                            this.focus_shell(window, cx);
                            this.select(Some(i), cx);
                        }
                    }))
                    .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(self.label(i)))
                    .when(moved, |el| el.child(dot(rgb(ACCENT).into(), 5.0))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div().flex().justify_between().items_center().child(label("Furniture")).child(
                    ui::base_button("reset-layout")
                        .accessibility_label("Reset layout")
                        .text_size(px(T_XS))
                        .text_color(rgb(DIM))
                        .cursor_pointer()
                        .hover(|s| s.text_color(rgb(ACCENT)))
                        .child("Reset layout")
                        .on_click(cx.listener(|this, _, _, cx| {
                            crate::kit_gate::record_intent("panels.rs:13");
                            this.reset_layout(cx)
                        })),
                ),
            )
            .child(grid)
            .into_any_element()
    }

    // ---- detail panels ------------------------------------------------------------------

    fn device_panel(&mut self, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let kind = self.kind(idx);
        let subtitle = match kind {
            Kind::Light => "Philips Hue · colour + white".to_string(),
            Kind::Tv => match self.live.tv.conn {
                crate::live::TvConn::Connected => format!("{} · live", self.tv_name()),
                _ => self.tv_name(),
            },
            Kind::Pc => "This PC".to_string(),
            Kind::Monitors => self.monitors_summary(),
            Kind::Hub => "Smart display".into(),
            Kind::Furniture => {
                let e = &self.layout.meta.entities[idx];
                let s = e.max - e.min;
                format!("{:.1} × {:.1} ft · {:.1} ft tall", s.x, s.z, s.y)
            }
        };
        let head = div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(div().font_family(ui::TITLE_FONT).text_size(px(28.0)).text_color(rgb(TEXT)).child(self.label(idx)))
            .child(div().text_size(px(T_SM)).text_color(rgb(DIM)).child(subtitle));
        let body_el = match kind {
            Kind::Light => self.light_panel(idx, cx),
            Kind::Tv => self.tv_panel(idx, cx),
            Kind::Pc => self.pc_panel(cx),
            Kind::Monitors => self.monitors_live_panel(cx),
            Kind::Hub => self.hub_panel(cx),
            Kind::Furniture => self.furniture_panel(idx, cx),
        };
        div().flex().flex_col().gap(px(16.0)).child(head).child(body_el).child(self.placement_section(idx, cx)).into_any_element()
    }

    fn light_panel(&mut self, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(st) = self.state_of(idx).cloned() else {
            return card()
                .child(value("Not linked to a real light yet"))
                .child(body("Connect your Hue bridge and we'll match lamps to lights by name, so \"desk\" finds the desk lamp."))
                .into_any_element();
        };
        let color = self.device_color(idx);
        let on = st.on && st.reachable;
        let bri = st.bri as f32 / 254.0;
        let hue = st.hue as f32 / 65535.0;
        let sat = st.sat as f32 / 254.0;
        let ct = ((st.ct.clamp(153, 500) - 153) as f32 / 347.0).clamp(0.0, 1.0);
        let is_ct = st.mode == "ct";

        let power = card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(10.0))
                                .bg(if on { color } else { hsla(0.0, 0.0, 0.18, 1.0) })
                                .when(on, |el| el.shadow(ui::glow(hsla(color.h, color.s, 0.55, 0.65)))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(value(if !st.reachable {
                                    "Unreachable"
                                } else if on {
                                    "On"
                                } else {
                                    "Off"
                                }))
                                .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(if is_ct {
                                    format!("{:.0} K white", 1_000_000.0 / st.ct.max(1) as f32)
                                } else {
                                    "colour".to_string()
                                })),
                        ),
                )
                .child(toggle("device-power", on).on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:14");
                    this.set_power(idx, !on, cx)
                }))),
        );

        let tabs = div()
            .flex()
            .gap(px(4.0))
            .p(px(3.0))
            .rounded(px(9.0))
            .bg(rgb(CARD))
            .child(tab("tab-color", "Colour", !is_ct).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:15");
                this.set_hue(idx, 0.08, cx)
            })))
            .child(tab("tab-white", "White", is_ct).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:16");
                this.set_ct(idx, 0.6, cx)
            })));

        let mut controls = card()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(label("BRIGHTNESS"))
                    .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(format!("{:.0}%", bri * 100.0))),
            )
            .child(self.slider(&format!("bri-{idx}"), bri, color, None, move |this, v, cx| this.set_brightness(idx, v, cx), cx))
            .child(tabs);
        if is_ct {
            controls = controls
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(label("TEMPERATURE"))
                        .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(white_name(st.ct))),
                )
                .child(self.slider(&format!("ct-{idx}"), ct, color, Some(temp_gradient()), move |this, v, cx| this.set_ct(idx, v, cx), cx));
        } else {
            controls = controls
                .child(label("HUE"))
                .child(self.slider(
                    &format!("hue-{idx}"),
                    hue,
                    color,
                    Some(hue_gradient()),
                    move |this, v, cx| this.set_hue(idx, v, cx),
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(label("SATURATION"))
                        .child(div().text_size(px(T_SM)).text_color(rgb(MUTED)).child(format!("{:.0}%", sat * 100.0))),
                )
                .child(self.slider(&format!("sat-{idx}"), sat, color, None, move |this, v, cx| this.set_sat(idx, v, cx), cx));
        }
        controls =
            controls.child(label("SWATCHES")).child(div().flex().gap(px(6.0)).children(SWATCHES.iter().enumerate().map(|(k, (h, s))| {
                let (h, s) = (*h, *s);
                ui::base_button(SharedString::from(format!("swatch-{k}")))
                    .accessibility_label(format!("Colour swatch {}", k + 1))
                    .flex_1()
                    .h(px(22.0))
                    .rounded(px(6.0))
                    .bg(hsla(h, s, 0.55, 1.0))
                    .border_1()
                    .border_color(gpui::rgba(0x00000040))
                    .cursor_pointer()
                    .hover(|st| st.border_color(rgb(0xffffff)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        crate::kit_gate::record_intent("panels.rs:17");
                        this.set_color(idx, (h * 65535.0) as u16, (s * 254.0) as u8, cx)
                    }))
            })));

        let actions = div()
            .flex()
            .gap(px(6.0))
            .child(button("apply-all", "Apply to all", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:18");
                this.apply_to_all(idx, cx)
            })))
            .child(button("blink", "Blink", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:19");
                this.blink(idx, cx)
            })));

        let mut col = div().flex().flex_col().gap(px(12.0)).child(power).child(controls).child(actions);

        if self.light_names.len() > 1 {
            let current = self.light_dev(idx).and_then(|d| d.hue_id.clone());
            let mut sources: Vec<(String, String)> = self.light_names.iter().map(|(a, b)| (a.clone(), b.clone())).collect();
            sources.sort_by(|a, b| a.1.cmp(&b.1));
            let mut chips = div().flex().flex_wrap().gap(px(5.0));
            for (id, name) in sources {
                let active = current.as_deref() == Some(id.as_str());
                let bind = id.clone();
                chips = chips.child(
                    crate::ui::base_button(SharedString::from(format!("bind-{id}")))
                        .accessibility_label(format!("Use {name}"))
                        .selected(active)
                        .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                        .px(px(9.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(if active { rgb(ACCENT_SOFT) } else { rgb(CARD_HI) })
                        .border_1()
                        .border_color(if active { rgb(ACCENT) } else { rgb(LINE_SOFT) })
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(CARD_HOVER)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("panels.rs:20");
                            this.bind_device(idx, bind.clone(), cx)
                        }))
                        .child(
                            div()
                                .text_size(px(T_XS))
                                .text_color(if active { rgb(ACCENT_HI) } else { rgb(MUTED) })
                                .child(format!("{name} · {id}")),
                        ),
                );
            }
            col = col.child(section("Which real light").child(chips));
        }
        col.into_any_element()
    }

    /// "4 monitors · 31.5, 27, 24, 24 in"
    pub(crate) fn monitors_summary(&self) -> String {
        let m = &self.live.monitors;
        if m.is_empty() {
            return "Desk monitors".into();
        }
        let sizes: Vec<String> = m.iter().filter_map(|d| d.diagonal_in).map(|d| format!("{}", (d * 2.0).round() / 2.0)).collect();
        let n = m.len();
        let mut s = format!("{n} {}", if n == 1 { "monitor" } else { "monitors" });
        if !sizes.is_empty() {
            s.push_str(&format!(" · {} in", sizes.join(", ")));
        }
        s
    }

    fn tv_panel(&mut self, _idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let on = self.cfg.tv_on;
        let backend = self.cfg.tv.backend();
        let warming = on && self.tv_changed.elapsed() < Duration::from_millis(1300);
        let state = if warming {
            "Warming up…"
        } else if on {
            "On"
        } else {
            "Off · standby"
        };
        let power = card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(div().w(px(54.0)).h(px(32.0)).rounded(px(5.0)).border_2().border_color(rgb(0x050505)).bg(if on {
                            gpui::linear_gradient(
                                160.0,
                                gpui::linear_color_stop(hsla(0.58, 0.55, 0.55, 1.0), 0.0),
                                gpui::linear_color_stop(hsla(0.05, 0.75, 0.55, 1.0), 1.0),
                            )
                        } else {
                            gpui::linear_gradient(
                                160.0,
                                gpui::linear_color_stop(hsla(0.6, 0.06, 0.13, 1.0), 0.0),
                                gpui::linear_color_stop(hsla(0.6, 0.04, 0.05, 1.0), 1.0),
                            )
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(value(state))
                                .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child(backend.label())),
                        ),
                )
                .child(toggle("tv-power", on).on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:21");
                    this.set_tv(!on, cx)
                }))),
        );
        let note = match backend {
            TvBackend::Visual => "This switch changes the 3D screen. Connected over adb, the remote's Power key switches the real TV. Without adb, add a Home Assistant webhook or a Wake-on-LAN address to config.json.",
            TvBackend::HomeAssistant => "Power changes go to your Home Assistant webhook as {\"device\":\"tv\",\"power\":\"on|off\"}. Home Assistant switches the set through its own integration.",
            TvBackend::WakeOnLan => "Turning on sends a Wake-on-LAN packet (turn on network standby on the TV). Wake-on-LAN can't power off, so off only changes the 3D screen.",
        };
        let mut col = div().flex().flex_col().gap(px(12.0)).child(self.tv_live_card(cx)).child(power).child(
            card().child(label("POWER PATH")).child(body(note)).child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(button("tv-config", "Open config", Variant::Secondary).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("panels.rs:22");
                        this.open_config(cx)
                    })))
                    .child(button("tv-reload", "Reload", Variant::Ghost).on_click(cx.listener(|this, _, _, cx| {
                        crate::kit_gate::record_intent("panels.rs:23");
                        this.reload_config(cx)
                    }))),
            ),
        );
        if let Some(bias) = self.layout.meta.index("tv_bias") {
            let lit = self.light_on(bias);
            let c = self.device_color(bias);
            col =
                col.child(
                    row("tv-bias-link", false)
                        .accessibility_label("Select TV bias light")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("panels.rs:24");
                            this.select(Some(bias), cx)
                        }))
                        .child(dot(if lit { c } else { hsla(0.0, 0.0, 0.28, 1.0) }, 10.0))
                        .child(div().flex_1().flex().flex_col().child(value("TV bias light")).child(
                            div().text_size(px(T_XS)).text_color(rgb(DIM)).child("The light behind the TV. It moves when the TV does."),
                        ))
                        .child(icon("right", 13.0, rgb(DIM))),
                );
        }
        col.into_any_element()
    }

    fn system_button(&self, action: SystemAction, cx: &mut Context<Self>) -> AnyElement {
        let armed = self.armed(action);
        let text = if armed { format!("Confirm {}", action.label().to_lowercase()) } else { action.label().to_string() };
        button(SharedString::from(format!("sys-{}", action.label())), text, if armed { Variant::Danger } else { Variant::Secondary })
            .flex_1()
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:25");
                this.run_action(action, cx)
            }))
            .into_any_element()
    }

    fn pc_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let displays = cx.displays().len();
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.pc_stats_card())
            .child(
                card()
                    .child(stat("Computer", devices::computer_name()))
                    .child(stat("User", std::env::var("USERNAME").unwrap_or_else(|_| "unknown".into())))
                    .child(stat("Displays connected", displays.to_string()))
                    .child(stat("Renderer", self.renderer_label())),
            )
            .child(
                section("SYSTEM ACTIONS")
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(self.system_button(SystemAction::Lock, cx))
                            .child(self.system_button(SystemAction::Sleep, cx)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(self.system_button(SystemAction::TaskManager, cx))
                            .child(self.system_button(SystemAction::DisplaysOff, cx)),
                    )
                    .child(body("These act on this PC for real, so Sleep and Displays off ask twice.")),
            )
            .into_any_element()
    }

    fn hub_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.cfg.hub_on;
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                card()
                    .child(div().flex().justify_between().items_center().child(value(if on { "Screen on" } else { "Screen off" })).child(
                        toggle("hub-power", on).on_click(cx.listener(move |this, _, _, cx| {
                            crate::kit_gate::record_intent("panels.rs:26");
                            this.set_screens(Kind::Hub, !on, cx)
                        })),
                    ))
                    .child(stat("Protocol", "Google Cast"))
                    .child(stat("Local API", "none (cast only)"))
                    .child(body("Google doesn't let other apps control the Hub, so this opens Google Home instead.")),
            )
            .child(div().flex().gap(px(6.0)).child(button("hub-open", "Open Google Home", Variant::Secondary).flex_1().on_click(
                cx.listener(|this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:27");
                    {
                        if !crate::kit_gate::intercept_effect("url:https://home.google.com/") {
                            devices::open_url("https://home.google.com/");
                        }
                        this.toast("Opened Google Home in your browser", ToastKind::Info, cx);
                    }
                }),
            )))
            .into_any_element()
    }

    fn furniture_panel(&mut self, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let riders: Vec<String> = self.layout.carried(idx).into_iter().map(|j| self.label(j)).collect();
        let _ = cx;
        if riders.is_empty() {
            return div().into_any_element();
        }
        // What moves with it matters; a description of the piece does not.
        card().child(stat("Moves with it", riders.join(", "))).into_any_element()
    }

    fn placement_section(&mut self, idx: usize, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.layout.meta.entities[idx];
        let mount = e.mount;
        let p = self.layout.placements[idx];
        let pos = match mount {
            Mount::Floor | Mount::Ceiling => format!("{:.1} ft from left, {:.1} ft from back", p.pos.x, p.pos.z),
            Mount::WallX => format!("{:.1} ft along the wall, {:.1} ft up", p.pos.z, p.pos.y),
            Mount::WallZ => format!("{:.1} ft along the wall, {:.1} ft up", p.pos.x, p.pos.y),
        };
        let mut c = card().child(stat("Where", pos));
        if mount.rotates() {
            c = c.child(stat("Turned", format!("{:.0}°", p.yaw.to_degrees())));
        }
        let mut buttons = div().flex().gap(px(6.0)).flex_wrap();
        if mount.rotates() {
            buttons = buttons
                .child(button("rot-l", "Turn left", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:28");
                    this.rotate_by(idx, -15.0, cx)
                })))
                .child(button("rot-r", "Turn right", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:29");
                    this.rotate_by(idx, 15.0, cx)
                })));
        }
        buttons = buttons
            .child(button("focus", "Zoom in", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:30");
                this.focus_on(idx, cx)
            })))
            .child(button("reset-pos", "Put it back", Variant::Ghost).disabled(self.layout.is_home(idx)).on_click(cx.listener(
                move |this, _, _, cx| {
                    crate::kit_gate::record_intent("panels.rs:31");
                    this.reset_entity(idx, cx)
                },
            )));
        let mut actions = div().flex().gap(px(6.0)).flex_wrap().child(button("dup", "Duplicate", Variant::Secondary).on_click(
            cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:32");
                this.duplicate_entity(idx, cx)
            }),
        ));
        let kind = self.layout.meta.entities[idx].kind.clone();
        if crate::prefabs::shows_picture(&kind) {
            actions = actions.child(button("pic", "Choose a picture", Variant::Secondary).on_click(cx.listener(move |this, _, _, cx| {
                crate::kit_gate::record_intent("panels.rs:33");
                this.choose_picture(idx, cx)
            })));
        }
        actions = actions.child(button("del", "Delete", Variant::Danger).on_click(cx.listener(move |this, _, _, cx| {
            crate::kit_gate::record_intent("panels.rs:34");
            this.delete_entity(idx, cx)
        })));
        let mut c = c.child(buttons).child(actions);
        if matches!(mount, Mount::WallX | Mount::WallZ) {
            let room = crate::scene_meta::room();
            let current = if mount == Mount::WallX {
                if p.pos.x < room.x / 2.0 {
                    "left"
                } else {
                    "right"
                }
            } else {
                "back"
            };
            let mut walls =
                div().flex().items_center().gap(px(6.0)).child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child("Move to wall"));
            for w in ["left", "back", "right"] {
                let active = w == current;
                walls = walls.child(
                    ui::base_button(SharedString::from(format!("wall-{w}")))
                        .accessibility_label(format!("Place on {w} wall"))
                        .selected(active)
                        .aria_toggled(if active { gpui::accesskit::Toggled::True } else { gpui::accesskit::Toggled::False })
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(if active { rgb(ACCENT_SOFT) } else { rgb(CARD_HI) })
                        .text_size(px(T_XS))
                        .text_color(if active { rgb(ACCENT_HI) } else { rgb(MUTED) })
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(CARD_HOVER)))
                        .child(w)
                        .when(!active, |el| {
                            el.on_click(cx.listener(move |this, _, _, cx| {
                                crate::kit_gate::record_intent("panels.rs:35");
                                this.move_to_wall(idx, w, cx)
                            }))
                        }),
                );
            }
            c = c.child(walls);
        }
        c.child(div().text_size(px(T_XS)).text_color(rgb(DIM)).child("Drag to move it. Hold Shift while you drag to turn it."))
            .into_any_element()
    }

    fn renderer_label(&self) -> String {
        self.viewport
            .borrow()
            .as_ref()
            .and_then(|v| v.stats())
            .map(|s| format!("wgpu DX12 · {}", if s.compressed { "BC7/BC5" } else { "RGBA8" }))
            .unwrap_or_else(|| "unavailable".into())
    }

    fn footer(&self) -> AnyElement {
        let (text, color) = match &self.net {
            Net::Linked => ("Local network · no cloud".to_string(), OK),
            Net::Pairing(_) => ("Waiting for link button".to_string(), WARN),
            Net::Searching => ("Discovering bridge…".to_string(), WARN),
            Net::Error(e) => (e.clone(), BAD),
            Net::NotFound => ("Bridge not found".to_string(), BAD),
            Net::Found(_) => ("Hue bridge found, not paired".to_string(), WARN),
            Net::Idle => ("Not connected".to_string(), DIM),
        };
        let stats = self
            .viewport
            .borrow()
            .as_ref()
            .and_then(|v| v.stats())
            .map(|s| {
                let gpu = s.gpu_ms.map(|g| format!("GPU {g:.2} ms · ")).unwrap_or_default();
                format!("{gpu}CPU {:.2} ms · {}k tris · {}/{} draws", s.cpu_ms, s.triangles / 1000, s.visible, s.draws)
            })
            .unwrap_or_else(|| "3D view unavailable".to_string());
        div()
            .flex_none()
            .px(px(PAD))
            .py(px(10.0))
            .border_t_1()
            .border_color(rgb(LINE_SOFT))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(dot(rgb(color).into(), 6.0))
                    .child(div().text_size(px(T_XS)).text_color(rgb(DIM)).truncate().child(text)),
            )
            .child(div().text_size(px(T_XS)).text_color(rgb(0x5f564c)).truncate().child(stats))
            .into_any_element()
    }
}

fn tab(id: &'static str, text: &'static str, active: bool) -> gpui_kit::base::Button {
    ui::base_button(id)
        .role(gpui::Role::Tab)
        .accessibility_label(text)
        .aria_selected(active)
        .selected(active)
        .flex_1()
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .bg(if active { rgb(CARD_HOVER) } else { gpui::rgba(0x00000000) })
        .text_size(px(T_SM))
        .text_color(if active { rgb(TEXT) } else { rgb(DIM) })
        .cursor_pointer()
        .hover(|s| s.text_color(rgb(TEXT)))
        .child(text)
}

fn kind_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Light => "Light",
        Kind::Tv => "Screen",
        Kind::Pc => "Computer",
        Kind::Monitors => "Screens",
        Kind::Hub => "Smart display",
        Kind::Furniture => "Furniture",
    }
}

fn hue_gradient() -> Vec<Hsla> {
    (0..28).map(|i| hsla(i as f32 / 28.0, 0.85, 0.55, 1.0)).collect()
}

fn temp_gradient() -> Vec<Hsla> {
    (0..20).map(|i| crate::app::ct_color((153.0 + 347.0 * i as f32 / 19.0) as u16)).collect()
}

#[allow(dead_code)]
fn _uses(st: &crate::hue::LightState) -> Hsla {
    light_color(st)
}

/// How a white looks to a person, from Hue's colour temperature (mireds).
pub(crate) fn white_name(mireds: u16) -> &'static str {
    match mireds {
        0..=222 => "cool white",
        223..=303 => "neutral white",
        304..=399 => "warm white",
        _ => "candle white",
    }
}
