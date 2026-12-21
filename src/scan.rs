//! LAN discovery of smart-home devices via SSDP (UPnP/DIAL) and mDNS (DNS-SD).
//!
//! Entry point: [`scan`]. Everything is local-network only (multicast queries plus
//! HTTP fetches of UPnP description XML from private LAN addresses); no cloud calls.
//! Dependencies: `serde`, `ureq` 2, `mdns-sd`, std.

use std::collections::HashMap;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Coarse device category used by the app for icons and grouping.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    HueBridge,
    Light,
    Speaker,
    Tv,
    Streamer,
    SmartDisplay,
    Hub,
    Printer,
    Router,
    Camera,
    Plug,
    Computer,
    Other,
}

impl DeviceKind {
    /// Singular human label, e.g. "Hue bridge".
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::HueBridge => "Hue bridge",
            DeviceKind::Light => "Light",
            DeviceKind::Speaker => "Speaker",
            DeviceKind::Tv => "TV",
            DeviceKind::Streamer => "Streaming device",
            DeviceKind::SmartDisplay => "Smart display",
            DeviceKind::Hub => "Smart-home hub",
            DeviceKind::Printer => "Printer",
            DeviceKind::Router => "Router",
            DeviceKind::Camera => "Camera",
            DeviceKind::Plug => "Smart plug",
            DeviceKind::Computer => "Computer",
            DeviceKind::Other => "Other device",
        }
    }

    /// Plural human label, e.g. "Hue bridges".
    pub fn plural(self) -> &'static str {
        match self {
            DeviceKind::HueBridge => "Hue bridges",
            DeviceKind::Light => "Lights",
            DeviceKind::Speaker => "Speakers",
            DeviceKind::Tv => "TVs",
            DeviceKind::Streamer => "Streaming devices",
            DeviceKind::SmartDisplay => "Smart displays",
            DeviceKind::Hub => "Smart-home hubs",
            DeviceKind::Printer => "Printers",
            DeviceKind::Router => "Routers",
            DeviceKind::Camera => "Cameras",
            DeviceKind::Plug => "Smart plugs",
            DeviceKind::Computer => "Computers",
            DeviceKind::Other => "Other devices",
        }
    }

    /// Display order: real smart-home devices first, infrastructure last.
    fn order(self) -> u8 {
        match self {
            DeviceKind::HueBridge => 0,
            DeviceKind::Light => 1,
            DeviceKind::Speaker => 2,
            DeviceKind::Tv => 3,
            DeviceKind::Streamer => 4,
            DeviceKind::SmartDisplay => 5,
            DeviceKind::Hub => 6,
            DeviceKind::Plug => 7,
            DeviceKind::Camera => 8,
            DeviceKind::Printer => 9,
            DeviceKind::Other => 10,
            DeviceKind::Router => 11,
            DeviceKind::Computer => 12,
        }
    }

    /// Tie-break when two observations of one device disagree with equal confidence.
    fn specificity(self) -> u8 {
        match self {
            DeviceKind::HueBridge => 12,
            DeviceKind::Light => 11,
            DeviceKind::Tv | DeviceKind::SmartDisplay => 10,
            DeviceKind::Speaker => 9,
            DeviceKind::Streamer | DeviceKind::Plug | DeviceKind::Camera => 8,
            DeviceKind::Hub => 7,
            DeviceKind::Printer => 6,
            DeviceKind::Other => 3,
            DeviceKind::Router => 2,
            DeviceKind::Computer => 1,
        }
    }
}

/// One discovered physical device (several services/IPs of the same device are merged).
#[derive(Clone, Debug, Serialize)]
pub struct FoundDevice {
    /// Stable de-dup key: `lan:<ip>` when an address is known, else a source key
    /// (`ssdp:<uuid>` / `mdns:<fullname>`). Fixed at first sighting.
    pub id: String,
    pub kind: DeviceKind,
    /// Best human name seen (cast `fn`, Sonos room, UPnP friendlyName, mDNS instance).
    pub name: String,
    pub model: Option<String>,
    pub vendor: Option<String>,
    /// Preferred address (private IPv4 if any, else IPv6).
    pub ip: Option<String>,
    /// Source of the observation that decided `kind`: "ssdp" | "mdns".
    pub source: &'static str,
    /// Service/type that decided `kind`, e.g. "_googlecast._tcp" or a UPnP deviceType/ST.
    pub service: Option<String>,
}

/// Blocking. Streams each newly found (de-duplicated) device to `on_found` as soon as it is
/// classified, and returns the full list. Must return within `timeout` + ~1 s, never hang,
/// never panic, and tolerate no network / blocked multicast (just return what it has).
///
/// The returned list is merged/enriched (a device streamed early may have gained a better
/// name or kind by the end; its `id` is unchanged) and sorted with real smart-home devices
/// first and routers/computers last.
pub fn scan(timeout: Duration, mut on_found: impl FnMut(&FoundDevice) + Send) -> Vec<FoundDevice> {
    let start = Instant::now();
    let deadline = start + timeout;
    // In-flight description fetches may finish up to ~0.9 s late; never wait longer than this.
    let hard_cap = deadline + Duration::from_millis(1000);
    let own_ip = primary_ipv4();
    let own_host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .map(|h| format!("{}.", h.to_ascii_lowercase()))
        .filter(|h| h.len() > 1);

    let (tx, rx) = mpsc::channel::<Obs>();
    {
        let tx = tx.clone();
        spawn(move || ssdp_scan(start, deadline, tx));
    }
    {
        let tx = tx.clone();
        spawn(move || mdns_scan(deadline, tx));
    }
    drop(tx);

    let mut merger = Merger::default();
    loop {
        let now = Instant::now();
        if now >= hard_cap {
            break;
        }
        match rx.recv_timeout(hard_cap - now) {
            Ok(mut obs) => {
                let own = (own_ip.is_some() && obs.dev.ip.as_deref() == own_ip.as_deref())
                    || matches!((&obs.host, &own_host), (Some(h), Some(o)) if h.starts_with(o.as_str()));
                if own {
                    // Anything answering from this machine (Spotify, Windows media sharing...)
                    obs.dev.kind = DeviceKind::Computer;
                    obs.conf = 9;
                    let host = obs.host.as_deref().map(|h| h.trim_end_matches('.').trim_end_matches(".local"));
                    obs.dev.name = match host {
                        Some(h) if !h.is_empty() => format!("This computer ({})", h.to_ascii_uppercase()),
                        _ => "This computer".to_string(),
                    };
                    obs.name_score = 9;
                    if let Some(ip) = &own_ip {
                        obs.dev.ip = Some(ip.clone());
                    }
                }
                if let Some(dev) = merger.add(obs) {
                    on_found(&dev);
                }
            }
            Err(_) => break, // timeout or all producers finished
        }
    }
    merger.finish()
}

