//! Content-based file type detection, with guidance for files we cannot import.

use std::path::Path;

use super::zip;

/// What a file is, decided from its bytes (the extension only breaks ties).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    // Importable.
    Dxf,
    Svg,
    Ifc,
    IfcZip,
    RoomPlanJson,
    GeoJson,
    /// This crate's own `FloorPlan` JSON (round trip).
    FloorPlanJson,
    /// A simple `{ "rooms": [...] }` list.
    RoomListJson,
    SweetHome3d,
    SweetHome3dXml,
    // Raster / documents: route to a vision model.
    Png,
    Jpeg,
    Gif,
    Webp,
    Heic,
    Avif,
    Tiff,
    Bmp,
    Pdf,
    // Known but not importable here.
    DxfBinary,
    Dwg,
    SketchUp,
    Usdz,
    Usd,
    Glb,
    Gltf,
    Obj,
    Fbx,
    Stl,
    Ply,
    E57,
    Las,
    Revit,
    OleCompound,
    Step,
    Zip,
    Gzip,
    Json,
    Xml,
    Text,
    Empty,
    /// The path could not be opened or read.
    Unreadable,
    Unknown,
}

/// What the app should do with a file of a given kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// `import` / `import_bytes` will read it.
    Import,
    /// A picture or PDF of a plan: hand it to a vision-capable model.
    Vision,
    /// A known format that must be converted or re-exported first (see [`FileKind::guidance`]).
    Convert,
    /// Nothing usable.
    Unsupported,
}

impl FileKind {
    pub fn route(self) -> Route {
        use FileKind::*;
        match self {
            Dxf | Svg | Ifc | IfcZip | RoomPlanJson | GeoJson | FloorPlanJson | RoomListJson | SweetHome3d | SweetHome3dXml => {
                Route::Import
            }
            Png | Jpeg | Gif | Webp | Heic | Avif | Tiff | Bmp | Pdf => Route::Vision,
            DxfBinary | Dwg | SketchUp | Usdz | Usd | Glb | Gltf | Obj | Fbx | Stl | Ply | E57 | Las | Revit | Step | Gzip => {
                Route::Convert
            }
            OleCompound | Zip | Json | Xml | Text | Empty | Unreadable | Unknown => Route::Unsupported,
        }
    }

    pub fn is_importable(self) -> bool {
        self.route() == Route::Import
    }

    /// True for pictures and PDFs, which need vision rather than parsing.
    pub fn is_raster_or_pdf(self) -> bool {
        self.route() == Route::Vision
    }

