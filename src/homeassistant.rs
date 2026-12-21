//! Home Assistant entity conversion and agent service policy.

use crate::hue::LightState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const SERVICE: &str = "homeassistant";

/// Same Credential Manager JSON record used by the connector branch.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Token {
    pub access: String,
    #[serde(default)]
    pub refresh: Option<String>,
    #[serde(default)]
    pub expires: Option<u64>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub token_url: Option<String>,
    #[serde(default)]
    pub user: Option<String>,
}
const CREDENTIAL: &str = "connector/homeassistant";

pub fn save_token(token: &Token) -> anyhow::Result<()> {
    crate::creds::put(CREDENTIAL, &serde_json::to_string(token)?)
}

/// Refresh an expired OAuth credential before using it.
pub fn access_token() -> anyhow::Result<String> {
    let raw = crate::creds::get(CREDENTIAL).ok_or_else(|| anyhow::anyhow!("Not connected"))?;
    let mut token: Token = serde_json::from_str(&raw)?;
    if token.expires.is_some_and(|expiry| expiry < crate::house::now() + 60) {
        let (Some(refresh), Some(url), Some(client)) = (&token.refresh, &token.token_url, &token.client_id) else {
            anyhow::bail!("The Home Assistant session expired");
        };
        ensure_network_allowed(url)?;
        let mut response = agent().post(url).send_form([
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client.as_str()),
        ])?;
        let value: Value = response.body_mut().read_json()?;
        token.access = value["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("Token refresh failed"))?.into();
        token.expires = value["expires_in"].as_u64().map(|seconds| crate::house::now() + seconds);
        if let Some(refresh) = value["refresh_token"].as_str() {
            token.refresh = Some(refresh.into());
        }
        save_token(&token)?;
    }
    Ok(token.access)
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(10))).max_redirects(0).build().into()
}

fn ensure_network_allowed(url: &str) -> anyhow::Result<()> {
    if crate::app::manual_fixture()
        || cfg!(test)
        || crate::e2e::running()
        || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty())
    {
        let uri: ureq::http::Uri = url.parse()?;
        if uri.scheme_str() != Some("http") || uri.host() != Some("127.0.0.1") {
            anyhow::bail!("Only loopback fixtures are available in the harness");
        }
    }
    Ok(())
}

fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

fn decode_query(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| (b as char).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                output.push((high * 16 + low) as u8);
                i += 3;
                continue;
            }
        }
        output.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// User-initiated authorization-code flow with state and PKCE.
pub fn sign_in(base: &str) -> anyhow::Result<Token> {
    use base64::Engine as _;
    use sha2::{Digest, Sha256};
    if crate::app::manual_fixture()
        || cfg!(test)
        || crate::e2e::running()
        || std::env::var_os("TWINHAUS_SHOW").is_some_and(|value| !value.is_empty())
    {
        anyhow::bail!("Browser sign-in is unavailable in tests");
    }
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("{e}"))?;
    let port = server.server_addr().to_ip().ok_or_else(|| anyhow::anyhow!("No loopback address"))?.port();
    let client = format!("http://127.0.0.1:{port}/");
    let redirect = format!("{client}callback");
    let state = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let url = format!(
        "{base}/auth/authorize?client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
        encode_query(&client),
        encode_query(&redirect),
        encode_query(&state),
        encode_query(&challenge)
    );
    open_sign_in(&url)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let code = loop {
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("Sign-in timed out");
        }
        let Some(request) = server.recv_timeout(std::time::Duration::from_millis(250))? else { continue };
        let path = request.url().to_string();
        let (route, query) = path.split_once('?').unwrap_or((&path, ""));
        if route != "/callback" {
            let _ = request.respond(tiny_http::Response::empty(404));
            continue;
        }
        let param = |key: &str| {
            query.split('&').filter_map(|part| part.split_once('=')).find(|(name, _)| *name == key).map(|(_, value)| decode_query(value))
        };
        if param("state").as_deref() != Some(state.as_str()) {
            let _ = request.respond(tiny_http::Response::empty(400));
            continue;
        }
        let code = param("code");
        let _ = request.respond(tiny_http::Response::from_string("You can return to Twinhaus."));
        break code.ok_or_else(|| anyhow::anyhow!("Sign-in was cancelled"))?;
    };
    let token_url = format!("{base}/auth/token");
    let mut response = agent().post(&token_url).send_form([
        ("grant_type", "authorization_code"),
        ("code", code.as_str()),
        ("client_id", client.as_str()),
        ("code_verifier", verifier.as_str()),
    ])?;
    let value: Value = response.body_mut().read_json()?;
    Ok(Token {
        access: value["access_token"].as_str().ok_or_else(|| anyhow::anyhow!("No access token"))?.into(),
        refresh: value["refresh_token"].as_str().map(str::to_string),
        expires: value["expires_in"].as_u64().map(|n| crate::house::now() + n),
        client_id: Some(client),
        token_url: Some(token_url),
        ..Default::default()
    })
}

