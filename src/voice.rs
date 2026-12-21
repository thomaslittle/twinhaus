//! Deterministic interpretation of supported local voice commands.

use serde_json::{json, Value};

/// A controllable HA entity and the room to which the user assigned it.
#[derive(Clone, Debug)]
pub struct Target {
    pub entity_id: String,
    pub name: String,
    pub room: String,
}

#[derive(Debug, PartialEq)]
pub struct Action {
    pub domain: String,
    pub service: String,
    pub data: Value,
}

fn words(text: &str) -> String {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    chars
        .iter()
        .enumerate()
        .map(|(i, &c)| {
            let decimal = c == '.' && i > 0 && chars[i - 1].is_ascii_digit() && chars.get(i + 1).is_some_and(char::is_ascii_digit);
            let negative = c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit);
            if c.is_alphanumeric() || c == '%' || decimal || negative {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn contains_phrase(text: &str, phrase: &str) -> bool {
    let phrase = words(phrase);
    !phrase.is_empty() && format!(" {text} ").contains(&format!(" {phrase} "))
}

/// Matches whole phrases with byte spans so a longer room name can own a
/// shorter name contained within it without hiding a second distinct mention.
fn phrase_spans(text: &str, phrase: &str) -> Vec<(usize, usize)> {
    let phrase = words(phrase);
    if phrase.is_empty() {
        return Vec::new();
    }
    text.match_indices(&phrase)
        .filter_map(|(start, _)| {
            let end = start + phrase.len();
            let left = start == 0 || text.as_bytes()[start - 1] == b' ';
            let right = end == text.len() || text.as_bytes()[end] == b' ';
            (left && right).then_some((start, end))
        })
        .collect()
}

fn without_phrase(text: &str, phrase: &str) -> String {
    let mut result = text.to_string();
    for (start, end) in phrase_spans(text, phrase).into_iter().rev() {
        result.replace_range(start..end, &" ".repeat(end - start));
    }
    result
}

fn spoken_number(text: &str) -> Option<f64> {
    if let Some(number) = text.split_whitespace().find_map(|word| word.trim_end_matches('%').parse::<f64>().ok()) {
        return Some(number);
    }
    let mut value = 0u32;
    let mut found = false;
    for word in text.split_whitespace() {
        let n = match word {
            "zero" => 0,
            "one" => 1,
            "two" => 2,
            "three" => 3,
            "four" => 4,
            "five" => 5,
            "six" => 6,
            "seven" => 7,
            "eight" => 8,
            "nine" => 9,
            "ten" => 10,
            "eleven" => 11,
            "twelve" => 12,
            "thirteen" => 13,
            "fourteen" => 14,
            "fifteen" => 15,
            "sixteen" => 16,
            "seventeen" => 17,
            "eighteen" => 18,
            "nineteen" => 19,
            "twenty" => 20,
            "thirty" => 30,
            "forty" => 40,
            "fifty" => 50,
            "sixty" => 60,
            "seventy" => 70,
            "eighty" => 80,
            "ninety" => 90,
            "hundred" if found => {
                value = value.saturating_mul(100);
                continue;
            }
            _ if found => break,
            _ => continue,
        };
        value += n;
        found = true;
    }
    found.then_some(value as f64)
}

/// Resolve exactly one target. Ambiguous or absent rooms require clarification.
pub fn parse(text: &str, targets: &[Target], mic_room: Option<&str>) -> Result<Action, &'static str> {
    let text = words(text);
    // Reject negation and compound requests instead of guessing at intent.
    if ["not", "dont", "don t", "never", "unlock", "open", "and", "then"].iter().any(|w| contains_phrase(&text, w)) {
        return Err("I couldn't understand that command");
    }
    let mentions: Vec<(&str, usize, usize)> = targets
        .iter()
        .flat_map(|target| phrase_spans(&text, &target.room).into_iter().map(move |(start, end)| (target.room.as_str(), start, end)))
        .collect();
    let mut named_rooms: Vec<&str> = mentions
        .iter()
        .filter(|(_, start, end)| {
            !mentions
                .iter()
                .any(|(_, other_start, other_end)| other_start <= start && other_end >= end && other_end - other_start > end - start)
        })
        .map(|(room, _, _)| *room)
        .collect();
    named_rooms.sort_unstable_by_key(|room| words(room));
    named_rooms.dedup_by(|a, b| words(a) == words(b));
    if named_rooms.len() > 1 {
        return Err("Which room?");
    }
    let room = named_rooms.first().copied().or(mic_room).ok_or("Which room?")?;
    let mut candidates: Vec<&Target> = targets.iter().filter(|t| t.room.eq_ignore_ascii_case(room)).collect();
    let named: Vec<&Target> = candidates.iter().copied().filter(|t| contains_phrase(&text, &t.name)).collect();
    let has_named_target = !named.is_empty();
    if has_named_target {
        candidates = named;
    }
    let requested_domain = if contains_phrase(&text, "light") || contains_phrase(&text, "lights") {
        Some("light")
    } else if contains_phrase(&text, "thermostat") {
        Some("climate")
    } else if contains_phrase(&text, "switch") {
        Some("switch")
    } else if contains_phrase(&text, "scene") {
        Some("scene")
    } else if contains_phrase(&text, "music") || contains_phrase(&text, "media") {
        Some("media_player")
    } else {
        None
    };
    if let Some(domain) = requested_domain {
        candidates.retain(|t| t.entity_id.split('.').next() == Some(domain));
    }
    let all_lights = requested_domain == Some("light") && named_rooms.len() <= 1 && !has_named_target;
    if candidates.is_empty() || (candidates.len() != 1 && !all_lights) {
        return Err("Which device?");
    }
    let entity = candidates[0];
    let domain = entity.entity_id.split('.').next().ok_or("Which device?")?;
    let mut value_text = text.clone();
    for target in &candidates {
        value_text = without_phrase(&value_text, &target.name);
    }
    value_text = without_phrase(&value_text, room);
    let value_clause = value_text.rsplit_once(" to ").map_or(value_text.as_str(), |(_, value)| value);
    let number = spoken_number(value_clause);
    let color = [
        ("red", [255, 0, 0]),
        ("blue", [0, 0, 255]),
        ("green", [0, 255, 0]),
        ("yellow", [255, 255, 0]),
        ("purple", [128, 0, 255]),
        ("orange", [255, 128, 0]),
        ("white", [255, 255, 255]),
    ]
    .into_iter()
    .find_map(|(name, rgb)| contains_phrase(&text, name).then_some(rgb));
    let (service, mut data) = match domain {
        "light" if contains_phrase(&text, "off") => ("turn_off", json!({})),
        "light"
            if contains_phrase(&text, "on")
                || contains_phrase(&text, "dim")
                || contains_phrase(&text, "brighten")
                || contains_phrase(&text, "set")
                || contains_phrase(&text, "warmer")
                || contains_phrase(&text, "cooler")
                || color.is_some() =>
        {
            let mut data = json!({});
            if let Some(color) = color {
                data["rgb_color"] = json!(color);
            } else if contains_phrase(&text, "warmer") {
                data["color_temp_kelvin"] = json!(2700);
            } else if contains_phrase(&text, "cooler") {
                data["color_temp_kelvin"] = json!(5000);
            } else if contains_phrase(&text, "kelvin") {
                let n = number.ok_or("Choose a colour temperature")?;
                if !(2000.0..=6500.0).contains(&n) {
                    return Err("Choose a colour temperature from 2000 to 6500 kelvin");
                }
                data["color_temp_kelvin"] = json!(n);
            } else if let Some(n) = number.filter(|_| {
                contains_phrase(&text, "to")
                    || contains_phrase(&text, "percent")
                    || contains_phrase(&text, "dim")
                    || contains_phrase(&text, "brighten")
                    || text.contains('%')
            }) {
                if !(0.0..=100.0).contains(&n) {
                    return Err("Choose a brightness from 0 to 100 percent");
                }
                data["brightness_pct"] = json!(n);
            } else if contains_phrase(&text, "dim") {
                data["brightness_step_pct"] = json!(-20);
            } else if contains_phrase(&text, "brighten") {
                data["brightness_step_pct"] = json!(20);
            }
            ("turn_on", data)
        }
        "switch" if contains_phrase(&text, "on") => ("turn_on", json!({})),
        "switch" if contains_phrase(&text, "off") => ("turn_off", json!({})),
        "scene" if contains_phrase(&text, "activate") || contains_phrase(&text, "run") || contains_phrase(&text, "on") => {
            ("turn_on", json!({}))
        }
        "climate" if number.is_some() && contains_phrase(&text, "set") => ("set_temperature", json!({"temperature": number.unwrap()})),
        "media_player" if contains_phrase(&text, "pause") => ("media_pause", json!({})),
        "media_player" if contains_phrase(&text, "play") => ("media_play", json!({})),
        _ => return Err("I couldn't understand that command"),
    };
    crate::homeassistant::agent_may(domain, service).map_err(|_| "That action is not available by voice")?;
    data["entity_id"] =
        if all_lights { json!(candidates.iter().map(|t| &t.entity_id).collect::<Vec<_>>()) } else { json!(entity.entity_id) };
    Ok(Action { domain: domain.to_string(), service: service.to_string(), data })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn room_names_do_not_supply_values_or_create_false_ambiguity() {
        let targets = vec![
            Target { entity_id: "light.bedroom".into(), name: "bed lamp 3".into(), room: "Bedroom 2".into() },
            Target { entity_id: "light.office".into(), name: "desk".into(), room: "Office".into() },
            Target { entity_id: "light.home_office".into(), name: "overhead".into(), room: "Home Office".into() },
        ];
        let action = parse("set Bedroom 2 lights to 20 percent", &targets, None).unwrap();
        assert_eq!(action.data["brightness_pct"], 20.0);
        assert_eq!(action.data["entity_id"], json!(["light.bedroom"]));
        let action = parse("turn on Home Office lights", &targets, None).unwrap();
        assert_eq!(action.data["entity_id"], json!(["light.home_office"]));
        assert!(parse("turn on Office Home Office lights", &targets, None).is_err());
        let action = parse("dim Bedroom 2 lights", &targets, None).unwrap();
        assert_eq!(action.data["brightness_step_pct"], -20);
        let action = parse("dim Bedroom 2 bed lamp 3", &targets, None).unwrap();
        assert_eq!(action.data["brightness_step_pct"], -20);
    }

    #[test]
    fn resolves_room_and_brightness_and_rejects_unsafe() {
        let targets = vec![
            Target { entity_id: "light.desk".into(), name: "desk lamp".into(), room: "office".into() },
            Target { entity_id: "lock.front".into(), name: "front door".into(), room: "hall".into() },
        ];
        let action = parse("dim the office lights to 20 percent", &targets, None).unwrap();
        assert_eq!(action.service, "turn_on");
        assert_eq!(action.data["brightness_pct"], 20.0);
        assert_eq!(parse("dim office lights to twenty percent", &targets, None).unwrap().data["brightness_pct"], 20.0);
        assert_eq!(action.data["entity_id"], json!(["light.desk"]));
        assert!(parse("do not turn on office lights", &targets, None).is_err());
        assert!(parse("unlock the hall door and turn on office lights", &targets, None).is_err());
        assert_eq!(parse("make office lights warmer", &targets, None).unwrap().data["color_temp_kelvin"], 2700);
        assert_eq!(parse("make office lights blue", &targets, None).unwrap().data["rgb_color"], json!([0, 0, 255]));
        assert!(parse("unlock front door in hall", &targets, None).is_err());
        assert!(parse("dim the lights", &targets, None).is_err());
        assert!(parse("dim the lights", &targets, Some("office")).is_ok());
    }
}