    /// Short human name.
    pub fn label(self) -> &'static str {
        use FileKind::*;
        match self {
            Dxf => "DXF drawing",
            Svg => "SVG drawing",
            Ifc => "IFC building model",
            IfcZip => "zipped IFC model",
            RoomPlanJson => "Apple RoomPlan scan (JSON)",
            GeoJson => "GeoJSON",
            FloorPlanJson => "floor plan JSON",
            RoomListJson => "room list JSON",
            SweetHome3d => "Sweet Home 3D project",
            SweetHome3dXml => "Sweet Home 3D Home.xml",
            Png => "PNG image",
            Jpeg => "JPEG image",
            Gif => "GIF image",
            Webp => "WebP image",
            Heic => "HEIC photo",
            Avif => "AVIF image",
            Tiff => "TIFF image",
            Bmp => "BMP image",
            Pdf => "PDF document",
            DxfBinary => "binary DXF drawing",
            Dwg => "AutoCAD DWG drawing",
            SketchUp => "SketchUp model",
            Usdz => "USDZ 3D model",
            Usd => "USD 3D scene",
            Glb => "glTF binary model",
            Gltf => "glTF model",
            Obj => "OBJ mesh",
            Fbx => "FBX model",
            Stl => "STL mesh",
            Ply => "PLY point cloud or mesh",
            E57 => "E57 point cloud",
            Las => "LAS point cloud",
            Revit => "Revit project",
            OleCompound => "Microsoft compound document",
            Step => "STEP CAD model",
            Zip => "ZIP archive",
            Gzip => "gzip-compressed file",
            Json => "JSON file",
            Xml => "XML file",
            Text => "text file",
            Empty => "empty file",
            Unreadable => "unreadable file",
            Unknown => "unrecognised file",
        }
    }

    /// One or two sentences telling the user what to do with this kind of file.
    pub fn guidance(self) -> &'static str {
        use FileKind::*;
        match self {
            Dxf | Svg | Ifc | IfcZip | RoomPlanJson | GeoJson | FloorPlanJson | RoomListJson | SweetHome3d | SweetHome3dXml => "This file can be imported directly.",
            Png | Jpeg | Gif | Webp | Heic | Avif | Tiff | Bmp => {
                "This is a picture of a plan, not a drawing with measurements. It needs to be read visually; include one known room size or a scale bar so dimensions come out right."
            }
            Pdf => "PDF plans are read visually, page by page. If your architect or app can export DXF, SVG or IFC instead, that gives exact dimensions.",
            DxfBinary => "This is a binary DXF. Open it in your CAD app and save it as an ASCII DXF, then import that.",
            Dwg => {
                "DWG is AutoCAD's closed format. Save it as DXF from your CAD app (Save As, AutoCAD DXF), or convert it with a free tool such as ODA File Converter, then import the DXF."
            }
            SketchUp => "SketchUp models cannot be read directly. In SketchUp, use File, Export, 2D Graphic or 3D Model and choose DXF (Pro) or export an IFC, then import that.",
            Usdz | Usd => {
                "USDZ is a 3D model, often from an iPhone room scan. Reading it would need a full USD parser. Export the scan as RoomPlan JSON, DXF or SVG from your scanning app instead (most, such as Polycam, magicplan and Canvas, offer DXF)."
            }
            Glb | Gltf | Obj | Fbx | Stl | Ply => "This is a 3D mesh without room information. Export a floor plan (DXF, SVG or RoomPlan JSON) from the app that made it.",
            E57 | Las => "This is a point cloud. Floor plans cannot be extracted from raw points here; export a floor plan (DXF or IFC) from your scanning software.",
            Revit => "Revit projects cannot be read directly. In Revit, export to IFC (File, Export, IFC) or DXF, then import that.",
            Step => "This is a STEP CAD model, not an IFC building model. Export IFC or DXF from your CAD app instead.",
            Gzip => "This file is gzip-compressed (for example .svgz). Decompress it first, then import the result.",
            OleCompound => "This looks like an older Microsoft Office or Revit file, which cannot be read. Export the plan as DXF, SVG, IFC or PDF.",
            Zip => "This ZIP archive does not contain a floor plan we recognise (IFC, Sweet Home 3D). Unzip it and import the plan file inside.",
            Json => "This JSON file is not a RoomPlan scan, GeoJSON, or room list we recognise.",
            Xml => "This XML file is not an SVG or Sweet Home 3D plan.",
            Text => "This text file is not a DXF, IFC or SVG drawing.",
            Empty => "The file is empty.",
            Unreadable => "The file could not be opened. Check that it still exists and is not locked by another app.",
            Unknown => "The file type was not recognised. Supported plans are DXF, SVG, IFC, RoomPlan JSON, GeoJSON and Sweet Home 3D; pictures and PDFs are read visually.",
        }
    }
}

fn ext_of(name: &str) -> String {
    Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// Sniffs a file by content (reads the head; ZIP and JSON files are read whole).
/// Returns [`FileKind::Unreadable`] when the file cannot be opened.
pub fn sniff(path: &Path) -> FileKind {
    sniff_io(path).unwrap_or(FileKind::Unreadable)
}

fn sniff_io(path: &Path) -> std::io::Result<FileKind> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // Zip and JSON need the whole file to be sure; others only the head.
    let mut head = Vec::new();
    f.by_ref().take(64 * 1024).read_to_end(&mut head)?;
    let needs_all = head.starts_with(b"PK") || head.iter().find(|b| !b.is_ascii_whitespace()).is_some_and(|b| *b == b'{' || *b == b'[');
    if needs_all && len as usize > head.len() && len < 512 * 1024 * 1024 {
        let mut rest = Vec::new();
        f.read_to_end(&mut rest)?;
        head.extend(rest);
    }
    Ok(sniff_bytes(name, &head))
}

