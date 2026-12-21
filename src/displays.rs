//! Monitor inventory: what physical screens are attached, how big they are,
//! where they sit in the virtual desktop and how they are oriented.
//!
//! Sources, matched per monitor:
//! * `QueryDisplayConfig` (active paths) gives the source mode (desktop
//!   position and size in physical pixels, already rotated), the target's
//!   rotation and refresh rate, and via `DisplayConfigGetDeviceInfo` the GDI
//!   device name (`\\.\DISPLAY3`), the monitor's friendly EDID name
//!   ("LG ULTRAGEAR"), its device-interface path and its HDR state.
//! * `EnumDisplayMonitors` + `GetMonitorInfoW` + `GetDpiForMonitor` give the
//!   primary flag and the effective DPI scale; they are joined to the
//!   DisplayConfig paths through the GDI device name (exact string match).
//! * The EDID blob is read from
//!   `HKLM\SYSTEM\CurrentControlSet\Enum\DISPLAY\<hwid>\<instance>\Device Parameters\EDID`,
//!   where `<hwid>` / `<instance>` come straight out of the target's
//!   device-interface path, so the match is exact (no guessing by model).
//!
//! Everything is read-only; nothing here ever changes display settings.
//! All queries run with a per-monitor-v2 DPI context set *on the calling
//! thread only* (restored afterwards), so results are in physical pixels no
//! matter how the host process is DPI-configured.

use serde::Serialize;

/// One active monitor (one DisplayConfig target that is part of the desktop).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct MonitorInfo {
    /// Stable per monitor across reboots and re-plugging into the same port:
    /// the monitor's device-interface path, e.g.
    /// `\\?\DISPLAY#GSM5BBF#5&1a2b3c4&0&UID1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}`.
    /// Falls back to `adapter:<luid>/target:<id>` if Windows reports no path.
    pub id: String,
    /// Friendly model name ("LG ULTRAGEAR"), from DisplayConfig, else the EDID
    /// monitor-name descriptor, else "Display N" (N = the Windows display number).
    pub name: String,
    /// Manufacturer from the EDID PNP id ("LG", "Dell", ...; raw 3-letter code if unknown).
    pub manufacturer: Option<String>,
    /// Current mode in physical pixels, as displayed (after rotation).
    pub width_px: u32,
    pub height_px: u32,
    /// Refresh rate of the active mode (e.g. 143.98).
    pub refresh_hz: f32,
    /// Top-left position in the virtual desktop, physical pixels.
    pub x: i32,
    pub y: i32,
    /// Clockwise rotation applied by Windows: 0, 90, 180 or 270.
    pub rotation_deg: u32,
    /// `height_px > width_px`.
    pub portrait: bool,
    /// Effective DPI scale, 1.0 = 100 %, 1.5 = 150 %.
    pub scale: f32,
    /// Physical image size from EDID, in inches, as displayed (swapped for 90/270 rotation).
    pub width_in: Option<f32>,
    pub height_in: Option<f32>,
    pub diagonal_in: Option<f32>,
    /// The primary monitor (desktop origin, taskbar default).
    pub primary: bool,
    /// `Some(true)` = HDR (advanced color) is on, `Some(false)` = off or not
    /// supported, `None` = Windows did not answer.
    pub hdr: Option<bool>,
}

/// List the active monitors, sorted left-to-right then top-to-bottom.
///
/// Fast (a handful of user32 / registry calls; typically a few ms) and never
/// panics; returns an empty list if Windows refuses every query.
pub fn monitors() -> Vec<MonitorInfo> {
    monitors_with_gdi_names().into_iter().map(|(m, _)| m).collect()
}

