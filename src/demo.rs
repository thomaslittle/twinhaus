//! The demo home: an invented five-room house anyone can open without
//! hardware, an account or an AI. The rooms are plain ops in
//! `assets/demo_home.json`, built through the same path as an agent's edits.

use serde::Deserialize;
use serde_json::Value;

use crate::app::Twinhaus;
use crate::home::{self, Home};
use crate::house::House;
use crate::scene_meta::SceneMeta;

#[derive(Deserialize)]
struct Plan {
    name: String,
    at: [f32; 2],
    ops: Vec<Value>,
}

/// Where the authored garden studio stands, across the lawn from the house.
const STUDIO_AT: [f32; 2] = [40.0, 8.0];

/// Builds the demo home, with the garden studio open.
pub fn house(template: &SceneMeta) -> Result<House, String> {
    let plans: Vec<Plan> = serde_json::from_str(include_str!("../assets/demo_home.json")).map_err(|e| e.to_string())?;
    let mut house = House::with_room(Home { origin: Some(STUDIO_AT), ..Home::sample() });
    house.name = "Demo home".into();
    for plan in plans {
        let mut room = Home::empty(&plan.name);
        room.origin = Some(plan.at);
        let (out, _) = home::apply(&mut room, &plan.ops, template);
        if let Some(bad) = out.iter().find(|o| !o.ok) {
            return Err(format!("{}: {}", plan.name, bad.text));
        }
        house.rooms.push(room);
    }
    Ok(house)
}

impl Twinhaus {
    /// First run: skip setup and look at the whole demo home from above.
    pub fn explore_demo(&mut self, cx: &mut gpui::Context<Self>) {
        self.finish_onboarding(true, cx);
        self.enter_house_view(cx);
    }

    /// Swaps in the demo home. The current house stays in History.
    pub fn open_demo(&mut self, cx: &mut gpui::Context<Self>) {
        match house(&self.template) {
            Ok(h) => {
                if self.house_view.is_some() {
                    self.exit_house_view(None, cx);
                }
                self.sync_layout();
                self.record("Before the demo home", "you");
                self.replace_house(h, "Opened the demo home", cx);
                self.close_sheet(cx);
                self.enter_house_view(cx);
                self.toast("Opened the demo home. Your own home is in History", crate::app::ToastKind::Ok, cx);
            }
            Err(e) => self.toast(e, crate::app::ToastKind::Warn, cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_home_builds_without_overlapping_rooms() {
        let template = crate::scene_meta::load(std::path::Path::new("assets")).unwrap();
        let house = house(&template).unwrap();
        assert_eq!(house.rooms.len(), 5);
        assert!(house.rooms.iter().all(|r| r.origin.is_some()));
        for (i, a) in house.rooms.iter().enumerate() {
            for b in &house.rooms[i + 1..] {
                let ([ax, az], [bx, bz]) = (a.origin.unwrap(), b.origin.unwrap());
                let apart = ax + a.room.w <= bx || bx + b.room.w <= ax || az + a.room.d <= bz || bz + b.room.d <= az;
                assert!(apart, "{} overlaps {}", a.name, b.name);
            }
        }
    }
}