// ---------------------------------------------------------------------------------------
// Merging
// ---------------------------------------------------------------------------------------

/// A single classified sighting from one service/response.
struct Obs {
    dev: FoundDevice,
    /// Confidence of `dev.kind` (0 = guess, 4 = explicit model/service match, 9 = forced).
    conf: u8,
    /// Quality of `dev.name` (0 = fallback, 5 = user-assigned room/cast name).
    name_score: u8,
    /// Source-specific key (uuid / mDNS fullname) and mDNS hostname, for merging.
    src_key: String,
    host: Option<String>,
    /// Every address the device announced (multi-homed devices merge across NICs).
    alt_ips: Vec<String>,
}

struct Entry {
    dev: FoundDevice,
    conf: u8,
    name_score: u8,
}

const GENERIC_HOSTS: &[&str] =
    &["android.local.", "localhost.local.", "linux.local.", "raspberrypi.local.", "esp32.local.", "esp8266.local."];

#[derive(Default)]
struct Merger {
    entries: Vec<Entry>,
    keys: HashMap<String, usize>,
}

impl Merger {
    /// Merges an observation; returns the device if it is new (to be streamed).
    fn add(&mut self, obs: Obs) -> Option<FoundDevice> {
        let mut keys = vec![obs.src_key.clone()];
        if let Some(ip) = &obs.dev.ip {
            keys.push(format!("ip:{ip}"));
        }
        keys.extend(obs.alt_ips.iter().map(|ip| format!("ip:{ip}")));
        // mDNS hostnames join IPv6-only records (Matter/Thread) to their IPv4 twin. Generic
        // defaults ("Android.local.") are shared by unrelated devices, so they never merge.
        let host_key = obs.host.as_deref().filter(|h| !GENERIC_HOSTS.contains(h)).map(|h| format!("host:{h}"));
        let has_v4 = obs.alt_ips.iter().chain(&obs.dev.ip).any(|ip| ip.parse::<Ipv4Addr>().is_ok());
        let existing = keys.iter().chain(host_key.iter().filter(|_| !has_v4)).find_map(|k| self.keys.get(k).copied());
        keys.extend(host_key);
        let (idx, new) = match existing {
            Some(i) => {
                merge_into(&mut self.entries[i], obs);
                (i, false)
            }
            None => {
                let mut dev = obs.dev;
                dev.id = match &dev.ip {
                    Some(ip) => format!("lan:{ip}"),
                    None => obs.src_key.clone(),
                };
                self.entries.push(Entry { dev, conf: obs.conf, name_score: obs.name_score });
                (self.entries.len() - 1, true)
            }
        };
        // Register keys (including a possibly upgraded IP) for future merges.
        if let Some(ip) = self.entries[idx].dev.ip.clone() {
            keys.push(format!("ip:{ip}"));
        }
        for k in keys {
            self.keys.entry(k).or_insert(idx);
        }
        new.then(|| self.entries[idx].dev.clone())
    }