/// Same as [`monitors`], paired with each monitor's GDI device name
/// (`\\.\DISPLAY1`). DXGI outputs (`DXGI_OUTPUT_DESC::DeviceName`) and
/// `MONITORINFOEXW::szDevice` use the same name, which is how the capture
/// module maps outputs to [`MonitorInfo::id`].
pub fn monitors_with_gdi_names() -> Vec<(MonitorInfo, String)> {
    #[cfg(windows)]
    {
        let mut v = win::query();
        v.sort_by_key(|(m, _)| (m.x, m.y));
        v
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// What we extract from a 128-byte EDID base block.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EdidSummary {
    /// 3-letter PNP manufacturer id ("GSM").
    pub pnp_id: Option<String>,
    pub product_code: u16,
    /// Monitor name descriptor (tag 0xFC), trimmed.
    pub name: Option<String>,
    /// Physical image size in millimetres (native panel orientation).
    pub size_mm: Option<(u32, u32)>,
}

/// Parse an EDID base block. Returns `None` if the header is wrong or the blob is short.
///
/// Physical size: the first detailed timing descriptor carries mm precision;
/// bytes 21/22 carry whole centimetres. The DTD value is used when it is
/// plausible (both >= 50 mm and within 25 % of the cm value when that is
/// present); otherwise the cm value. Some panels put an aspect ratio (16x9)
/// in these fields, so tiny values are rejected.
pub fn parse_edid(edid: &[u8]) -> Option<EdidSummary> {
    if edid.len() < 128 || edid[0..8] != [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00] {
        return None;
    }
    let mut out = EdidSummary {
        pnp_id: decode_pnp_id(u16::from_be_bytes([edid[8], edid[9]])),
        product_code: u16::from_le_bytes([edid[10], edid[11]]),
        ..Default::default()
    };

    let cm = (edid[21] as u32, edid[22] as u32);
    let cm_mm = if cm.0 > 0 && cm.1 > 0 { Some((cm.0 * 10, cm.1 * 10)) } else { None };

    let mut dtd_mm: Option<(u32, u32)> = None;
    for i in 0..4 {
        let d = &edid[54 + i * 18..54 + (i + 1) * 18];
        if d[0] != 0 || d[1] != 0 {
            // Detailed timing descriptor; only the first one is the preferred mode.
            if dtd_mm.is_none() {
                let w = d[12] as u32 | ((d[14] as u32 & 0xF0) << 4);
                let h = d[13] as u32 | ((d[14] as u32 & 0x0F) << 8);
                dtd_mm = Some((w, h));
            }
        } else if d[3] == 0xFC && out.name.is_none() {
            let text: String = d[5..18]
                .iter()
                .take_while(|&&b| b != 0x0A && b != 0x00)
                .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { ' ' })
                .collect();
            let text = text.trim().to_string();
            if !text.is_empty() {
                out.name = Some(text);
            }
        }
    }

    let dtd_ok = |(w, h): (u32, u32)| w >= 50 && h >= 50;
    out.size_mm = match (dtd_mm.filter(|&s| dtd_ok(s)), cm_mm) {
        (Some(d), Some(c)) => {
            let close = |a: u32, b: u32| (a as f32 - b as f32).abs() <= 0.25 * b as f32;
            if close(d.0, c.0) && close(d.1, c.1) {
                Some(d)
            } else {
                Some(c)
            }
        }
        (Some(d), None) => Some(d),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    };
    Some(out)
}

/// Decode the packed 3x5-bit PNP id ("GSM"). `None` if any letter is out of range.
pub fn decode_pnp_id(v: u16) -> Option<String> {
    let s: Option<String> = [(v >> 10) & 0x1F, (v >> 5) & 0x1F, v & 0x1F]
        .iter()
        .map(|&c| if (1..=26).contains(&c) { Some((b'A' + c as u8 - 1) as char) } else { None })
        .collect();
    s
}

