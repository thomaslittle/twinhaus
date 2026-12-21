//! Furnished rooms in one click (no AI needed). They go through the same
//! path as the agent's edits, so they animate in, show a change card and
//! can be undone.

use serde_json::{json, Value};

use crate::app::Twinhaus;

pub const PRESETS: [(&str, &str); 5] =
    [("bedroom", "Bedroom"), ("office", "Home office"), ("living", "Living room"), ("kitchen", "Kitchen"), ("studio", "Studio apartment")];

/// Ops that build a preset room.
pub fn ops(kind: &str) -> Option<Value> {
    Some(match kind {
        "bedroom" => json!([
            {"new_room": {"name": "Bedroom", "size": [13, 12, 8], "walls": "plaster", "floor": "oak"}},
            {"add": {"kind": "bed.queen", "id": "bed", "at": [6.5, 3.6], "color": "#8a6f5a"}},
            {"add": {"kind": "nightstand", "id": "ns_left", "at": [3.2, 1.0]}},
            {"add": {"kind": "nightstand", "id": "ns_right", "at": [9.8, 1.0]}},
            {"add": {"kind": "lamp.table", "id": "lamp_left", "at": [3.2, 1.0]}},
            {"add": {"kind": "lamp.table", "id": "lamp_right", "at": [9.8, 1.0]}},
            {"add": {"kind": "rug", "id": "rug", "at": [6.5, 5.5], "size": [8, 0.05, 6], "color": "beige"}},
            {"add": {"kind": "dresser", "id": "dresser", "at": [11.2, 10.9], "yaw": 180}},
            {"add": {"kind": "window", "id": "window", "wall": "left", "at": [6, 4.6]}},
            {"add": {"kind": "plant", "id": "plant", "at": [1.2, 10.6]}},
            {"add": {"kind": "light.ceiling", "id": "ceiling", "at": [6.5, 6]}}
        ]),
        "office" => json!([
            {"new_room": {"name": "Home office", "size": [12, 10, 8], "walls": "plaster", "floor": "walnut"}},
            {"add": {"kind": "desk", "id": "desk", "at": [6, 1.4], "size": [6, 2.5, 2.6]}},
            {"add": {"kind": "chair.office", "id": "chair", "at": [6, 3.4], "yaw": 180}},
            {"add": {"kind": "monitor", "id": "monitor", "at": [5.2, 1.0], "inches": 32}},
            {"add": {"kind": "monitor", "id": "monitor2", "at": [7.3, 1.0], "inches": 27}},
            {"add": {"kind": "lamp.desk", "id": "desk_lamp", "at": [8.5, 1.2]}},
            {"add": {"kind": "shelf", "id": "shelf", "at": [0.8, 5], "yaw": 90}},
            {"add": {"kind": "light.strip", "id": "strip", "wall": "back", "at": [6, 6.2]}},
            {"add": {"kind": "plant", "id": "plant", "at": [11, 9]}},
            {"add": {"kind": "rug", "id": "rug", "at": [6, 4], "size": [6, 0.05, 4], "color": "charcoal"}}
        ]),
        "living" => json!([
            {"new_room": {"name": "Living room", "size": [18, 14, 9], "walls": "plaster", "floor": "oak"}},
            {"add": {"kind": "sofa", "id": "sofa", "at": [9, 11.4], "yaw": 180, "color": "sage"}},
            {"add": {"kind": "tv.stand", "id": "tv", "at": [9, 1.0], "inches": 75}},
            {"add": {"kind": "table.coffee", "id": "coffee", "at": [9, 7.6]}},
            {"add": {"kind": "rug", "id": "rug", "at": [9, 8], "size": [10, 0.05, 7], "color": "cream"}},
            {"add": {"kind": "armchair", "id": "armchair", "at": [3, 7.5], "yaw": 90, "color": "tan"}},
            {"add": {"kind": "lamp.floor", "id": "floor_lamp", "at": [1.5, 11.8]}},
            {"add": {"kind": "light.strip", "id": "bias", "wall": "back", "at": [9, 3.4], "size": [5, 0.15, 0.15]}},
            {"add": {"kind": "plant", "id": "plant", "at": [16.6, 12.6]}},
            {"add": {"kind": "window", "id": "window", "wall": "right", "at": [7, 4.8], "size": [5, 4.5, 0.3]}},
            {"add": {"kind": "art", "id": "art", "wall": "left", "at": [7, 5]}}
        ]),
        "kitchen" => json!([
            {"new_room": {"name": "Kitchen", "size": [14, 11, 8], "walls": "tile", "floor": "tile"}},
            {"add": {"kind": "counter", "id": "counter", "at": [6, 1.0], "size": [10, 3, 2]}},
            {"add": {"kind": "fridge", "id": "fridge", "at": [12.3, 1.4]}},
            {"add": {"kind": "counter", "id": "island", "at": [6, 5.4], "size": [6, 3, 3]}},
            {"add": {"kind": "chair", "id": "stool1", "at": [4.8, 7.4], "yaw": 180}},
            {"add": {"kind": "chair", "id": "stool2", "at": [7.2, 7.4], "yaw": 180}},
            {"add": {"kind": "light.ceiling", "id": "pendant1", "at": [4.6, 5.4]}},
            {"add": {"kind": "light.ceiling", "id": "pendant2", "at": [7.4, 5.4]}},
            {"add": {"kind": "window", "id": "window", "wall": "back", "at": [3, 5]}},
            {"add": {"kind": "plant.small", "id": "herbs", "at": [2.0, 1.0], "y": 3}}
        ]),
        "studio" => json!([
            {"new_room": {"name": "Studio apartment", "size": [20, 16, 9], "walls": "plaster", "floor": "oak"}},
            {"add": {"kind": "bed.full", "id": "bed", "at": [16.8, 3.4]}},
            {"add": {"kind": "nightstand", "id": "ns", "at": [13.8, 0.9]}},
            {"add": {"kind": "counter", "id": "counter", "at": [4, 1.0], "size": [7, 3, 2]}},
            {"add": {"kind": "fridge", "id": "fridge", "at": [8.8, 1.4]}},
            {"add": {"kind": "sofa", "id": "sofa", "at": [8, 13.8], "yaw": 180}},
            {"add": {"kind": "tv", "id": "tv", "wall": "left", "at": [12, 4.6], "inches": 55}},
            {"add": {"kind": "table", "id": "table", "at": [4, 7], "size": [4, 2.5, 3]}},
            {"add": {"kind": "chair", "id": "chair1", "at": [4, 5.4]}},
            {"add": {"kind": "chair", "id": "chair2", "at": [4, 8.6], "yaw": 180}},
            {"add": {"kind": "desk", "id": "desk", "at": [17.5, 13.6], "size": [4, 2.5, 2], "yaw": 180}},
            {"add": {"kind": "rug", "id": "rug", "at": [8, 11], "size": [7, 0.05, 5], "color": "sage"}},
            {"add": {"kind": "lamp.floor", "id": "lamp", "at": [11.4, 14.8]}}
        ]),
        _ => return None,
    })
}

impl Twinhaus {
    /// Adds a furnished room and opens it.
    pub fn add_preset_room(&mut self, kind: &str, cx: &mut gpui::Context<Self>) -> bool {
        let Some(ops) = ops(kind) else { return false };
        let reply = self.handle_tool("home_apply", &json!({ "ops": ops }), cx);
        !reply.is_error
    }
}