    fn finish(self) -> Vec<FoundDevice> {
        let mut out: Vec<FoundDevice> = self.entries.into_iter().map(|e| e.dev).collect();
        out.sort_by(|a, b| a.kind.order().cmp(&b.kind.order()).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }
}

fn merge_into(e: &mut Entry, o: Obs) {
    let d = &mut e.dev;
    let better_kind = o.conf > e.conf || (o.conf == e.conf && o.dev.kind.specificity() > d.kind.specificity());
    if better_kind {
        d.kind = o.dev.kind;
        d.source = o.dev.source;
        e.conf = o.conf;
        if o.dev.service.is_some() {
            d.service = o.dev.service.clone();
        }
        if o.dev.model.is_some() {
            d.model = o.dev.model.clone();
        }
    }
    if o.name_score > e.name_score {
        d.name = o.dev.name.clone();
        e.name_score = o.name_score;
    }
    if d.model.is_none() {
        d.model = o.dev.model;
    }
    if d.vendor.is_none() {
        d.vendor = o.dev.vendor;
    }
    if d.service.is_none() {
        d.service = o.dev.service;
    }
    let is_v4 = |s: &Option<String>| s.as_deref().is_some_and(|s| s.parse::<Ipv4Addr>().is_ok());
    if o.dev.ip.is_some() && (d.ip.is_none() || (!is_v4(&d.ip) && is_v4(&o.dev.ip))) {
        d.ip = o.dev.ip;
    }
}

// ---------------------------------------------------------------------------------------
// Classification
// ---------------------------------------------------------------------------------------

/// Classify from a service type (mDNS type or "ssdp"), lowercased evidence text and
/// optional HomeKit category. Returns `None` for things that are not devices (cast groups).
fn classify(svc: &str, hay: &str, hap_ci: Option<u32>) -> Option<(DeviceKind, u8)> {
    use DeviceKind::*;
    let has = |w: &[&str]| w.iter().any(|w| hay.contains(w));
    let tokens: Vec<&str> = hay.split(|c: char| !c.is_ascii_alphanumeric()).collect();
    let tok = |w: &[&str]| tokens.iter().any(|t| w.contains(t));
    let tvish = || {
        tok(&["tv", "television", "oled", "qled", "uhd", "androidtv"])
            || has(&["webos", "tizen", "bravia", "viera", "aquos", "smarttv", "smart tv"])
    };

    // 1. Service-type driven rules (strongest signal).
    match svc {
        "_hue._tcp" => return Some((HueBridge, 4)),
        "_googlecast._tcp" => {
            if has(&["cast group", "group"]) && !has(&["hub", "chromecast"]) {
                return None;
            }
            return Some(if has(&["hub", "display", "show"]) {
                (SmartDisplay, 4)
            } else if has(&["chromecast", "google tv streamer", "streamer", "shield"]) {
                (Streamer, 4)
            } else if tvish() {
                (Tv, 4)
            } else if has(&["mini", "home", "audio", "speaker", "soundbar", "max"]) {
                (Speaker, 4)
            } else {
                generic(hay, &tokens).map(|(k, _)| (k, 3)).unwrap_or((Streamer, 2))
            });
        }
        "_sonos._tcp" => return Some((Speaker, 4)),
        "_elg._tcp" | "_nanoleafapi._tcp" | "_wled._tcp" => return Some((Light, 4)),
        "_axis-video._tcp" => return Some((Camera, 4)),
        "_ipp._tcp" | "_ipps._tcp" | "_printer._tcp" | "_pdl-datastream._tcp" => return Some((Printer, 4)),
        "_home-assistant._tcp" => return Some((Hub, 4)),
        "_shelly._tcp" => {
            return Some(if has(&["bulb", "duo", "rgbw", "dimmer", "vintage", "shdm", "shbduo", "shcb", "light"]) {
                (Light, 4)
            } else {
                (Plug, 3)
            })
        }
        "_hap._tcp" => {
            if let Some(r) = generic(hay, &tokens).filter(|r| r.1 >= 4) {
                return Some(r); // e.g. Hue bridge's HomeKit face (md=BSB002)
            }
            let by_ci = match hap_ci {
                Some(2) => Some(Hub),
                Some(5) => Some(Light),
                Some(7) | Some(8) | Some(15) => Some(Plug),
                Some(17) | Some(18) => Some(Camera),
                Some(26) | Some(34) => Some(Speaker),
                Some(31) => Some(Tv),
                Some(35) | Some(36) => Some(Streamer),
                Some(33) => Some(Router),
                _ => None,
            };
            if let Some(k) = by_ci {
                return Some((k, 3));
            }
            return Some(generic(hay, &tokens).unwrap_or((Other, 1)));
        }
        "_amzn-wplay._tcp" => return Some(if tvish() && !has(&["stick", "cube"]) { (Tv, 3) } else { (Streamer, 3) }),
        "_roku._tcp" => return Some(if tvish() { (Tv, 4) } else { (Streamer, 4) }),
        "_androidtvremote2._tcp" => return Some(generic(hay, &tokens).unwrap_or((Tv, 2))),
        "_airplay._tcp" | "_raop._tcp" => {
            if has(&["appletv"]) {
                return Some((Streamer, 4));
            }
            if has(&["audioaccessory", "homepod"]) {
                return Some((Speaker, 4));
            }
            if has(&["macbook", "imac", "macmini", "macpro", "mac1", "mac14", "mac15", "mac16"]) {
                return Some((Computer, 3));
            }
            return Some(generic(hay, &tokens).unwrap_or((Speaker, 1)));
        }
        "_spotify-connect._tcp" => return Some(generic(hay, &tokens).unwrap_or((Speaker, 1))),
        "_esphomelib._tcp" => return Some(generic(hay, &tokens).unwrap_or((Other, 1))),
        "_matter._tcp" | "_matterc._udp" => return Some(generic(hay, &tokens).unwrap_or((Hub, 1))),
        "_smb._tcp" | "_workstation._tcp" => {
            return Some(match generic(hay, &tokens) {
                Some((k, c)) if k != Speaker => (k, c.min(2)),
                _ => (Computer, 1),
            })
        }
        _ => {}
    }

    // 2. Keyword rules (SSDP description, SERVER header, names).
    if let Some(r) = generic(hay, &tokens) {
        return Some(r);
    }
    // 3. Weak protocol fallbacks.
    Some(if has(&["dial-multiscreen", "tvdevice"]) {
        (Tv, 1)
    } else if has(&["mediarenderer"]) {
        (Speaker, 1)
    } else if has(&["mediaserver"]) {
        (Computer, 1)
    } else {
        (Other, 0)
    })
}

/// Keyword classifier over lowercased evidence. Order matters (most specific first).
fn generic(hay: &str, tokens: &[&str]) -> Option<(DeviceKind, u8)> {
    use DeviceKind::*;
    let has = |w: &[&str]| w.iter().any(|w| hay.contains(w));
    let tok = |w: &[&str]| tokens.iter().any(|t| w.contains(t));
    let tvish = tok(&["tv", "television", "oled", "qled", "uhd", "androidtv"])
        || has(&["webos", "tizen", "bravia", "viera", "aquos", "smarttv", "smart tv"]);
    let av_ctx = has(&["dial-multiscreen", "mediarenderer", "tvdevice", "dial"]);

    if has(&["ipbridge", "hue bridge", "huebridge", "bsb00"]) || (has(&["philips", "signify"]) && has(&["hue"])) {
        return Some((HueBridge, 4));
    }
    if has(&["printer", "laserjet", "officejet", "deskjet", "envy photo"]) {
        return Some((Printer, 3));
    }
    if has(&["camera", "onvif", "ipcam", "ip cam", "doorbell", "hikvision", "dahua", "reolink", "wyze", "arlo", "eufy"])
        || tok(&["nvr", "dvr"])
    {
        return Some((Camera, 3));
    }
    if has(&["sonos"]) {
        return Some((Speaker, 4));
    }
    if has(&["roku"]) {
        return Some(if tvish { (Tv, 4) } else { (Streamer, 4) });
    }
    // Brand-specific TV lines beat "Chromecast" in a SERVER header (Android/Google TVs).
    if has(&["webos", "tizen", "bravia", "viera", "aquos", "smarttv", "smart tv"]) {
        return Some((Tv, 4));
    }
    if has(&["nest hub", "home hub", "echo show", "smart display", "facebook portal"]) {
        return Some((SmartDisplay, 3));
    }
    if has(&[
        "chromecast",
        "google tv streamer",
        "fire tv stick",
        "fire tv cube",
        "firetv stick",
        "shield",
        "apple tv",
        "appletv",
        "streaming",
    ]) {
        return Some((Streamer, 3));
    }
    if tok(&["xbox", "playstation", "nintendo", "ps4", "ps5"]) {
        return Some((Other, 3));
    }
    if has(&["soundbar", "sound bar", "speaker", "homepod", "audioaccessory", "nest audio", "nest mini", "google home"]) {
        return Some((Speaker, 3));
    }
    if tvish {
        return Some((Tv, 3));
    }
    if has(&[
        "bose",
        "denon",
        "heos",
        "marantz",
        "musiccast",
        "bluesound",
        "bang & olufsen",
        "beoplay",
        "harman",
        "jbl",
        "amazon echo",
        "audio",
    ]) || tok(&["echo", "yamaha", "avr", "receiver"])
    {
        return Some((Speaker, 3));
    }
    if av_ctx
        && (has(&[
            "lg electronics",
            "samsung",
            "sony",
            "vizio",
            "hisense",
            "panasonic",
            "sharp",
            "philips",
            "toshiba",
            "tp vision",
            "skyworth",
        ]) || tok(&["lg", "lge", "tcl"]))
    {
        return Some((Tv, 3));
    }
    if has(&[
        "home assistant",
        "homeassistant",
        "smartthings",
        "hubitat",
        "homey",
        "homebridge",
        "dirigera",
        "tradfri",
        "zigbee",
        "z-wave",
        "zwave",
        "deconz",
        "conbee",
        "aqara hub",
        "matter bridge",
    ]) || tok(&["hub", "bridge"])
    {
        return Some((Hub, 3));
    }
    if has(&["light", "lamp", "bulb", "nanoleaf", "lifx", "govee", "yeelight", "elgato", "wled", "led strip", "ledstrip", "hue "])
        || tok(&["wiz"])
    {
        return Some((Light, 3));
    }
    if has(&["plug", "outlet", "socket", "kasa", "shelly", "tasmota", "smart switch", "meross", "wemo", "tapo p"])
        || tokens
            .iter()
            .any(|t| t.starts_with("hs1") || t.starts_with("kp1") || t.starts_with("kp4") || t.starts_with("ep10") || t.starts_with("ep25"))
    {
        return Some((Plug, 3));
    }
    if has(&[
        "internetgatewaydevice",
        "wandevice",
        "wanconnectiondevice",
        "router",
        "fritz!box",
        "fritzbox",
        "access point",
        "eero",
        "orbi",
        "unifi",
        "ubiquiti",
        "airport base",
        "mesh wi",
        "gateway",
    ]) || tok(&["deco", "ap"])
    {
        return Some((Router, 2));
    }
    if has(&["windows", "microsoft", "synology", "diskstation", "qnap", "macbook", "imac", "workstation", "plex media server"])
        || tok(&["nas"])
    {
        return Some((Computer, 1));
    }
    None
}

// ---------------------------------------------------------------------------------------
// SSDP
// ---------------------------------------------------------------------------------------

const SSDP_ADDR: &str = "239.255.255.250:1900";
const SSDP_TARGETS: &[&str] =
    &["ssdp:all", "upnp:rootdevice", "urn:dial-multiscreen-org:service:dial:1", "urn:schemas-upnp-org:device:MediaRenderer:1", "roku:ecp"];
const MAX_FETCHES: usize = 24;
const MAX_FETCHES_PER_HOST: u8 = 2;
const MAX_IN_FLIGHT: usize = 8;

/// One unique LOCATION seen in M-SEARCH responses.
struct Loc {
    url: String,
    ip: String,
    sts: Vec<String>,
    server: String,
    usn: String,
    low_prio: bool,
    launched: bool,
}

/// Header-level facts handed to a fetch worker.
#[derive(Clone)]
struct SsdpHead {
    url: String,
    ip: String,
    sts: Vec<String>,
    server: String,
    usn: String,
}

fn ssdp_scan(start: Instant, deadline: Instant, tx: mpsc::Sender<Obs>) {
    // Windows sends multicast from an INADDR_ANY socket out of the lowest-metric multicast
    // route, which is often a virtual adapter (VirtualBox/Hyper-V/WSL). A socket bound to the
    // primary LAN address goes out the right NIC; keep the ANY socket as a fallback.
    let mut binds = vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED)];
    if let Some(ip) = primary_ipv4().and_then(|s| s.parse::<IpAddr>().ok()) {
        binds.insert(0, ip);
    }
    let socks: Vec<UdpSocket> = binds
        .into_iter()
        .filter_map(|ip| UdpSocket::bind((ip, 0)).ok())
        .inspect(|s| {
            let _ = s.set_multicast_ttl_v4(2);
            let _ = s.set_read_timeout(Some(Duration::from_millis(25)));
        })
        .collect();
    if socks.is_empty() {
        return;
    }
    let Ok(dest) = SSDP_ADDR.parse::<SocketAddr>() else { return };

    let timeout = deadline.saturating_duration_since(start);
    let second_round = start + (timeout / 3).min(Duration::from_millis(1000));
    let low_prio_after = start + (timeout / 2).min(Duration::from_millis(1500));
    let stop_launching = deadline.checked_sub(Duration::from_millis(250)).unwrap_or(deadline);

    let send_round = || {
        for (sock, st) in socks.iter().flat_map(|s| SSDP_TARGETS.iter().map(move |t| (s, t))) {
            let msg = format!(
                "M-SEARCH * HTTP/1.1\r\nHOST: {SSDP_ADDR}\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {st}\r\nUSER-AGENT: Windows/10 UPnP/1.1 Twinhaus/1.0\r\n\r\n"
            );
            let _ = sock.send_to(msg.as_bytes(), dest);
        }
    };
    send_round();
    let mut sent_second = false;

    let mut locs: Vec<Loc> = Vec::new();
    let mut by_url: HashMap<String, usize> = HashMap::new();
    let mut per_host: HashMap<String, u8> = HashMap::new();
    let in_flight = Arc::new(AtomicUsize::new(0));
    let mut launched_total = 0usize;
    let mut buf = [0u8; 8192];

    while Instant::now() < deadline {
        if !sent_second && Instant::now() >= second_round {
            send_round();
            sent_second = true;
        }
        // Errors (incl. Windows WSAECONNRESET from ICMP) are just ignored.
        let mut packets = Vec::new();
        for sock in &socks {
            if let Ok((n, from)) = sock.recv_from(&mut buf) {
                packets.push((buf[..n].to_vec(), from));
            }
        }
        for (data, from) in packets {
            if let Some(h) = parse_ssdp(&data) {
                let ip = from.ip().to_string();
                if let Some(url) = h.get("location").filter(|u| location_ok(u, from.ip())) {
                    let st = h.get("st").or_else(|| h.get("nt")).cloned().unwrap_or_default();
                    let server = h.get("server").cloned().unwrap_or_default();
                    let usn = h.get("usn").cloned().unwrap_or_default();
                    match by_url.get(url) {
                        Some(&i) => {
                            if !locs[i].sts.contains(&st) {
                                locs[i].sts.push(st);
                            }
                        }
                        None => {
                            let l = format!("{st} {server} {usn}").to_lowercase();
                            let low_prio = l.contains("windows")
                                || l.contains("microsoft")
                                || l.contains("internetgatewaydevice")
                                || l.contains("wandevice")
                                || l.contains("wfadevice");
                            by_url.insert(url.clone(), locs.len());
                            locs.push(Loc { url: url.clone(), ip, sts: vec![st], server, usn, low_prio, launched: false });
                        }
                    }
                }
            }
        }

        // Launch description fetches: high priority first, bounded concurrency and budget.
        let now = Instant::now();
        if now < stop_launching {
            let allow_low = now >= low_prio_after;
            let mut order: Vec<usize> = (0..locs.len()).filter(|&i| !locs[i].launched && (allow_low || !locs[i].low_prio)).collect();
            order.sort_by_key(|&i| locs[i].low_prio);
            for i in order {
                if launched_total >= MAX_FETCHES || in_flight.load(Ordering::SeqCst) >= MAX_IN_FLIGHT {
                    break;
                }
                let count = per_host.entry(locs[i].ip.clone()).or_insert(0);
                if *count >= MAX_FETCHES_PER_HOST {
                    locs[i].launched = true; // host already covered
                    continue;
                }
                *count += 1;
                locs[i].launched = true;
                launched_total += 1;
                let head = SsdpHead {
                    url: locs[i].url.clone(),
                    ip: locs[i].ip.clone(),
                    sts: locs[i].sts.clone(),
                    server: locs[i].server.clone(),
                    usn: locs[i].usn.clone(),
                };
                let tx = tx.clone();
                let flight = in_flight.clone();
                flight.fetch_add(1, Ordering::SeqCst);
                let ok = spawn(move || {
                    let t = deadline
                        .checked_add(Duration::from_millis(900))
                        .map(|d| d.saturating_duration_since(Instant::now()))
                        .unwrap_or_default()
                        .clamp(Duration::from_millis(200), Duration::from_millis(1500));
                    let desc = fetch_description(&head.url, t);
                    let _ = tx.send(ssdp_obs(&head, desc.as_ref()));
                    flight.fetch_sub(1, Ordering::SeqCst);
                });
                if !ok {
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                }
            }
        }
    }

    // Hosts we never fetched (budget/time): report from headers alone.
    for l in &locs {
        if per_host.contains_key(&l.ip) {
            continue;
        }
        per_host.insert(l.ip.clone(), 0);
        let head = SsdpHead { url: l.url.clone(), ip: l.ip.clone(), sts: l.sts.clone(), server: l.server.clone(), usn: l.usn.clone() };
        let _ = tx.send(ssdp_obs(&head, None));
    }
}