fn starts_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay[..needle.len()].eq_ignore_ascii_case(needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn contains_ci(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// Sniffs bytes; `name` is only a tie-breaker.
pub fn sniff_bytes(name: &str, bytes: &[u8]) -> FileKind {
    use FileKind::*;
    let ext = ext_of(name);
    if bytes.iter().all(|b| b.is_ascii_whitespace()) {
        return Empty;
    }
    let b = bytes;
    // Binary magic numbers.
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Png;
    }
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Jpeg;
    }
    if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        return Gif;
    }
    if b.len() >= 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return Webp;
    }
    if b.len() >= 12 && &b[4..8] == b"ftyp" {
        let brand = &b[8..12];
        if brand == b"avif" || brand == b"avis" {
            return Avif;
        }
        if [b"heic", b"heix", b"hevc", b"heim", b"heis", b"mif1", b"msf1"].iter().any(|x| brand == *x) {
            return Heic;
        }
    }
    if b.starts_with(b"II*\0") || b.starts_with(b"MM\0*") {
        return Tiff;
    }
    if b.starts_with(b"BM") && b.len() > 26 && ext == "bmp" {
        return Bmp;
    }
    if b.starts_with(b"%PDF") || (b.len() < 2048 && contains(b, b"%PDF-")) || contains(&b[..b.len().min(1024)], b"%PDF-") {
        return Pdf;
    }
    if b.len() >= 6 && b.starts_with(b"AC10") && b[4].is_ascii_digit() && b[5].is_ascii_digit() {
        return Dwg;
    }
    if b.starts_with(b"AutoCAD Binary DXF") {
        return DxfBinary;
    }
    // SketchUp: UTF-16LE "SketchUp Model" near the start.
    let su: Vec<u8> = "SketchUp".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    if contains(&b[..b.len().min(64)], &su) {
        return SketchUp;
    }
    if b.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]) {
        return if ext == "rvt" || ext == "rfa" || ext == "rte" { Revit } else { OleCompound };
    }
    if b.starts_with(b"PXR-USDC") {
        return Usd;
    }
    if b.starts_with(b"glTF") {
        return Glb;
    }
    if b.starts_with(b"Kaydara FBX Binary") {
        return Fbx;
    }
    if b.starts_with(b"ASTM-E57") {
        return E57;
    }
    if b.starts_with(b"LASF") {
        return Las;
    }
    if b.starts_with(&[0x1F, 0x8B]) {
        return Gzip;
    }
    if b.starts_with(b"PK\x03\x04") || b.starts_with(b"PK\x05\x06") {
        let names = zip::entry_names(b).unwrap_or_default();
        let lower: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
        if lower.iter().any(|n| n.ends_with(".usdc") || n.ends_with(".usda") || n.ends_with(".usd")) {
            return Usdz;
        }
        if lower.iter().any(|n| n == "home.xml") || (lower.iter().any(|n| n == "home") && ext == "sh3d") {
            return SweetHome3d;
        }
        if lower.iter().any(|n| n.ends_with(".ifc")) {
            return IfcZip;
        }
        if ext == "usdz" {
            return Usdz;
        }
        if ext == "sh3d" {
            return SweetHome3d;
        }
        return Zip;
    }
    // Text formats.
    let text_like = b.iter().take(4096).filter(|&&c| c == 0 || (c < 0x09) || (0x0E..0x20).contains(&c) && c != 0x1B).count() == 0;
    if !text_like {
        if b.starts_with(b"ply") {
            return Ply;
        }
        if ext == "stl" && b.len() > 84 {
            return Stl;
        }
        return Unknown;
    }
    let head = &b[..b.len().min(64 * 1024)];
    let trimmed: &[u8] = {
        let mut s = head;
        if s.starts_with(&[0xEF, 0xBB, 0xBF]) {
            s = &s[3..];
        }
        let i = s.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(s.len());
        &s[i..]
    };
    if starts_ci(trimmed, b"ISO-10303-21") {
        let h = &head[..head.len().min(8192)];
        return if contains_ci(h, b"IFC2X") || contains_ci(h, b"IFC4") || contains_ci(h, b"'IFC") { Ifc } else { Step };
    }
    if looks_like_dxf(trimmed) {
        return Dxf;
    }
    if trimmed.starts_with(b"#usda") {
        return Usd;
    }
    if trimmed.starts_with(b"ply") {
        return Ply;
    }
    if trimmed.starts_with(b"<") {
        if contains_ci(head, b"<svg") {
            return Svg;
        }
        if contains(head, b"<home") && (contains(head, b"<wall") || contains(head, b"<room") || contains(head, b"wallHeight")) {
            return SweetHome3dXml;
        }
        return Xml;
    }
    if trimmed.starts_with(b"{") || trimmed.starts_with(b"[") {
        return sniff_json(b);
    }
    if starts_ci(trimmed, b"solid ") && contains(head, b"facet") {
        return Stl;
    }
    let s = String::from_utf8_lossy(&head[..head.len().min(4096)]);
    let obj_lines = s.lines().filter(|l| l.starts_with("v ") || l.starts_with("f ") || l.starts_with("vn ")).count();
    if obj_lines > 3 {
        return Obj;
    }
    if ext == "gltf" {
        return Gltf;
    }
    Text
}

