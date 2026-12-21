//! Room label clean-up: "BR 2" becomes "Bedroom 2", kinds are guessed from
//! names, and dimension strings like `12'-6" x 10'` are parsed as hints.

/// Abbreviation table: (token, expansion). Matched on the first word.
const ABBREV: &[(&str, &str)] = &[
    ("BR", "Bedroom"),
    ("BDR", "Bedroom"),
    ("BDRM", "Bedroom"),
    ("BEDRM", "Bedroom"),
    ("BED", "Bedroom"),
    ("BEDROOM", "Bedroom"),
    ("MBR", "Primary Bedroom"),
    ("MBDRM", "Primary Bedroom"),
    ("MBED", "Primary Bedroom"),
    ("BA", "Bathroom"),
    ("BTH", "Bathroom"),
    ("BATH", "Bathroom"),
    ("BATHRM", "Bathroom"),
    ("MBA", "Primary Bathroom"),
    ("MBATH", "Primary Bathroom"),
    ("PWDR", "Powder Room"),
    ("KIT", "Kitchen"),
    ("KITCH", "Kitchen"),
    ("KTCHN", "Kitchen"),
    ("LR", "Living Room"),
    ("LIV", "Living Room"),
    ("LVG", "Living Room"),
    ("LIVING", "Living Room"),
    ("DR", "Dining Room"),
    ("DIN", "Dining Room"),
    ("DINING", "Dining Room"),
    ("FR", "Family Room"),
    ("FAM", "Family Room"),
    ("GAR", "Garage"),
    ("LAU", "Laundry"),
    ("LAUN", "Laundry"),
    ("LDRY", "Laundry"),
    ("W/D", "Laundry"),
    ("CL", "Closet"),
    ("CLO", "Closet"),
    ("CLOS", "Closet"),
    ("CLST", "Closet"),
    ("WIC", "Walk-in Closet"),
    ("CORR", "Corridor"),
    ("ENT", "Entry"),
    ("UTIL", "Utility"),
    ("MECH", "Mechanical"),
    ("STOR", "Storage"),
    ("STO", "Storage"),
    ("PAN", "Pantry"),
    ("BAL", "Balcony"),
    ("BALC", "Balcony"),
    ("BSMT", "Basement"),
    ("REC", "Recreation Room"),
    ("OFF", "Office"),
    ("ENS", "En Suite"),
    ("WC", "WC"),
];

/// Multi-word phrases kept as written (title-cased).
const PHRASES: &[&str] = &[
    "HALF BATH",
    "POWDER ROOM",
    "WALK IN CLOSET",
    "MASTER BEDROOM",
    "PRIMARY BEDROOM",
    "LIVING ROOM",
    "DINING ROOM",
    "FAMILY ROOM",
    "GREAT ROOM",
];

/// Labels that are never room names.
const JUNK: &[&str] = &[
    "UP",
    "DN",
    "DOWN",
    "N",
    "S",
    "E",
    "W",
    "NORTH",
    "SCALE",
    "PLAN",
    "FLOOR PLAN",
    "DATE",
    "SHEET",
    "DRAWN",
    "REV",
    "TITLE",
    "NTS",
    "REF",
    "DW",
    "WH",
    "HVAC",
    "FURNACE",
    "OPEN",
    "OPEN TO BELOW",
    "ABOVE",
    "BELOW",
    "TYP",
    "SIM",
    "EQ",
    "CLR",
    "SECTION",
    "DETAIL",
    "ELEVATION",
    "SITE PLAN",
    "FIRST FLOOR",
    "SECOND FLOOR",
    "GROUND FLOOR",
    "ROOF",
];