/// Parses an SSDP response/notify into lowercase-keyed headers.
fn parse_ssdp(data: &[u8]) -> Option<HashMap<String, String>> {
    let text = String::from_utf8_lossy(data);
    let mut lines = text.lines();
    let first = lines.next()?.to_ascii_uppercase();
    if !(first.starts_with("HTTP/1.1 200") || first.starts_with("NOTIFY")) {
        return None;
    }
    let mut h = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            h.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Some(h)
}

/// Only fetch plain-HTTP descriptions hosted on the responder or a private LAN address.
fn location_ok(url: &str, from: IpAddr) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    let host = rest.split(['/', ':']).next().unwrap_or("");
    match host.parse::<IpAddr>() {
        Ok(ip) if ip == from => true,
        Ok(IpAddr::V4(v4)) => v4.is_private() || v4.is_link_local(),
        _ => false,
    }
}

/// Fields extracted from a UPnP device description.
struct Desc {
    friendly: Option<String>,
    room: Option<String>,
    manufacturer: Option<String>,
    model_name: Option<String>,
    model_desc: Option<String>,
    device_type: Option<String>,
    udn: Option<String>,
    dial: bool,
    has_dial_service: bool,
}

fn fetch_description(url: &str, timeout: Duration) -> Option<Desc> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(timeout)).max_redirects(0).build().into();
    let resp = agent.get(url).call().ok()?;
    let dial = resp.headers().get("Application-URL").is_some();
    let mut body = String::new();
    resp.into_body().into_reader().take(256 * 1024).read_to_string(&mut body).ok()?;
    Some(Desc {
        friendly: tag(&body, "friendlyName"),
        room: tag(&body, "roomName"),
        manufacturer: tag(&body, "manufacturer"),
        model_name: tag(&body, "modelName"),
        model_desc: tag(&body, "modelDescription"),
        device_type: tag(&body, "deviceType"),
        udn: tag(&body, "UDN"),
        dial,
        has_dial_service: body.contains("dial-multiscreen"),
    })
}