/// Map a PNP id to a manufacturer name; unknown ids are returned verbatim.
pub fn manufacturer_name(pnp: &str) -> String {
    let n = match pnp {
        "GSM" | "LGD" => "LG",
        "SAM" | "SEC" | "SDC" => "Samsung",
        "DEL" => "Dell",
        "ACR" => "Acer",
        "AUS" | "ACI" => "ASUS",
        "BNQ" => "BenQ",
        "HWP" | "HPN" | "HPQ" => "HP",
        "LEN" => "Lenovo",
        "AOC" => "AOC",
        "PHL" => "Philips",
        "VSC" => "ViewSonic",
        "SNY" => "Sony",
        "MSI" => "MSI",
        "GBT" => "Gigabyte",
        "NEC" => "NEC",
        "EIZ" | "ENC" => "EIZO",
        "IVM" => "iiyama",
        "BOE" => "BOE",
        "AUO" => "AU Optronics",
        "SHP" => "Sharp",
        "CMN" => "Innolux",
        "APP" => "Apple",
        "MEI" => "Panasonic",
        "HEC" => "Hisense",
        "TCL" => "TCL",
        "VIZ" => "Vizio",
        "XMI" => "Xiaomi",
        "KTC" => "KTC",
        "HKC" => "HKC",
        "MSF" => "Microsoft",
        "RHT" => "Red Hat (virtual)",
        "PNP" => "Generic",
        "HSD" => "HannStar",
        "CHD" => "ChangHong",
        "DPC" | "DPN" => "Dell",
        "SKG" => "Skyworth",
        "ZRN" => "Zowie",
        "XXX" => "Generic",
        _ => return pnp.to_string(),
    };
    n.to_string()
}