#[cfg(target_os = "windows")]
fn open_sign_in(url: &str) -> anyhow::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // SAFETY: The strings are owned for the duration of the call; this is only reached after a user action.
    let result = unsafe { ShellExecuteW(None, &HSTRING::from("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
    if result.0 as isize <= 32 {
        anyhow::bail!("Could not open the browser");
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn open_sign_in(_: &str) -> anyhow::Result<()> {
    anyhow::bail!("Browser sign-in is only available on Windows")
}

/// Domains we bring into the twin.
pub const DOMAINS: &[&str] = &["light", "switch", "sensor", "binary_sensor", "climate", "lock", "fan"];

#[derive(Clone, Debug, PartialEq)]
pub struct Entity {
    pub id: String,
    pub state: String,
    pub attrs: Value,
}

impl Entity {
    pub fn from_json(v: &Value) -> Option<Self> {
        let id = v["entity_id"].as_str()?.to_string();
        Some(Self { id, state: v["state"].as_str().unwrap_or("unknown").to_string(), attrs: v["attributes"].clone() })
    }

    pub fn domain(&self) -> &str {
        self.id.split('.').next().unwrap_or("")
    }

    pub fn name(&self) -> String {
        self.attrs["friendly_name"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| self.id.split('.').nth(1).unwrap_or(&self.id).replace('_', " "))
    }

    fn device_class(&self) -> &str {
        self.attrs["device_class"].as_str().unwrap_or("")
    }

    /// The prefab kind this entity becomes in the room, if any.
    pub fn kind(&self) -> Option<&'static str> {
        Some(match self.domain() {
            "light" => "lamp.table",
            "switch" => "plug",
            "climate" => "thermostat",
            "lock" => "lock",
            "fan" => "plug",
            "sensor"
                if matches!(
                    self.device_class(),
                    "temperature" | "humidity" | "power" | "energy" | "battery" | "illuminance" | "carbon_dioxide"
                ) =>
            {
                "sensor"
            }
            "binary_sensor" if matches!(self.device_class(), "door" | "window" | "motion" | "occupancy" | "moisture" | "smoke") => "sensor",
            _ => return None,
        })
    }

    /// A short live reading for the label over the object ("21.5°", "Locked").
    pub fn reading(&self) -> String {
        let unit = self.attrs["unit_of_measurement"].as_str().unwrap_or("");
        match self.domain() {
            _ if self.state == "unavailable" => "Offline".into(),
            "climate" => {
                let cur = self.attrs["current_temperature"].as_f64();
                let target = self.attrs["temperature"].as_f64();
                match (cur, target) {
                    (Some(c), Some(t)) => format!("{c:.1}° → {t:.1}°"),
                    (Some(c), None) => format!("{c:.1}°"),
                    _ => self.state.clone(),
                }
            }
            "lock" => match self.state.as_str() {
                "locked" => "Locked".into(),
                "unlocked" => "Unlocked".into(),
                s => cap(s),
            },
            "sensor" => format!("{}{}{}", self.state, if unit.starts_with('°') || unit == "%" { "" } else { " " }, unit),
            "binary_sensor" => match (self.device_class(), self.state.as_str()) {
                ("door" | "window", "on") => "Open".into(),
                ("door" | "window", _) => "Closed".into(),
                ("motion" | "occupancy", "on") => "Movement".into(),
                ("moisture", "on") => "Wet".into(),
                ("smoke", "on") => "Smoke".into(),
                (_, "on") => "On".into(),
                _ => "Clear".into(),
            },
            _ => cap(&self.state),
        }
    }

    /// This entity as a light the 3D view understands (lights only).
    pub fn light_state(&self) -> Option<LightState> {
        if self.domain() != "light" {
            return None;
        }
        let a = &self.attrs;
        let on = self.state == "on";
        let bri = a["brightness"].as_f64().map(|b| (b / 255.0 * 254.0).round().clamp(1.0, 254.0) as u8).unwrap_or(if on { 254 } else { 1 });
        let (hue, sat, mode) = match a["hs_color"].as_array() {
            Some(hs) if hs.len() == 2 && a["color_mode"].as_str() != Some("color_temp") => {
                let h = hs[0].as_f64().unwrap_or(0.0);
                let s = hs[1].as_f64().unwrap_or(0.0);
                ((h / 360.0 * 65535.0) as u16, (s / 100.0 * 254.0) as u8, "hs")
            }
            _ => (0, 0, "ct"),
        };
        let ct =
            a["color_temp"].as_f64().or_else(|| a["color_temp_kelvin"].as_f64().map(|k| 1_000_000.0 / k.max(1.0))).unwrap_or(370.0) as u16;
        Some(LightState { on, bri, hue, sat, ct: ct.clamp(153, 500), mode: mode.into(), reachable: self.state != "unavailable" })
    }
}

fn cap(s: &str) -> String {
    let mut c = s.replace('_', " ");
    if let Some(f) = c.get_mut(0..1) {
        f.make_ascii_uppercase();
    }
    c
}

/// A light command in the app's Hue terms -> an HA service call.
pub fn light_call(entity: &str, body: &Value) -> (&'static str, Value) {
    if body["on"].as_bool() == Some(false) {
        return ("turn_off", json!({ "entity_id": entity }));
    }
    let mut data = json!({ "entity_id": entity });
    if let Some(b) = body["bri"].as_u64() {
        data["brightness"] = json!((b as f64 / 254.0 * 255.0).round() as u64);
    }
    if let (Some(h), Some(s)) = (body["hue"].as_u64(), body["sat"].as_u64()) {
        data["hs_color"] = json!([h as f64 / 65535.0 * 360.0, s as f64 / 254.0 * 100.0]);
    } else if let Some(ct) = body["ct"].as_u64() {
        data["color_temp_kelvin"] = json!(1_000_000 / ct.max(1));
    }
    ("turn_on", data)
}

/// Whether the agent may call this service (doors stay with the user).
pub fn agent_may(domain: &str, service: &str) -> Result<(), String> {
    match (domain, service) {
        ("lock", "unlock" | "open") => Err("unlocking needs the user: ask them to click the lock and press Unlock".into()),
        ("cover", _) | ("alarm_control_panel", _) | ("script", _) | ("automation", _) | ("shell_command", _) => {
            Err(format!("{domain} can't be controlled by the AI from Twinhaus"))
        }
        ("light" | "switch" | "fan", "turn_on" | "turn_off" | "toggle") => Ok(()),
        ("climate", "set_temperature" | "set_hvac_mode" | "turn_on" | "turn_off") => Ok(()),
        ("lock", "lock") => Ok(()),
        ("scene", "turn_on") => Ok(()),
        ("media_player", "media_play" | "media_pause" | "turn_on" | "turn_off" | "volume_set") => Ok(()),
        _ => Err(format!("{domain}.{service} isn't allowed (switch, dim, set temperature, lock, play or pause)")),
    }
}

/// Parse an HTTP(S) origin without credentials or a path.
pub fn normalize_address(value: &str) -> anyhow::Result<String> {
    let value = value.trim().trim_end_matches('/');
    let value = if value.contains("://") { value.to_string() } else { format!("http://{value}") };
    let uri: ureq::http::Uri = value.parse()?;
    let scheme = uri.scheme_str().ok_or_else(|| anyhow::anyhow!("Enter a Home Assistant address"))?;
    let authority = uri.authority().ok_or_else(|| anyhow::anyhow!("Enter a Home Assistant address"))?;
    if !matches!(scheme, "http" | "https") || authority.as_str().contains('@') || uri.path() != "/" || uri.query().is_some() {
        anyhow::bail!("Enter a Home Assistant address without a path");
    }
    Ok(format!("{scheme}://{authority}"))
}

/// Parses a state_changed event, ignoring domains the twin does not import.
pub fn changed_entity(message: &Value) -> Option<Entity> {
    if message["type"] != "event" || message["event"]["event_type"] != "state_changed" {
        return None;
    }
    let entity = Entity::from_json(&message["event"]["data"]["new_state"])?;
    (DOMAINS.contains(&entity.domain()) || matches!(entity.domain(), "scene" | "media_player")).then_some(entity)
}

/// Fetches the initial snapshot. Call on a background thread.
pub fn states(base: &str, token: &str) -> anyhow::Result<Vec<Entity>> {
    ensure_network_allowed(base)?;
    let mut response = agent().get(format!("{base}/api/states")).header("Authorization", format!("Bearer {token}")).call()?;
    let value: Value = response.body_mut().read_json()?;
    let values = value.as_array().ok_or_else(|| anyhow::anyhow!("Home Assistant returned an invalid state list"))?;
    Ok(values
        .iter()
        .filter_map(Entity::from_json)
        .filter(|entity| matches!(entity.domain(), "scene" | "media_player") || DOMAINS.contains(&entity.domain()))
        .collect())
}

/// Calls an allowed service. The allowlist is enforced at the network boundary.
pub fn call_service(base: &str, token: &str, domain: &str, service: &str, data: &Value) -> anyhow::Result<()> {
    agent_may(domain, service).map_err(anyhow::Error::msg)?;
    let object = data.as_object().ok_or_else(|| anyhow::anyhow!("A device target is required"))?;
    if ["device_id", "area_id", "floor_id", "label_id", "target"].iter().any(|key| object.contains_key(*key)) {
        anyhow::bail!("Only explicit entity targets are allowed");
    }
    let target_matches = |id: &str| id.split_once('.').is_some_and(|(d, suffix)| d == domain && !suffix.is_empty());
    let valid = match object.get("entity_id") {
        Some(Value::String(id)) => target_matches(id),
        Some(Value::Array(ids)) => !ids.is_empty() && ids.iter().all(|id| id.as_str().is_some_and(target_matches)),
        _ => false,
    };
    if !valid {
        anyhow::bail!("A matching entity target is required");
    }
    ensure_network_allowed(base)?;
    agent().post(format!("{base}/api/services/{domain}/{service}")).header("Authorization", format!("Bearer {token}")).send_json(data)?;
    Ok(())
}

/// Events from the live link. No credentials are included in status messages.
pub enum Event {
    Snapshot(Vec<Entity>),
    Changed(Entity),
    Disconnected,
}

/// Reconnects with a fresh REST snapshot before subscribing to state changes.
pub fn run_live(base: String, tx: futures::channel::mpsc::UnboundedSender<Event>, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    use std::sync::atomic::Ordering;
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            if let Ok(token) = access_token() {
                if let Ok(snapshot) = states(&base, &token) {
                    let _ = tx.unbounded_send(Event::Snapshot(snapshot));
                    let _ = listen(&base, &token, &tx, &stop);
                }
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let _ = tx.unbounded_send(Event::Disconnected);
            for _ in 0..20 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    });
}

fn listen(
    base: &str,
    token: &str,
    tx: &futures::channel::mpsc::UnboundedSender<Event>,
    stop: &std::sync::atomic::AtomicBool,
) -> anyhow::Result<()> {
    use std::sync::atomic::Ordering;
    use tungstenite::{stream::MaybeTlsStream, Message};
    ensure_network_allowed(base)?;
    let (scheme, host) = base.split_once("://").ok_or_else(|| anyhow::anyhow!("Invalid address"))?;
    let url = format!("{}://{host}/api/websocket", if scheme == "https" { "wss" } else { "ws" });
    let (mut socket, _) = tungstenite::connect(url)?;
    let timeout = Some(std::time::Duration::from_millis(500));
    match socket.get_ref() {
        MaybeTlsStream::Plain(stream) => stream.set_read_timeout(timeout)?,
        MaybeTlsStream::Rustls(stream) => stream.sock.set_read_timeout(timeout)?,
        _ => anyhow::bail!("Unsupported connection"),
    }
    let mut authed = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !stop.load(Ordering::Relaxed) && std::time::Instant::now() < deadline {
        let message = match socket.read() {
            Ok(Message::Text(text)) => serde_json::from_str::<Value>(&text).ok(),
            Ok(Message::Close(_)) => anyhow::bail!("Disconnected"),
            Ok(_) => None,
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(message) = message {
            match message["type"].as_str() {
                Some("auth_required") => socket.send(Message::text(json!({"type":"auth", "access_token":token}).to_string()))?,
                Some("auth_ok") => {
                    authed = true;
                    break;
                }
                Some("auth_invalid") => anyhow::bail!("Authentication failed"),
                _ => {}
            }
        }
    }
    if !authed {
        anyhow::bail!("Authentication timed out");
    }
    socket.send(Message::text(json!({"id":1,"type":"subscribe_events","event_type":"state_changed"}).to_string()))?;
    while !stop.load(Ordering::Relaxed) {
        match socket.read() {
            Ok(Message::Text(text)) => {
                if let Ok(value) = serde_json::from_str::<Value>(&text) {
                    if let Some(entity) = changed_entity(&value) {
                        let _ = tx.unbounded_send(Event::Changed(entity));
                    }
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e.into()),
        }
    }
    let _ = socket.close(None);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_network_rejects_non_loopback_and_https() {
        assert!(ensure_network_allowed("http://127.0.0.1:12345").is_ok());
        assert!(ensure_network_allowed("http://localhost:12345").is_err());
        assert!(ensure_network_allowed("https://127.0.0.1:12345").is_err());
        assert!(ensure_network_allowed("http://example.com").is_err());
    }

    #[test]
    fn policy_preserves_lock_and_blocks_opening() {
        assert!(agent_may("lock", "lock").is_ok());
        assert!(agent_may("lock", "unlock").is_err());
        assert!(agent_may("lock", "open").is_err());
        assert!(agent_may("cover", "open_cover").is_err());
        assert!(agent_may("script", "turn_on").is_err());
        assert!(agent_may("light", "turn_on").is_ok());
        assert!(agent_may("climate", "set_temperature").is_ok());
        assert!(agent_may("scene", "turn_on").is_ok());
        assert!(agent_may("media_player", "media_pause").is_ok());
    }

    #[test]
    fn fixture_service_call_checks_policy_before_http() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
            let mut bytes = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let n = stream.read(&mut buffer).unwrap();
                assert!(n > 0, "fixture client closed early");
                bytes.extend_from_slice(&buffer[..n]);
                if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                    let header = String::from_utf8_lossy(&bytes[..end]);
                    let length = header
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase().strip_prefix("content-length:").and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if bytes.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let request = String::from_utf8(bytes).unwrap();
            let (header, body) = request.split_once("\r\n\r\n").unwrap();
            assert!(header.starts_with("POST /api/services/light/turn_on "));
            let data: Value = serde_json::from_str(body).unwrap();
            assert_eq!(data["entity_id"], "light.desk");
            assert_eq!(data["brightness_pct"], 20);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n[]").unwrap();
        });
        assert!(call_service(&base, "fixture-token", "lock", "unlock", &json!({})).is_err());
        assert!(call_service(&base, "fixture-token", "light", "turn_on", &json!({"entity_id":"light.desk", "area_id":"all"})).is_err());
        assert!(call_service(&base, "fixture-token", "light", "turn_on", &json!({"entity_id":"switch.fixture"})).is_err());
        call_service(&base, "fixture-token", "light", "turn_on", &json!({"entity_id":"light.desk", "brightness_pct":20})).unwrap();
        server.join().unwrap();
    }

    #[test]
    fn state_events_only_import_supported_entities() {
        let mut message = json!({"type":"event", "event":{"event_type":"state_changed", "data":{"new_state":{"entity_id":"light.desk", "state":"off", "attributes":{}}}}});
        assert_eq!(changed_entity(&message).unwrap().state, "off");
        message["event"]["data"]["new_state"]["entity_id"] = json!("person.example");
        assert!(changed_entity(&message).is_none());
        message["event"]["event_type"] = json!("other");
        assert!(changed_entity(&message).is_none());
    }

    #[test]
    fn light_conversion_and_entity_import() {
        let entity = Entity::from_json(&json!({"entity_id":"light.desk", "state":"on", "attributes":{"brightness": 51}})).unwrap();
        assert_eq!(entity.domain(), "light");
        assert_eq!(entity.kind(), Some("lamp.table"));
        assert_eq!(entity.light_state().unwrap().bri, 51);
        let (service, data) = light_call("light.desk", &json!({"bri": 51}));
        assert_eq!(service, "turn_on");
        assert_eq!(data["brightness"], 51);
    }
}