/// First `<name>…</name>` (also `<ns:name>`) value, entity-decoded and trimmed.
fn tag(xml: &str, name: &str) -> Option<String> {
    let mut search = 0;
    while let Some(rel) = xml[search..].find(name) {
        let pos = search + rel;
        search = pos + name.len();
        // Must be an opening tag: preceded by '<' or "<prefix:", followed by '>' or ' '.
        let before = &xml[..pos];
        let lt = before.rfind('<')?;
        let between = &before[lt + 1..];
        if between.starts_with('/') || !(between.is_empty() || between.ends_with(':')) {
            continue;
        }
        let after = &xml[search..];
        let gt = after.find('>')?;
        if !(after.starts_with('>') || after.starts_with(' ')) || after[..gt].ends_with('/') {
            continue;
        }
        let content = &after[gt + 1..];
        let end = content.find("</")?;
        let v = decode_entities(content[..end].trim());
        return (!v.is_empty()).then_some(v);
    }
    None
}

fn decode_entities(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'").replace("&amp;", "&")
}

fn ssdp_obs(h: &SsdpHead, d: Option<&Desc>) -> Obs {
    let mut parts: Vec<&str> = vec![&h.server, &h.usn];
    parts.extend(h.sts.iter().map(String::as_str));
    if let Some(d) = d {
        for v in [&d.friendly, &d.manufacturer, &d.model_name, &d.model_desc, &d.device_type].into_iter().flatten() {
            parts.push(v);
        }
        if d.dial || d.has_dial_service {
            parts.push("dial-multiscreen");
        }
    }
    let hay = parts.join(" ").to_lowercase();
    let (kind, mut conf) = classify("ssdp", &hay, None).unwrap_or((DeviceKind::Other, 0));
    if d.is_none() {
        conf = conf.min(2); // header-only guess
    }

    let (name, name_score) = match d.and_then(|d| d.room.as_deref().and_then(clean_name)) {
        Some(r) => (r, 5),
        None => match d.and_then(|d| d.friendly.as_deref().and_then(clean_name)) {
            Some(f) => (f, 3),
            None => (format!("{} ({})", kind.label(), h.ip), 0),
        },
    };
    let service = d
        .and_then(|d| d.device_type.clone())
        .or_else(|| h.sts.iter().find(|s| s.starts_with("urn:")).cloned())
        .or_else(|| h.sts.first().cloned());
    let uuid = d
        .and_then(|d| d.udn.clone())
        .or_else(|| h.usn.split("::").next().map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| h.url.clone());
    Obs {
        dev: FoundDevice {
            id: String::new(),
            kind,
            name,
            model: d.and_then(|d| d.model_name.clone()),
            vendor: d.and_then(|d| d.manufacturer.clone()),
            ip: Some(h.ip.clone()),
            source: "ssdp",
            service,
        },
        conf,
        name_score,
        src_key: format!("ssdp:{uuid}"),
        host: None,
        alt_ips: Vec::new(),
    }
}