fn looks_like_dxf(t: &[u8]) -> bool {
    // Group code 0 followed by SECTION, or a 999 comment first.
    let s = String::from_utf8_lossy(&t[..t.len().min(512)]);
    let mut lines = s.lines().map(str::trim);
    match (lines.next(), lines.next()) {
        (Some("0"), Some(v)) => v.eq_ignore_ascii_case("SECTION"),
        (Some("999"), _) => s.contains("SECTION"),
        _ => false,
    }
}

fn sniff_json(b: &[u8]) -> FileKind {
    use FileKind::*;
    let v: serde_json::Value = match serde_json::from_slice(b) {
        Ok(v) => v,
        Err(_) => return Json,
    };
    let obj = match &v {
        serde_json::Value::Object(o) => o,
        serde_json::Value::Array(a) => {
            // A bare array of rooms.
            if a.iter().any(|r| r.get("name").is_some() && (r.get("w").is_some() || r.get("width").is_some() || r.get("polygon").is_some()))
            {
                return RoomListJson;
            }
            return Json;
        }
        _ => return Json,
    };
    if obj.get("asset").is_some_and(|a| a.get("version").is_some()) {
        return Gltf;
    }
    let is_capture = |o: &serde_json::Map<String, serde_json::Value>| {
        o.get("walls").is_some_and(|w| w.is_array())
            && (o.contains_key("doors")
                || o.contains_key("windows")
                || o.contains_key("openings")
                || o.contains_key("objects")
                || o.contains_key("floors"))
    };
    if is_capture(obj)
        || obj.get("rooms").and_then(|r| r.as_array()).is_some_and(|rs| rs.iter().any(|r| r.as_object().is_some_and(is_capture)))
    {
        return RoomPlanJson;
    }
    match obj.get("type").and_then(|t| t.as_str()) {
        Some("FeatureCollection") | Some("Feature") | Some("Polygon") | Some("MultiPolygon") => return GeoJson,
        _ => {}
    }
    if obj.contains_key("levels") && obj.contains_key("source") {
        return FloorPlanJson;
    }
    if obj.get("rooms").is_some_and(|r| r.is_array()) {
        return RoomListJson;
    }
    Json
}