/// Split a target device-interface path into the registry `Enum\DISPLAY` sub-path.
///
/// `\\?\DISPLAY#GSM5BBF#5&1a2b3c4&0&UID1#{e6f07b5f-...}` ->
/// `("GSM5BBF", "5&1a2b3c4&0&UID1")`.
pub fn device_path_to_registry(path: &str) -> Option<(String, String)> {
    let p = path.trim_start_matches(r"\\?\");
    let mut parts = p.split('#');
    let class = parts.next()?;
    if !class.eq_ignore_ascii_case("DISPLAY") {
        return None;
    }
    let hwid = parts.next()?;
    let inst = parts.next()?;
    if hwid.is_empty() || inst.is_empty() {
        return None;
    }
    Some((hwid.to_string(), inst.to_string()))
}

/// Convert a native-orientation physical size (mm) to inches as displayed.
pub fn physical_inches(size_mm: (u32, u32), rotation_deg: u32) -> (f32, f32, f32) {
    let (mut w, mut h) = (size_mm.0 as f32 / 25.4, size_mm.1 as f32 / 25.4);
    if rotation_deg == 90 || rotation_deg == 270 {
        std::mem::swap(&mut w, &mut h);
    }
    let d = (w * w + h * h).sqrt();
    let r = |v: f32| (v * 10.0).round() / 10.0;
    (r(w), r(h), r(d))
}

/// `\\.\DISPLAY12` -> `Some(12)`.
pub fn display_number(gdi_name: &str) -> Option<u32> {
    let up = gdi_name.to_ascii_uppercase();
    let idx = up.find("DISPLAY")?;
    let digits: String = up[idx + 7..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::HashMap;
    use windows::core::{BOOL, PCWSTR};
    use windows::Win32::Devices::Display::*;
    use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW};
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ};
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        MDT_EFFECTIVE_DPI,
    };
    use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

    /// Restores the thread's previous DPI awareness on drop.
    pub(crate) struct DpiGuard(DPI_AWARENESS_CONTEXT);
    impl DpiGuard {
        pub(crate) fn per_monitor_v2() -> Self {
            // SAFETY: thread-local setting, restored in Drop.
            DpiGuard(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
        }
    }
    impl Drop for DpiGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    fn wstr(buf: &[u16]) -> String {
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..n])
    }

    struct GdiMon {
        primary: bool,
        dpi: u32,
        rect: RECT,
    }

    unsafe extern "system" fn enum_proc(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: data is the &mut HashMap passed by gdi_monitors() for the duration of the call.
        let map = unsafe { &mut *(data.0 as *mut HashMap<String, GdiMon>) };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
            let (mut dx, mut dy) = (96u32, 96u32);
            if unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_err() {
                dx = 96;
            }
            map.insert(
                wstr(&mi.szDevice),
                GdiMon { primary: mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0, dpi: dx, rect: mi.monitorInfo.rcMonitor },
            );
        }
        BOOL(1)
    }

    fn gdi_monitors() -> HashMap<String, GdiMon> {
        let mut map: HashMap<String, GdiMon> = HashMap::new();
        unsafe {
            let _ = EnumDisplayMonitors(None, None, Some(enum_proc), LPARAM(&mut map as *mut _ as isize));
        }
        map
    }

    fn read_edid(device_path: &str) -> Option<Vec<u8>> {
        let (hwid, inst) = device_path_to_registry(device_path)?;
        let sub = format!("SYSTEM\\CurrentControlSet\\Enum\\DISPLAY\\{hwid}\\{inst}\\Device Parameters");
        let sub_w: Vec<u16> = sub.encode_utf16().chain(Some(0)).collect();
        let name_w: Vec<u16> = "EDID".encode_utf16().chain(Some(0)).collect();
        unsafe {
            let mut key = HKEY::default();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(sub_w.as_ptr()), None, KEY_READ, &mut key) != ERROR_SUCCESS {
                return None;
            }
            let mut buf = vec![0u8; 1024];
            let mut len = buf.len() as u32;
            let r = RegQueryValueExW(key, PCWSTR(name_w.as_ptr()), None, None, Some(buf.as_mut_ptr()), Some(&mut len));
            let _ = RegCloseKey(key);
            if r != ERROR_SUCCESS {
                return None;
            }
            buf.truncate(len as usize);
            Some(buf)
        }
    }

    fn rotation_deg(r: DISPLAYCONFIG_ROTATION) -> u32 {
        match r {
            DISPLAYCONFIG_ROTATION_ROTATE90 => 90,
            DISPLAYCONFIG_ROTATION_ROTATE180 => 180,
            DISPLAYCONFIG_ROTATION_ROTATE270 => 270,
            _ => 0,
        }
    }

    fn header<T>(
        ty: DISPLAYCONFIG_DEVICE_INFO_TYPE,
        adapter: windows::Win32::Foundation::LUID,
        id: u32,
    ) -> DISPLAYCONFIG_DEVICE_INFO_HEADER {
        DISPLAYCONFIG_DEVICE_INFO_HEADER { r#type: ty, size: std::mem::size_of::<T>() as u32, adapterId: adapter, id }
    }

    pub(super) fn query() -> Vec<(MonitorInfo, String)> {
        let _dpi = DpiGuard::per_monitor_v2();
        let gdi = gdi_monitors();

        // QueryDisplayConfig can race a topology change (ERROR_INSUFFICIENT_BUFFER): retry a few times.
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
        let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = Vec::new();
        let mut ok = false;
        for _ in 0..3 {
            let (mut np, mut nm) = (0u32, 0u32);
            if unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) } != ERROR_SUCCESS {
                break;
            }
            paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
            modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
            let r = unsafe { QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None) };
            if r == ERROR_SUCCESS {
                paths.truncate(np as usize);
                modes.truncate(nm as usize);
                ok = true;
                break;
            }
        }
        if !ok {
            return Vec::new();
        }

        let mut out = Vec::new();
        for p in &paths {
            let s = &p.sourceInfo;
            let t = &p.targetInfo;

            let mut src_name = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, s.adapterId, s.id),
                ..Default::default()
            };
            let gdi_name = if unsafe { DisplayConfigGetDeviceInfo(&mut src_name.header) } == 0 {
                wstr(&src_name.viewGdiDeviceName)
            } else {
                String::new()
            };

            let mut tgt_name = DISPLAYCONFIG_TARGET_DEVICE_NAME {
                header: header::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, t.adapterId, t.id),
                ..Default::default()
            };
            let (friendly, dev_path, edid_ids) = if unsafe { DisplayConfigGetDeviceInfo(&mut tgt_name.header) } == 0 {
                (wstr(&tgt_name.monitorFriendlyDeviceName), wstr(&tgt_name.monitorDevicePath), Some(tgt_name.edidManufactureId))
            } else {
                (String::new(), String::new(), None)
            };

            let mut color = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO {
                header: header::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
                    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                    t.adapterId,
                    t.id,
                ),
                ..Default::default()
            };
            let hdr = if unsafe { DisplayConfigGetDeviceInfo(&mut color.header) } == 0 {
                // bit0 supported, bit1 enabled, bit2 wideColorEnforced (WCG without HDR).
                let v = unsafe { color.Anonymous.value };
                Some(v & 0b10 != 0 && v & 0b100 == 0)
            } else {
                None
            };

            // Source mode: desktop rectangle in physical pixels (already rotated).
            let src_idx = unsafe { s.Anonymous.modeInfoIdx } as usize;
            let src_mode =
                modes.get(src_idx).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE).map(|m| unsafe { m.Anonymous.sourceMode });
            let gm = gdi.get(&gdi_name);
            let (x, y, w, h) = match (src_mode, gm) {
                (Some(sm), _) => (sm.position.x, sm.position.y, sm.width, sm.height),
                (None, Some(g)) => {
                    (g.rect.left, g.rect.top, (g.rect.right - g.rect.left).max(0) as u32, (g.rect.bottom - g.rect.top).max(0) as u32)
                }
                (None, None) => continue,
            };

            let mut refresh =
                if t.refreshRate.Denominator != 0 { t.refreshRate.Numerator as f32 / t.refreshRate.Denominator as f32 } else { 0.0 };
            if refresh <= 0.0 {
                let tgt_idx = unsafe { t.Anonymous.modeInfoIdx } as usize;
                if let Some(m) = modes.get(tgt_idx).filter(|m| m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET) {
                    let v = unsafe { m.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq };
                    if v.Denominator != 0 {
                        refresh = v.Numerator as f32 / v.Denominator as f32;
                    }
                }
            }
            let refresh = (refresh * 100.0).round() / 100.0;

            let rot = rotation_deg(t.rotation);
            let edid = if dev_path.is_empty() { None } else { read_edid(&dev_path).and_then(|b| parse_edid(&b)) };
            let pnp = edid
                .as_ref()
                .and_then(|e| e.pnp_id.clone())
                .or_else(|| edid_ids.and_then(|v| decode_pnp_id(v.swap_bytes()).or_else(|| decode_pnp_id(v))));
            let (width_in, height_in, diagonal_in) = match edid.as_ref().and_then(|e| e.size_mm) {
                Some(mm) => {
                    let (a, b, c) = physical_inches(mm, rot);
                    (Some(a), Some(b), Some(c))
                }
                None => (None, None, None),
            };
            let name = if !friendly.trim().is_empty() {
                friendly.trim().to_string()
            } else if let Some(n) = edid.as_ref().and_then(|e| e.name.clone()) {
                n
            } else {
                match display_number(&gdi_name) {
                    Some(n) => format!("Display {n}"),
                    None => format!("Display {}", out.len() + 1),
                }
            };
            let id = if !dev_path.is_empty() {
                dev_path.clone()
            } else {
                format!("adapter:{:08x}{:08x}/target:{}", t.adapterId.HighPart as u32, t.adapterId.LowPart, t.id)
            };

            out.push((
                MonitorInfo {
                    id,
                    name,
                    manufacturer: pnp.map(|p| manufacturer_name(&p)),
                    width_px: w,
                    height_px: h,
                    refresh_hz: refresh,
                    x,
                    y,
                    rotation_deg: rot,
                    portrait: h > w,
                    scale: gm.map(|g| g.dpi as f32 / 96.0).unwrap_or(1.0),
                    width_in,
                    height_in,
                    diagonal_in,
                    primary: gm.map(|g| g.primary).unwrap_or(x == 0 && y == 0),
                    hdr,
                },
                gdi_name,
            ));
        }
        out
    }
}