/// Splits "BED2" into "BED 2".
fn split_alnum(tok: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut last_digit: Option<bool> = None;
    for ch in tok.chars() {
        let d = ch.is_ascii_digit();
        if let Some(ld) = last_digit {
            if ld != d && ch.is_alphanumeric() && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.push(ch);
        last_digit = Some(d);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn title_case(s: &str) -> String {
    s.split_whitespace()
        .map(|w| {
            let lw = w.to_lowercase();
            if matches!(lw.as_str(), "wc" | "tv" | "ii" | "iii") {
                return w.to_uppercase();
            }
            if matches!(lw.as_str(), "of" | "and" | "to" | "in") {
                return lw;
            }
            let mut c = lw.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// camelCase / snake_case to words: "livingRoom" -> "living Room".
fn decamel(s: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    for ch in s.chars() {
        if ch == '_' {
            out.push(' ');
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = ch.is_lowercase();
        out.push(ch);
    }
    out
}

/// True when `s` is mostly a dimension / measurement string.
pub fn is_dims_like(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    if parse_dims_ft(t).is_some() {
        return true;
    }
    let digits = t.chars().filter(|c| c.is_ascii_digit()).count();
    let letters = t.chars().filter(|c| c.is_alphabetic()).count();
    let has_mark = t.contains('\'') || t.contains('"') || t.contains('\u{2032}') || t.contains('\u{2033}');
    (digits > 0 && has_mark && letters <= 2)
        || (digits >= 2 && letters == 0 && (t.contains('x') || t.contains('X') || t.contains('\u{d7}')))
        || t.to_lowercase().ends_with("sq ft")
        || t.to_lowercase().ends_with("sqft")
        || t.to_lowercase().ends_with(" sf")
        || t.ends_with("m2")
        || t.ends_with("m\u{b2}")
}

/// Parses one length like `12'-6"`, `12' 6"`, `12'`, `150"`, `3.5m`, `350cm`, `3500mm`, `12.5ft`.
pub fn parse_length_ft(s: &str) -> Option<f64> {
    let t = s.trim().replace(['\u{2032}', '\u{2019}'], "'").replace(['\u{2033}', '\u{201d}'], "\"").replace("''", "\"");
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    for (suf, f) in [("mm", 1.0 / 304.8), ("cm", 1.0 / 30.48), ("ft", 1.0), ("in", 1.0 / 12.0), ("m", 3.280_84)] {
        if let Some(n) = lower.strip_suffix(suf) {
            if let Ok(v) = n.trim().parse::<f64>() {
                return Some(v * f);
            }
        }
    }
    if let Some(i) = t.find('\'') {
        let ft: f64 = t[..i].trim().parse().ok()?;
        let rest = t[i + 1..].trim().trim_start_matches('-').trim();
        if rest.is_empty() {
            return Some(ft);
        }
        let inch_s = rest.trim_end_matches('"').trim();
        let inch = parse_inches(inch_s)?;
        return Some(ft + inch / 12.0);
    }
    if let Some(n) = t.strip_suffix('"') {
        return parse_inches(n.trim()).map(|v| v / 12.0);
    }
    None
}

/// "6", "6.5", "6 1/2", "1/2".
fn parse_inches(s: &str) -> Option<f64> {
    if s.is_empty() {
        return Some(0.0);
    }
    let mut total = 0.0;
    for part in s.split_whitespace() {
        if let Some((a, b)) = part.split_once('/') {
            let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
            if b == 0.0 {
                return None;
            }
            total += a / b;
        } else {
            total += part.parse::<f64>().ok()?;
        }
    }
    Some(total)
}

/// Parses `12'-6" x 10'`, `12'6"X10'0"`, `3.5 x 4.2 m`, `3500 x 4200 mm` into feet.
/// Bare numbers without units return `None` (too ambiguous).
pub fn parse_dims_ft(s: &str) -> Option<(f64, f64)> {
    let t = s.trim().replace('\u{d7}', "x").replace(" by ", "x");
    let lower = t.to_lowercase();
    let idx = lower.find('x')?;
    let (a, b) = (t[..idx].trim(), t[idx + 1..].trim());
    // Shared unit suffix: "3.5 x 4.2 m".
    let unit = ["mm", "cm", "ft", "m"].iter().find(|u| b.to_lowercase().ends_with(*u)).copied();
    let la = parse_length_ft(a).or_else(|| unit.and_then(|u| parse_length_ft(&format!("{a}{u}"))))?;
    let lb = parse_length_ft(b)?;
    (la > 0.5 && lb > 0.5 && la < 500.0 && lb < 500.0).then_some((la, lb))
}

/// Cleans a raw label into a room name, or `None` when it is not a room name
/// (dimensions, "UP", sheet titles, bare numbers, ...).
pub fn normalize_room_name(raw: &str) -> Option<String> {
    let first = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    if is_dims_like(first) {
        return None;
    }
    let spaced = if first.chars().any(|c| c.is_lowercase()) && !first.contains(' ') { decamel(first) } else { first.to_string() };
    let cleaned: String = spaced.chars().map(|c| if c.is_alphanumeric() || c == '/' || c == '\'' || c == '&' { c } else { ' ' }).collect();
    let up = cleaned.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase();
    if up.is_empty()
        || up.chars().all(|c| c.is_ascii_digit() || c == ' ')
        || up.chars().filter(|c| c.is_alphabetic()).count() < 2 && !up.starts_with("WC")
    {
        return None;
    }
    if JUNK.contains(&up.as_str()) || up.starts_with("SCALE") || up.contains("FLOOR PLAN") || up.starts_with("SHEET") {
        return None;
    }
    if up.len() > 40 {
        return None;
    }
    if up.contains("1/2 BATH") || up == "HALF BATH" || up == "POWDER" {
        return Some("Half Bath".into());
    }
    for p in PHRASES {
        if up == *p || up.starts_with(&format!("{p} ")) {
            let rest = up[p.len()..].trim().trim_start_matches('#').trim();
            return Some(if rest.is_empty() { title_case(p) } else { format!("{} {}", title_case(p), title_case(rest)) });
        }
    }
    let mut toks: Vec<String> = Vec::new();
    for t in up.split(' ') {
        toks.extend(split_alnum(t));
    }
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i].as_str();
        // "MASTER BR" style.
        if (t == "MASTER" || t == "PRIMARY" || t == "MSTR") && i + 1 < toks.len() {
            if let Some((_, e)) = ABBREV.iter().find(|(k, _)| *k == toks[i + 1]) {
                let word = if t == "PRIMARY" { "Primary" } else { "Master" };
                let base = e.trim_start_matches("Primary ");
                out.push(format!("{word} {base}"));
                i += 2;
                continue;
            }
        }
        if i == 0 {
            if let Some((_, e)) = ABBREV.iter().find(|(k, _)| *k == t) {
                // "BR" alone is a room only if it is the whole label or followed by a number/qualifier.
                out.push((*e).to_string());
                if toks.get(1).is_some_and(|n| n == "ROOM") && e.ends_with("Room") {
                    i += 1;
                }
                i += 1;
                continue;
            }
        }
        let w = t.trim_start_matches('#');
        if !w.is_empty() {
            out.push(title_case(w));
        }
        i += 1;
    }
    let s = out.join(" ");
    (!s.is_empty()).then_some(s)
}

/// Guesses a coarse room kind from a (normalized or raw) name.
pub fn guess_kind(name: &str) -> Option<String> {
    let l = name.to_lowercase();
    let has = |ws: &[&str]| ws.iter().any(|w| l.contains(w));
    let k = if has(&[
        "bath",
        "wc",
        "powder",
        "toilet",
        "lavatory",
        "en suite",
        "ensuite",
        "shower",
        "restroom",
        "washroom",
        "baño",
        "bano",
        "salle de bain",
        "badezimmer",
    ]) || l == "bad"
    {
        "bathroom"
    } else if has(&["bedroom", "bed room", "nursery", "guest room", "sleeping", "dormitorio", "schlafzimmer", "chambre", "kids room"]) {
        "bedroom"
    } else if has(&["kitchen", "kitchenette", "cocina", "küche", "kuche", "cuisine"]) {
        "kitchen"
    } else if has(&["pantry", "larder"]) {
        "pantry"
    } else if has(&["dining", "comedor", "esszimmer"]) {
        "dining"
    } else if has(&[
        "living",
        "lounge",
        "great room",
        "family",
        "sitting",
        "salon",
        "wohnzimmer",
        "sala",
        "media room",
        "recreation",
        "rec room",
        "tv room",
    ]) || l.split_whitespace().any(|w| w == "den")
    {
        "living"
    } else if has(&["office", "study", "library", "workroom", "work room", "büro", "bureau"]) {
        "office"
    } else if has(&["closet", "wardrobe", "wic", "dressing"]) {
        "closet"
    } else if has(&["laundry", "mud", "washer"]) {
        "laundry"
    } else if has(&["garage", "carport", "workshop"]) {
        "garage"
    } else if has(&["hall", "corridor", "landing", "gallery", "passage"]) {
        "hallway"
    } else if has(&["stair"]) {
        "stairs"
    } else if has(&["entry", "foyer", "vestibule", "lobby", "entrance", "porch", "mudroom"]) {
        if has(&["porch"]) {
            "outdoor"
        } else {
            "entry"
        }
    } else if has(&["balcony", "patio", "deck", "terrace", "veranda", "yard", "garden"]) {
        "outdoor"
    } else if has(&["storage", "store", "attic", "shed"]) {
        "storage"
    } else if has(&["utility", "mechanical", "boiler", "furnace", "plant"]) {
        "utility"
    } else if has(&["basement", "cellar"]) {
        "basement"
    } else {
        return None;
    };
    Some(k.to_string())
}

/// A score for how much a cleaned label looks like a real room name.
pub fn name_score(name: &str) -> i32 {
    let mut s = 1;
    if guess_kind(name).is_some() {
        s += 10;
    }
    if name.split_whitespace().count() <= 3 {
        s += 1;
    }
    s
}

/// RoomPlan section labels and furniture categories to a room name.
pub fn roomplan_label(label: &str) -> Option<String> {
    let l = label.trim();
    if l.is_empty() || l.eq_ignore_ascii_case("unidentified") {
        return None;
    }
    normalize_room_name(&decamel(l))
}

/// Furniture category (RoomPlan vocabulary where possible) and a typical
/// height in feet, from a block / catalogue / object name.
pub fn furniture_category(name: &str) -> Option<(&'static str, f64)> {
    const T: &[(&str, &str, f64)] = &[
        ("BED", "bed", 2.0),
        ("CRIB", "bed", 3.0),
        ("SOFA", "sofa", 2.8),
        ("COUCH", "sofa", 2.8),
        ("SETTEE", "sofa", 2.8),
        ("SECTIONAL", "sofa", 2.8),
        ("TABLE", "table", 2.5),
        ("DESK", "table", 2.5),
        ("ARMCHAIR", "chair", 3.0),
        ("CHAIR", "chair", 3.0),
        ("STOOL", "chair", 2.5),
        ("TOILET", "toilet", 2.5),
        ("WC", "toilet", 2.5),
        ("SINK", "sink", 3.0),
        ("LAV", "sink", 3.0),
        ("BASIN", "sink", 3.0),
        ("VANITY", "sink", 3.0),
        ("BATHTUB", "bathtub", 1.8),
        ("TUB", "bathtub", 1.8),
        ("SHOWER", "shower", 7.0),
        ("FRIDGE", "refrigerator", 6.0),
        ("REFRIGERATOR", "refrigerator", 6.0),
        ("REF", "refrigerator", 6.0),
        ("RANGE", "stove", 3.0),
        ("STOVE", "stove", 3.0),
        ("COOKTOP", "stove", 3.0),
        ("OVEN", "oven", 3.0),
        ("DISHWASHER", "dishwasher", 2.8),
        ("DW", "dishwasher", 2.8),
        ("WASHER", "washerDryer", 3.0),
        ("DRYER", "washerDryer", 3.0),
        ("TV", "television", 2.0),
        ("TELEVISION", "television", 2.0),
        ("WARDROBE", "storage", 6.5),
        ("DRESSER", "storage", 3.0),
        ("NIGHTSTAND", "storage", 2.0),
        ("CABINET", "storage", 3.0),
        ("BOOKCASE", "storage", 6.0),
        ("BOOKSHELF", "storage", 6.0),
        ("SHELF", "storage", 6.0),
        ("SHELVES", "storage", 6.0),
        ("CHEST", "storage", 3.0),
        ("FIREPLACE", "fireplace", 3.5),
        ("PIANO", "piano", 4.0),
        ("STAIR", "stairs", 9.0),
    ];
    let up = name.to_uppercase();
    let toks: Vec<&str> = up.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect();
    for (pat, cat, h) in T {
        let hit = toks.iter().any(|t| {
            if pat.len() <= 3 {
                t == pat || (t.starts_with(pat) && t[pat.len()..].chars().all(|c| c.is_ascii_digit()))
            } else {
                t.starts_with(pat) || t.ends_with(pat)
            }
        });
        if hit {
            return Some((cat, *h));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(normalize_room_name("KITCHEN").as_deref(), Some("Kitchen"));
        assert_eq!(normalize_room_name("BR 2").as_deref(), Some("Bedroom 2"));
        assert_eq!(normalize_room_name("BED 2").as_deref(), Some("Bedroom 2"));
        assert_eq!(normalize_room_name("BED2").as_deref(), Some("Bedroom 2"));
        assert_eq!(normalize_room_name("BEDROOM #3").as_deref(), Some("Bedroom 3"));
        assert_eq!(normalize_room_name("MASTER BR").as_deref(), Some("Master Bedroom"));
        assert_eq!(normalize_room_name("LIVING ROOM").as_deref(), Some("Living Room"));
        assert_eq!(normalize_room_name("LR").as_deref(), Some("Living Room"));
        assert_eq!(normalize_room_name("livingRoom").as_deref(), Some("Living Room"));
        assert_eq!(normalize_room_name("W/D").as_deref(), Some("Laundry"));
        assert_eq!(normalize_room_name("WIC").as_deref(), Some("Walk-in Closet"));
        assert_eq!(normalize_room_name("12'-6\" x 10'"), None);
        assert_eq!(normalize_room_name("UP"), None);
        assert_eq!(normalize_room_name("101"), None);
        assert_eq!(normalize_room_name("SCALE 1/4\" = 1'-0\""), None);
    }

    #[test]
    fn furniture() {
        assert_eq!(furniture_category("TWIN_BED").map(|c| c.0), Some("bed"));
        assert_eq!(furniture_category("A-FURN-SOFA3").map(|c| c.0), Some("sofa"));
        assert_eq!(furniture_category("PREFAB"), None);
        assert_eq!(furniture_category("Double bed").map(|c| c.0), Some("bed"));
    }

    #[test]
    fn kinds() {
        assert_eq!(guess_kind("Bedroom 2").as_deref(), Some("bedroom"));
        assert_eq!(guess_kind("Primary Bathroom").as_deref(), Some("bathroom"));
        assert_eq!(guess_kind("Living Room").as_deref(), Some("living"));
        assert_eq!(guess_kind("Walk-in Closet").as_deref(), Some("closet"));
        assert_eq!(guess_kind("Zorb"), None);
    }

    #[test]
    fn dims() {
        let (a, b) = parse_dims_ft("12'-6\" x 10'").unwrap();
        assert!((a - 12.5).abs() < 1e-9 && (b - 10.0).abs() < 1e-9);
        let (a, b) = parse_dims_ft("12'6\"X10'0\"").unwrap();
        assert!((a - 12.5).abs() < 1e-9 && (b - 10.0).abs() < 1e-9);
        let (a, _) = parse_dims_ft("3.5 x 4.2 m").unwrap();
        assert!((a - 11.48).abs() < 0.01);
        assert!(parse_dims_ft("12 x 10").is_none());
        assert!(is_dims_like("12'-6\" x 10'"));
        assert!((parse_length_ft("13'-4 1/2\"").unwrap() - 13.375).abs() < 1e-9);
    }
}
