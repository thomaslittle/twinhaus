//! Non-Hue devices: display power for the TV and system actions for the PC.
//!
//! The TV has no local Hue-style API.  Twinhaus therefore keeps a *visual*
//! power state that always works (the 3D screen turns on/off), and can
//! optionally drive the real set through one of:
//!
//! * a Home Assistant webhook (`tv.ha_webhook`) — HA then switches the TV via
//!   its own integration (CEC, IR blaster, the TV's network API, …);
//! * Wake-on-LAN (`tv.wol_mac`) — power *on* only; most TVs need "network
//!   standby" enabled for this to work.
//!
//! Real TV control needs one of those paths (or HDMI-CEC hardware behind
//! Home Assistant); without them only the digital twin changes.

use std::net::UdpSocket;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct TvConfig {
    /// Home Assistant webhook URL, e.g. http://homeassistant.local:8123/api/webhook/twinhaus_tv
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ha_webhook: Option<String>,
    /// MAC address for Wake-on-LAN, e.g. "AA:BB:CC:DD:EE:FF".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wol_mac: Option<String>,
    /// Broadcast address for the magic packet (default 255.255.255.255:9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wol_broadcast: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TvBackend {
    Visual,
    HomeAssistant,
    WakeOnLan,
}

impl TvConfig {
    pub fn backend(&self) -> TvBackend {
        if self.ha_webhook.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            TvBackend::HomeAssistant
        } else if self.wol_mac.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            TvBackend::WakeOnLan
        } else {
            TvBackend::Visual
        }
    }
}

impl TvBackend {
    pub fn label(self) -> &'static str {
        match self {
            TvBackend::Visual => "Visual only",
            TvBackend::HomeAssistant => "Home Assistant webhook",
            TvBackend::WakeOnLan => "Wake-on-LAN",
        }
    }
}

/// Sends the power request to the configured backend (blocking; call from a
/// background task).  Ok(None) = nothing to send (visual-only / WoL off).
pub fn tv_power(cfg: &TvConfig, on: bool) -> Result<Option<String>, String> {
    match cfg.backend() {
        TvBackend::Visual => Ok(None),
        TvBackend::HomeAssistant => {
            let url = cfg.ha_webhook.as_deref().unwrap_or_default().trim();
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build().into();
            agent
                .post(url)
                .send_json(json!({ "device": "tv", "power": if on { "on" } else { "off" }, "source": "twinhaus" }))
                .map(|_| Some("Sent to Home Assistant".to_string()))
                .map_err(|e| format!("Home Assistant: {e}"))
        }
        TvBackend::WakeOnLan => {
            if !on {
                return Ok(Some("Wake-on-LAN can't power off, so only the 3D screen turned off".into()));
            }
            let mac = parse_mac(cfg.wol_mac.as_deref().unwrap_or_default()).ok_or_else(|| "Invalid wol_mac in config".to_string())?;
            let mut packet = vec![0xFFu8; 6];
            for _ in 0..16 {
                packet.extend_from_slice(&mac);
            }
            let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
            socket.set_broadcast(true).map_err(|e| e.to_string())?;
            let target = cfg.wol_broadcast.as_deref().unwrap_or("255.255.255.255:9");
            for _ in 0..3 {
                socket.send_to(&packet, target).map_err(|e| e.to_string())?;
            }
            Ok(Some("Magic packet sent".into()))
        }
    }
}

fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<u8> = s.split([':', '-']).filter_map(|p| u8::from_str_radix(p.trim(), 16).ok()).collect();
    parts.try_into().ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemAction {
    Lock,
    Sleep,
    TaskManager,
    DisplaysOff,
}

impl SystemAction {
    pub fn label(self) -> &'static str {
        match self {
            SystemAction::Lock => "Lock",
            SystemAction::Sleep => "Sleep",
            SystemAction::TaskManager => "Task Manager",
            SystemAction::DisplaysOff => "Displays off",
        }
    }

    /// Actions that interrupt the session ask for a second click.
    pub fn needs_confirm(self) -> bool {
        matches!(self, SystemAction::Sleep | SystemAction::DisplaysOff)
    }

    pub fn run(self) -> Result<&'static str, String> {
        use std::process::Command;
        let spawn = |cmd: &str, args: &[&str]| Command::new(cmd).args(args).spawn().map(|_| ()).map_err(|e| e.to_string());
        match self {
            SystemAction::Lock => spawn("rundll32.exe", &["user32.dll,LockWorkStation"]).map(|_| "Locking this PC"),
            SystemAction::Sleep => spawn("rundll32.exe", &["powrprof.dll,SetSuspendState", "0,1,0"]).map(|_| "Going to sleep"),
            SystemAction::TaskManager => spawn("taskmgr.exe", &[]).map(|_| "Opened Task Manager"),
            SystemAction::DisplaysOff => {
                // SC_MONITORPOWER = 2 (off); any input wakes the displays.
                spawn(
                    "powershell.exe",
                    &[
                        "-NoProfile",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        "(Add-Type -MemberDefinition '[DllImport(\"user32.dll\")] public static extern int SendMessage(int h,int m,int w,int l);' -Name W -Namespace N -PassThru)::SendMessage(0xffff,0x0112,0xF170,2)",
                    ],
                )
                .map(|_| "Displays turning off. Move the mouse to wake them.")
            }
        }
    }
}

pub fn open_url(url: &str) {
    let _ = std::process::Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).spawn();
}

pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "This PC".into())
}