// ---------------------------------------------------------------------------------------
// mDNS
// ---------------------------------------------------------------------------------------

const MDNS_TYPES: &[&str] = &[
    "_googlecast._tcp",
    "_hap._tcp",
    "_airplay._tcp",
    "_raop._tcp",
    "_hue._tcp",
    "_spotify-connect._tcp",
    "_sonos._tcp",
    "_elg._tcp",
    "_nanoleafapi._tcp",
    "_wled._tcp",
    "_shelly._tcp",
    "_matter._tcp",
    "_matterc._udp",
    "_esphomelib._tcp",
    "_home-assistant._tcp",
    "_ipp._tcp",
    "_printer._tcp",
    "_amzn-wplay._tcp",
    "_androidtvremote2._tcp",
    "_roku._tcp",
    "_axis-video._tcp",
    "_smb._tcp",
    "_workstation._tcp",
];

fn mdns_scan(deadline: Instant, tx: mpsc::Sender<Obs>) {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let primary = primary_ipv4().and_then(|s| s.parse::<Ipv4Addr>().ok());
    let Ok(daemon) = ServiceDaemon::new() else { return };
    // "_androidtvremote2" / "_spotify-connect" exceed the default 15-char limit.
    let _ = daemon.set_service_name_len_max(30);
    let mut rxs = Vec::new();
    for ty in MDNS_TYPES {
        if let Ok(rx) = daemon.browse(&format!("{ty}.local.")) {
            rxs.push((*ty, rx));
        }
    }
    while Instant::now() < deadline {
        let mut any = false;
        for (ty, rx) in &rxs {
            while let Ok(ev) = rx.try_recv() {
                any = true;
                if let ServiceEvent::ServiceResolved(info) = ev {
                    if let Some(o) = mdns_obs(ty, &info, primary) {
                        let _ = tx.send(o);
                    }
                }
            }
        }
        if !any {
            thread::sleep(Duration::from_millis(15));
        }
    }
    for (ty, _) in &rxs {
        let _ = daemon.stop_browse(&format!("{ty}.local."));
    }
    if let Ok(status) = daemon.shutdown() {
        let _ = status.recv_timeout(Duration::from_millis(500));
    }
}

