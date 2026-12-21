//! Philips Hue bridge discovery, pairing and control (CLIP v1 over the LAN).

use serde::Deserialize;
use serde_json::{json, Value};
use std::net::UdpSocket;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Creds {
    pub ip: String,
    pub username: String,
}

#[derive(Clone, Debug, Default)]
pub struct LightState {
    pub on: bool,
    pub bri: u8,
    pub hue: u16,
    pub sat: u8,
    pub ct: u16,
    pub mode: String,
    pub reachable: bool,
}

#[derive(Clone, Debug)]
pub struct HueLight {
    pub id: String,
    pub name: String,
    pub state: LightState,
}

/// SSDP discovery, then the (internet-backed) N-UPnP endpoint as a fallback.
pub fn discover(timeout: Duration) -> Option<String> {
    if crate::app::manual_fixture() {
        return None;
    }
    ssdp(timeout).or_else(meethue)
}

fn ssdp(timeout: Duration) -> Option<String> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.set_read_timeout(Some(Duration::from_millis(500))).ok()?;
    let msg = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 2\r\nST: ssdp:all\r\n\r\n";
    // A couple of sends: UDP is lossy and some bridges ignore the first packet.
    let _ = socket.send_to(msg.as_bytes(), "239.255.255.250:1900");
    let _ = socket.send_to(msg.as_bytes(), "239.255.255.250:1900");

    let start = Instant::now();
    let mut buf = [0u8; 4096];
    while start.elapsed() < timeout {
        if let Ok((n, _)) = socket.recv_from(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]).to_lowercase();
            if text.contains("hue-bridgeid") || text.contains("philips hue") {
                if let Some(ip) = parse_location_ip(&text) {
                    return Some(ip);
                }
            }
        }
    }
    None
}

fn parse_location_ip(text: &str) -> Option<String> {
    let idx = text.find("location:")?;
    let rest = text[idx + "location:".len()..].trim_start();
    let rest = rest.strip_prefix("http://")?;
    let end = rest.find(|c: char| c == '/' || c == ':' || c.is_whitespace()).unwrap_or(rest.len());
    let ip = rest[..end].trim();
    if ip.split('.').count() == 4 && ip.chars().all(|c| c.is_ascii_digit() || c == '.') {
        Some(ip.to_string())
    } else {
        None
    }
}

fn client(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(timeout)).build().into()
}

fn meethue() -> Option<String> {
    #[derive(Deserialize)]
    struct Entry {
        internalipaddress: String,
    }
    let resp = client(Duration::from_secs(4)).get("https://discovery.meethue.com").call().ok()?;
    let entries: Vec<Entry> = resp.into_body().read_json().ok()?;
    entries.into_iter().next().map(|e| e.internalipaddress)
}

/// Blocks until the link button is pressed (or the timeout expires).
pub fn pair(ip: &str, timeout: Duration) -> Result<String, String> {
    if crate::app::manual_fixture() {
        return Err("Unavailable in the voice fixture".into());
    }
    let url = format!("http://{}/api", ip);
    let body = json!({ "devicetype": "twinhaus#desktop" });
    let start = Instant::now();
    let mut last = "waiting for the link button".to_string();

    while start.elapsed() < timeout {
        match client(Duration::from_secs(4)).post(&url).send_json(body.clone()) {
            Ok(resp) => {
                let value: Value = resp.into_body().read_json().unwrap_or(Value::Null);
                if let Some(arr) = value.as_array() {
                    for item in arr {
                        if let Some(user) = item.get("success").and_then(|s| s.get("username")).and_then(|u| u.as_str()) {
                            return Ok(user.to_string());
                        }
                        if let Some(err) = item.get("error") {
                            let desc = err.get("description").and_then(|d| d.as_str()).unwrap_or("pairing failed");
                            last = desc.to_string();
                        }
                    }
                }
            }
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_millis(1800));
    }
    Err(format!("Timed out: {last}"))
}

pub fn fetch_lights(creds: &Creds) -> Result<Vec<HueLight>, String> {
    if crate::app::manual_fixture() {
        return Err("Unavailable in the voice fixture".into());
    }
    let url = format!("http://{}/api/{}/lights", creds.ip, creds.username);
    let resp = client(Duration::from_secs(4)).get(&url).call().map_err(|e| e.to_string())?;
    let value: Value = resp.into_body().read_json().map_err(|e| e.to_string())?;
    let obj = value.as_object().ok_or("Unexpected bridge response")?;

    let mut out = Vec::new();
    for (id, raw) in obj {
        let name = raw.get("name").and_then(|n| n.as_str()).unwrap_or("Light").to_string();
        let st = raw.get("state").cloned().unwrap_or(Value::Null);
        let state = LightState {
            on: st.get("on").and_then(|v| v.as_bool()).unwrap_or(false),
            bri: st.get("bri").and_then(|v| v.as_u64()).unwrap_or(0) as u8,
            hue: st.get("hue").and_then(|v| v.as_u64()).unwrap_or(0) as u16,
            sat: st.get("sat").and_then(|v| v.as_u64()).unwrap_or(0) as u8,
            ct: st.get("ct").and_then(|v| v.as_u64()).unwrap_or(366) as u16,
            mode: st.get("colormode").and_then(|v| v.as_str()).unwrap_or("hs").to_string(),
            reachable: st.get("reachable").and_then(|v| v.as_bool()).unwrap_or(true),
        };
        out.push(HueLight { id: id.clone(), name, state });
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

pub fn put_state(creds: &Creds, id: &str, body: Value) -> Result<(), String> {
    if crate::app::manual_fixture() {
        return Err("Unavailable in the voice fixture".into());
    }
    let url = format!("http://{}/api/{}/lights/{}/state", creds.ip, creds.username, id);
    client(Duration::from_secs(4)).put(&url).send_json(body).map(|_| ()).map_err(|e| e.to_string())
}