#[cfg(windows)]
pub(crate) use win::DpiGuard;

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }
    /// An LG 32GK850G with its serial numbers blanked (DTD 697 x 392 mm, basic block 70 x 39 cm).
    const LG_32GK850G: &str = "00ffffffffffff001e6d097701000000051c0104a546277806ee91a3544c99260f505421080001010101010101010101010101010101565e00a0a0a0295030203500b9882100001a000000ff0053455249414c30303030303031000000fd001ea558f040010a202020202020000000fc003332474b383530470a202020200144";
    /// An Acer XB273 GX with its serial numbers blanked (DTD 598 x 336 mm, 60 x 34 cm).
    const ACER_XB273: &str = "00ffffffffffff000472460701000000171f0104b53c22783b5b95a5574ea3260c5054b36c00714f818081c081009500b300d1c00101023a801871382d40582c450056502100001e0cdf80a0703840403040350056502100001e000000fd0030f2ffff3c010a202020202020000000fc0058423237332047580a20202020011c";

    #[test]
    fn edid_lg_32gk850g() {
        let e = parse_edid(&hex(LG_32GK850G)).expect("valid edid");
        assert_eq!(e.pnp_id.as_deref(), Some("GSM"));
        assert_eq!(e.product_code, 0x7709);
        assert_eq!(e.name.as_deref(), Some("32GK850G"));
        assert_eq!(e.size_mm, Some((697, 392)));
        let (w, h, d) = physical_inches(e.size_mm.unwrap(), 0);
        assert_eq!((w, h, d), (27.4, 15.4, 31.5));
        let (w, h, _) = physical_inches(e.size_mm.unwrap(), 90);
        assert_eq!((w, h), (15.4, 27.4));
    }

    #[test]
    fn edid_acer_and_fallbacks() {
        let mut e = hex(ACER_XB273);
        let s = parse_edid(&e).unwrap();
        assert_eq!(s.pnp_id.as_deref(), Some("ACR"));
        assert_eq!(s.name.as_deref(), Some("XB273 GX"));
        assert_eq!(s.size_mm, Some((598, 336)));
        // DTD size bytes set to an aspect-ratio code (16 x 9 "mm"): fall back to cm.
        e[54 + 12] = 16;
        e[54 + 13] = 9;
        e[54 + 14] = 0;
        assert_eq!(parse_edid(&e).unwrap().size_mm, Some((600, 340)));
        // Projector style: no size at all.
        e[21] = 0;
        e[22] = 0;
        assert_eq!(parse_edid(&e).unwrap().size_mm, None);
    }

    #[test]
    fn edid_rejects_garbage() {
        assert!(parse_edid(&[0u8; 128]).is_none());
        assert!(parse_edid(&hex(LG_32GK850G)[..100]).is_none());
    }

    #[test]
    fn pnp_and_manufacturer() {
        assert_eq!(decode_pnp_id(0x1e6d).as_deref(), Some("GSM"));
        assert_eq!(decode_pnp_id(0x10ac).as_deref(), Some("DEL"));
        assert_eq!(decode_pnp_id(0), None);
        assert_eq!(manufacturer_name("GSM"), "LG");
        assert_eq!(manufacturer_name("ZZZ"), "ZZZ");
    }

    #[test]
    fn registry_path_from_device_path() {
        let p = r"\\?\DISPLAY#GSM5BBF#5&1a2b3c4&0&UID1#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
        assert_eq!(device_path_to_registry(p), Some(("GSM5BBF".to_string(), "5&1a2b3c4&0&UID1".to_string())));
        assert_eq!(device_path_to_registry(r"\\?\USB#VID_1234#x#{guid}"), None);
        assert_eq!(device_path_to_registry(""), None);
    }

    #[test]
    fn display_numbers() {
        assert_eq!(display_number(r"\\.\DISPLAY1"), Some(1));
        assert_eq!(display_number(r"\\.\DISPLAY12"), Some(12));
        assert_eq!(display_number("garbage"), None);
    }
}