fn mdns_obs(ty: &str, info: &mdns_sd::ResolvedService, primary: Option<Ipv4Addr>) -> Option<Obs> {
    let txt = |k: &str| info.get_property_val_str(k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let full = info.get_fullname();
    let instance = full.strip_suffix(info.ty_domain.as_str()).unwrap_or(full).trim_end_matches('.').replace("\\032", " ").replace('\\', "");

    let (mut name, mut score) = (clean_name(&instance), 2u8);
    let mut model: Option<String> = None;
    let mut vendor: Option<&str> = None;
    match ty {
        "_googlecast._tcp" => {
            if let Some(f) = txt("fn") {
                name = clean_name(&f);
                score = 5;
            }
            model = txt("md");
            vendor = Some("Google");
        }
        "_hap._tcp" => {
            model = txt("md");
            // Bridges advertise generic names ("Philips Hue HomeKit"); prefer other sources.
            score = if txt("ci").as_deref() == Some("2") { 2 } else { 3 };
        }
        "_airplay._tcp" => {
            model = txt("model");
            vendor = txt("manufacturer").is_none().then_some("Apple").filter(|_| {
                model.as_deref().is_some_and(|m| ["AppleTV", "AudioAccessory", "Mac", "iMac"].iter().any(|p| m.starts_with(p)))
            });
            score = 3;
        }
        "_raop._tcp" => {
            if let Some((_, n)) = instance.split_once('@') {
                name = clean_name(n);
            }
            model = txt("am");
            score = 3;
        }
        "_hue._tcp" => {
            model = txt("modelid");
            vendor = Some("Signify");
            score = 3;
        }
        "_elg._tcp" => {
            model = txt("md");
            vendor = Some("Elgato");
            score = 3;
        }
        "_nanoleafapi._tcp" => {
            model = txt("md");
            vendor = Some("Nanoleaf");
            score = 3;
        }
        "_wled._tcp" => {
            vendor = Some("WLED");
            score = 3;
        }
        "_shelly._tcp" => {
            model = txt("app").or_else(|| txt("gen").map(|g| format!("Gen{g}")));
            vendor = Some("Shelly");
        }
        "_esphomelib._tcp" => {
            if let Some(f) = txt("friendly_name") {
                name = clean_name(&f);
                score = 4;
            }
            model = txt("project_name").or_else(|| txt("board"));
            vendor = Some("ESPHome");
        }
        "_home-assistant._tcp" => {
            if let Some(l) = txt("location_name") {
                name = Some(format!("Home Assistant ({l})"));
                score = 4;
            } else {
                name = Some("Home Assistant".into());
                score = 3;
            }
            model = txt("version").map(|v| format!("Home Assistant {v}"));
            vendor = Some("Home Assistant");
        }
        "_ipp._tcp" | "_printer._tcp" => {
            model = txt("ty").or_else(|| txt("product").map(|p| p.trim_matches(['(', ')']).to_string()));
            score = 3;
        }
        "_matter._tcp" | "_matterc._udp" => {
            // Instance names are fabric/node hex ids; only commissionable DN is human.
            match txt("DN") {
                Some(dn) => {
                    name = clean_name(&dn);
                    score = 3;
                }
                None => {
                    name = None;
                    score = 0;
                }
            }
        }
        "_amzn-wplay._tcp" => {
            if let Some(n) = txt("n") {
                name = clean_name(&n);
                score = 4;
            }
            vendor = Some("Amazon");
        }
        "_androidtvremote2._tcp" | "_roku._tcp" | "_axis-video._tcp" => score = 3,
        "_sonos._tcp" => {
            vendor = Some("Sonos");
            score = 1;
        }
        "_workstation._tcp" => {
            // "host [aa:bb:cc:dd:ee:ff]"
            name = clean_name(instance.split(" [").next().unwrap_or(&instance));
        }
        _ => {}
    }

    let mut hay_parts = vec![ty.to_string(), instance.clone()];
    for k in ["md", "model", "am", "ty", "product", "project_name", "fn", "app", "manufacturer", "usb_MFG", "usb_MDL"] {
        if let Some(v) = txt(k) {
            hay_parts.push(v);
        }
    }
    let hay = hay_parts.join(" ").to_lowercase();
    let ci = txt("ci").and_then(|c| c.parse::<u32>().ok());
    let (kind, conf) = classify(ty, &hay, ci)?;

    let (ip, alt_ips) = best_ip(info, primary);
    let (name, score) = match name {
        Some(n) if score > 0 && !looks_like_id(&n) => (n, score),
        _ => (format!("{} ({})", kind.label(), ip.as_deref().unwrap_or(info.get_hostname())), 0),
    };
    let vendor = vendor.map(str::to_string).or_else(|| txt("manufacturer")).or_else(|| txt("usb_MFG"));
    Some(Obs {
        dev: FoundDevice { id: String::new(), kind, name, model, vendor, ip, source: "mdns", service: Some(ty.to_string()) },
        conf,
        name_score: score,
        src_key: format!("mdns:{full}"),
        host: Some(info.get_hostname().to_ascii_lowercase()).filter(|h| !h.is_empty()),
        alt_ips,
    })
}

/// Preferred address plus all IPv4s. Same /24 as our primary NIC > private > link-local
/// IPv4 > non-loopback IPv6 (Matter/Thread devices are often IPv6-only).
fn best_ip(info: &mdns_sd::ResolvedService, primary: Option<Ipv4Addr>) -> (Option<String>, Vec<String>) {
    let same_net = |ip: &Ipv4Addr| primary.is_some_and(|p| p.octets()[..3] == ip.octets()[..3]);
    let mut v4: Vec<Ipv4Addr> = info.get_addresses_v4().into_iter().filter(|ip| !ip.is_loopback()).collect();
    v4.sort_by_key(|ip| (!same_net(ip), !ip.is_private(), ip.is_link_local(), *ip));
    let all: Vec<String> = v4.iter().map(|ip| ip.to_string()).collect();
    if let Some(ip) = all.first() {
        return (Some(ip.clone()), all);
    }
    let mut v6: Vec<IpAddr> = info.get_addresses().iter().map(|a| a.to_ip_addr()).filter(|a| a.is_ipv6() && !a.is_loopback()).collect();
    v6.sort();
    (v6.first().map(|a| a.to_string()), all)
}

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// Strips IP decorations ("Hue Bridge (192.168.1.2)", "192.168.1.5 - Sonos One - RINCON_x").
fn clean_name(raw: &str) -> Option<String> {
    let is_ip = |s: &str| s.trim().parse::<IpAddr>().is_ok();
    let mut s = raw.trim().to_string();
    if let Some(open) = s.rfind('(') {
        if s.ends_with(')') && is_ip(&s[open + 1..s.len() - 1]) {
            s.truncate(open);
        }
    }
    let parts: Vec<&str> = s.split(" - ").map(str::trim).filter(|p| !is_ip(p) && !p.starts_with("RINCON_")).collect();
    let s = parts.join(" - ").split_whitespace().collect::<Vec<_>>().join(" ");
    (!s.is_empty() && !is_ip(&s)).then_some(s)
}

/// True for opaque identifiers used as instance names ("12a997983b954e82", MACs, UUIDs).
fn looks_like_id(s: &str) -> bool {
    let core: String = s.chars().filter(|c| !matches!(c, '-' | ':' | '_')).collect();
    core.len() >= 8 && core.chars().all(|c| c.is_ascii_hexdigit())
}

/// Local IPv4 of the default-route interface. `connect` on UDP is only a routing-table
/// lookup (no packet is sent); 192.0.2.1 is the RFC 5737 documentation range.
fn primary_ipv4() -> Option<String> {
    let s = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    s.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip.to_string()),
        _ => None,
    }
}

