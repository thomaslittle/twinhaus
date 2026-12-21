//! Daylight that follows the real clock: the sun rises on one side of the
//! room, crosses behind it and sets warm on the other; at night a cool, dim
//! moon leaves the lamps to carry the room.  Modes pin a look instead.

use glam::Vec3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Daylight {
    /// Direction toward the light (unit), as the renderer expects.
    pub sun_dir: Vec3,
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    pub sky: Vec3,
    pub ground: Vec3,
}

impl Daylight {
    /// 0 with the sun up, 1 once it has set.
    pub fn darkness(&self) -> f32 {
        1.0 - smooth(self.sun_intensity / 2.5)
    }
}

impl Default for Daylight {
    /// The look the sample room was tuned for (late morning).
    fn default() -> Self {
        Self {
            sun_dir: Vec3::new(-0.34, 0.88, 0.42).normalize(),
            sun_color: [1.0, 0.86, 0.70],
            sun_intensity: 5.0,
            sky: DAY_SKY,
            ground: DAY_GROUND,
        }
    }
}

/// Daytime hemisphere light, a fifth of the sun on a white surface or so: a
/// room lit by its openings and by what bounces off the floor.
const DAY_SKY: Vec3 = Vec3::new(0.30, 0.34, 0.42);
const DAY_GROUND: Vec3 = Vec3::new(0.21, 0.17, 0.13);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Live,
    Day,
    Evening,
    Night,
}

impl Mode {
    pub fn parse(s: &str) -> Mode {
        match s {
            "day" => Mode::Day,
            "evening" => Mode::Evening,
            "night" => Mode::Night,
            _ => Mode::Live,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Mode::Live => "live",
            Mode::Day => "day",
            Mode::Evening => "evening",
            Mode::Night => "night",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Mode::Live => "Live",
            Mode::Day => "Day",
            Mode::Evening => "Golden hour",
            Mode::Night => "Night",
        }
    }
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Sunrise and sunset (local hours) for a day of the year, mid-latitudes.
pub fn sun_times(day_of_year: u32) -> (f32, f32) {
    // About ±1.6 h around 6:30 / 19:00 over the year (longest day in June).
    let season = ((day_of_year as f32 - 172.0) / 365.0 * std::f32::consts::TAU).cos();
    (6.6 - 1.2 * season, 18.6 + 1.6 * season)
}

/// The light for a local time of day (hours, 0..24).
pub fn at(hour: f32, day_of_year: u32) -> Daylight {
    let (rise, set) = sun_times(day_of_year);
    let day_len = set - rise;
    let t = (hour - rise) / day_len; // 0 at sunrise, 1 at sunset
    let night = Daylight {
        sun_dir: Vec3::new(0.25, 0.9, 0.35).normalize(),
        sun_color: [0.55, 0.66, 1.0],
        sun_intensity: 0.10,
        sky: Vec3::new(0.016, 0.019, 0.030),
        ground: Vec3::new(0.010, 0.009, 0.010),
    };
    if !(-0.06..=1.06).contains(&t) {
        return night;
    }
    // Arc: east (−x) at sunrise, high behind the room at noon, west (+x) at sunset.
    let tc = t.clamp(0.0, 1.0);
    let az = (tc - 0.5) * 2.6; // radians
    let summer = 1.0 - ((day_of_year as f32 - 172.0) / 365.0 * std::f32::consts::TAU).cos().mul_add(-0.5, 0.5) * 0.45;
    let elev = (tc * std::f32::consts::PI).sin() * 1.15 * summer + 0.05;
    let dir = Vec3::new(az.sin() * elev.cos(), elev.sin().max(0.08), 0.42 + 0.3 * az.cos() * elev.cos()).normalize();
    // Warm and low near the horizon, neutral at midday.
    let low = 1.0 - smooth((tc * std::f32::consts::PI).sin() / 0.45);
    let color = mix3([1.0, 0.92, 0.82], [1.0, 0.52, 0.26], low);
    // Fade in and out across dawn and dusk.
    let edge = smooth((t + 0.06) / 0.12).min(smooth((1.06 - t) / 0.12));
    let day = Daylight {
        sun_dir: dir,
        sun_color: color,
        sun_intensity: 5.2 - 2.2 * low,
        sky: DAY_SKY.lerp(Vec3::new(0.26, 0.17, 0.15), low),
        ground: DAY_GROUND,
    };
    blend(night, day, edge)
}

fn blend(a: Daylight, b: Daylight, t: f32) -> Daylight {
    Daylight {
        sun_dir: a.sun_dir.lerp(b.sun_dir, t).normalize(),
        sun_color: mix3(a.sun_color, b.sun_color, t),
        sun_intensity: a.sun_intensity + (b.sun_intensity - a.sun_intensity) * t,
        sky: a.sky.lerp(b.sky, t),
        ground: a.ground.lerp(b.ground, t),
    }
}

pub fn for_mode(mode: Mode) -> Daylight {
    match mode {
        Mode::Live => {
            let (h, d) = local_time();
            at(h, d)
        }
        Mode::Day => Daylight::default(),
        Mode::Evening => at(sun_times(172).1 - 0.6, 172),
        Mode::Night => at(1.0, 172),
    }
}

/// Local time as (hour with fraction, day of year).
pub fn local_time() -> (f32, u32) {
    #[cfg(target_os = "windows")]
    unsafe {
        let t = windows::Win32::System::SystemInformation::GetLocalTime();
        let cum = [0u32, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let day = cum[(t.wMonth.clamp(1, 12) - 1) as usize] + t.wDay as u32;
        return (t.wHour as f32 + t.wMinute as f32 / 60.0, day);
    }
    #[allow(unreachable_code)]
    (12.0, 172)
}

/// "7:42 PM" for the panel.
pub fn clock_label() -> String {
    let (h, _) = local_time();
    let hh = h.floor() as u32;
    let mm = ((h - h.floor()) * 60.0).round() as u32 % 60;
    let (h12, ampm) = match hh {
        0 => (12, "AM"),
        1..=11 => (hh, "AM"),
        12 => (12, "PM"),
        _ => (hh - 12, "PM"),
    };
    format!("{h12}:{mm:02} {ampm}")
}
