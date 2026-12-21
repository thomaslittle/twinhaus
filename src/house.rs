//! A house: several rooms, one of them open, plus a revision history.
//!
//! The house autosaves to `%APPDATA%\Twinhaus\house.json` after every change.
//! Meaningful changes (an agent batch, a finished drag, adding or renaming a
//! room, a restore) also write a snapshot to `history/`, so any earlier state
//! can be restored, and each agent batch can be undone on its own.  Named
//! versions ("Save this version") are pinned and never trimmed.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::home::Home;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct House {
    pub version: u32,
    pub name: String,
    pub rooms: Vec<Home>,
    #[serde(default)]
    pub active: usize,
}

impl House {
    pub fn with_room(room: Home) -> Self {
        Self { version: 2, name: "My home".into(), rooms: vec![room], active: 0 }
    }

    pub fn path() -> PathBuf {
        crate::app::data_dir().join("house.json")
    }

    /// The saved house, migrating a single-room `home.json` from the first
    /// Twinhaus builds when needed.
    pub fn load() -> Option<Self> {
        if let Ok(text) = std::fs::read_to_string(Self::path()) {
            if let Ok(mut h) = serde_json::from_str::<House>(&text) {
                if !h.rooms.is_empty() {
                    h.active = h.active.min(h.rooms.len() - 1);
                    return Some(h);
                }
            }
        }
        let legacy = Home::load()?;
        Some(Self::with_room(legacy))
    }

    pub fn save(&self) {
        write_json(&Self::path(), self);
    }

    pub fn from_file(path: &std::path::Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let h: House = serde_json::from_str(&text)
            .or_else(|_| serde_json::from_str::<Home>(&text).map(House::with_room))
            .map_err(|_| "That file isn't a Twinhaus house.".to_string())?;
        if h.rooms.is_empty() {
            return Err("That house has no rooms.".into());
        }
        Ok(h)
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        let n = name.trim().to_lowercase();
        self.rooms.iter().position(|r| r.name.to_lowercase() == n)
    }

    /// A room name that isn't taken yet ("Room 3", "Kitchen 2").
    pub fn fresh_name(&self, base: &str) -> String {
        if self.find(base).is_none() {
            return base.to_string();
        }
        (2..).map(|n| format!("{base} {n}")).find(|c| self.find(c).is_none()).unwrap()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Revision {
    pub id: u64,
    /// Unix seconds.
    pub at: u64,
    pub label: String,
    /// "agent", "you", "restore", "named" or "start".
    pub source: String,
    #[serde(default)]
    pub pinned: bool,
    pub rooms: usize,
    pub room: String,
}

pub struct History {
    dir: PathBuf,
    pub revisions: Vec<Revision>,
    next: u64,
}

/// Unpinned revisions kept on disk.
const KEEP: usize = 150;

impl History {
    pub fn open() -> Self {
        Self::open_at(crate::app::data_dir().join("history"))
    }

    pub fn open_at(dir: PathBuf) -> Self {
        let revisions: Vec<Revision> =
            std::fs::read_to_string(dir.join("index.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let next = revisions.iter().map(|r| r.id).max().unwrap_or(0) + 1;
        Self { dir, revisions, next }
    }

    pub fn latest(&self) -> Option<&Revision> {
        self.revisions.last()
    }

    /// Writes a snapshot of `house` and returns its id.
    pub fn record(&mut self, house: &House, label: impl Into<String>, source: &str) -> u64 {
        let label = label.into();
        if let Some(last) = self.revisions.last().cloned() {
            // Identical consecutive states collapse into one entry.
            if self.load(last.id).as_ref() == Some(house) && source != "named" {
                return last.id;
            }
            // A run of small hand edits within 90 s becomes one revision.
            if source == "you" && last.source == "you" && last.label == label && now().saturating_sub(last.at) < 90 {
                write_json(&self.dir.join(format!("{}.json", last.id)), house);
                if let Some(r) = self.revisions.last_mut() {
                    r.at = now();
                    r.rooms = house.rooms.len();
                }
                self.save_index();
                return last.id;
            }
        }
        let id = self.next;
        self.next += 1;
        let _ = std::fs::create_dir_all(&self.dir);
        write_json(&self.dir.join(format!("{id}.json")), house);
        self.revisions.push(Revision {
            id,
            at: now(),
            label,
            source: source.to_string(),
            pinned: source == "named",
            rooms: house.rooms.len(),
            room: house.rooms.get(house.active).map(|r| r.name.clone()).unwrap_or_default(),
        });
        self.trim();
        self.save_index();
        id
    }

    pub fn load(&self, id: u64) -> Option<House> {
        let text = std::fs::read_to_string(self.dir.join(format!("{id}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn trim(&mut self) {
        let unpinned = self.revisions.iter().filter(|r| !r.pinned).count();
        if unpinned <= KEEP {
            return;
        }
        let mut drop = unpinned - KEEP;
        let dir = self.dir.clone();
        self.revisions.retain(|r| {
            if drop > 0 && !r.pinned {
                drop -= 1;
                let _ = std::fs::remove_file(dir.join(format!("{}.json", r.id)));
                false
            } else {
                true
            }
        });
    }

    fn save_index(&self) {
        write_json(&self.dir.join("index.json"), &self.revisions);
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// "Just now", "12 min ago", "Today 14:32", "Mon 09:10", "Oct 3".
pub fn when(at: u64, now: u64) -> String {
    let d = now.saturating_sub(at);
    if d < 60 {
        return "Just now".into();
    }
    if d < 3600 {
        return format!("{} min ago", d / 60);
    }
    let local = |t: u64| {
        // Local offset is not available without a tz crate; Windows users see
        // UTC-relative wording only for older entries.
        let days = t / 86_400;
        let secs = t % 86_400;
        (days, secs / 3600, (secs % 3600) / 60)
    };
    let (day, h, m) = local(at);
    let (today, _, _) = local(now);
    if day == today {
        format!("{} h ago", d / 3600)
    } else if today - day < 7 {
        let names = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
        format!("{} {:02}:{:02}", names[(day % 7) as usize], h, m)
    } else {
        format!("{} days ago", today - day)
    }
}

fn write_json<T: Serialize>(path: &std::path::Path, value: &T) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(text) = serde_json::to_string_pretty(value) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}