/// Spawns a detached thread; returns false instead of panicking if the OS refuses.
fn spawn(f: impl FnOnce() + Send + 'static) -> bool {
    thread::Builder::new().name("twinhaus-scan".into()).spawn(f).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(clean_name("Hue Bridge (192.168.1.2)").as_deref(), Some("Hue Bridge"));
        assert_eq!(clean_name("192.168.1.5 - Sonos One - RINCON_ABC").as_deref(), Some("Sonos One"));
        assert_eq!(clean_name("10.0.0.1"), None);
    }

    #[test]
    fn tags() {
        let x = "<root><device><deviceType>urn:x</deviceType><friendlyName>A &amp; B</friendlyName><dev:friendlyName>no</dev:friendlyName></device></root>";
        assert_eq!(tag(x, "friendlyName").as_deref(), Some("A & B"));
        assert_eq!(tag(x, "deviceType").as_deref(), Some("urn:x"));
        assert_eq!(tag(x, "UDN"), None);
    }

    #[test]
    fn kinds() {
        let c = |s: &str, h: &str| classify(s, &h.to_lowercase(), None).map(|k| k.0);
        assert_eq!(c("_googlecast._tcp", "Google Nest Hub"), Some(DeviceKind::SmartDisplay));
        assert_eq!(c("_googlecast._tcp", "Chromecast"), Some(DeviceKind::Streamer));
        assert_eq!(c("_googlecast._tcp", "Google Nest Mini"), Some(DeviceKind::Speaker));
        assert_eq!(c("_googlecast._tcp", "Google Cast Group"), None);
        assert_eq!(c("ssdp", "Linux UPnP/1.0 IpBridge/1.60 Signify"), Some(DeviceKind::HueBridge));
        assert_eq!(c("ssdp", "urn:dial-multiscreen-org:service:dial:1 LG Electronics"), Some(DeviceKind::Tv));
        assert_eq!(c("ssdp", "urn:schemas-upnp-org:device:InternetGatewayDevice:1"), Some(DeviceKind::Router));
        assert_eq!(c("ssdp", "Roku Ultra roku:ecp"), Some(DeviceKind::Streamer));
        assert_eq!(c("ssdp", "Sonos Play:1 mediarenderer"), Some(DeviceKind::Speaker));
        assert_eq!(c("_airplay._tcp", "AppleTV11,1"), Some(DeviceKind::Streamer));
    }
}
