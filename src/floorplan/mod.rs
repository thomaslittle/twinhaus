//! Floor plan import for Twinhaus.
//!
//! Turns the files homeowners actually have into one normalized
//! [`FloorPlan`] (feet, plan view, origin at the min corner), and converts
//! that into axis-aligned [`RoomBox`]es for the app's room model.
//!
//! ```no_run
//! let plan = floorplan::import(std::path::Path::new("house.dxf"))?;
//! for b in floorplan::to_room_boxes(&plan) {
//!     println!("{} {:.1} x {:.1} ft", b.name, b.w, b.d);
//! }
//! # Ok::<(), floorplan::ImportError>(())
//! ```
//!
//! Formats: DXF (ASCII), SVG, IFC (STEP, IFC2X3/IFC4, plain or zipped),
//! Apple RoomPlan JSON, GeoJSON, Sweet Home 3D (.sh3d / Home.xml), simple
//! JSON room lists and this crate's own FloorPlan JSON. Pictures and PDFs
//! are recognised by [`sniff`] so the app can route them to a vision model;
//! DWG, SketchUp, USDZ, Revit and meshes get specific conversion advice.
//!
//! The module tree only uses `super::` paths, so the files can be copied into
//! another crate as `floorplan/mod.rs` (this file) plus siblings.

mod arrange;
mod boxes;
mod build;
mod dxf;
mod geom;
mod ifc;
mod jsonplan;
mod model;
mod names;
mod roomplan;
mod sh3d;
mod sniff;
mod svg;
mod zip;

use std::fmt;
use std::path::Path;

#[allow(unused_imports)]
pub use boxes::{align_plan, dominant_angle_deg, to_room_boxes, to_room_boxes_with, BoxFurniture, BoxOptions, RoomBox, WallItem};
#[allow(unused_imports)]
pub use model::{FloorPlan, Furniture, Level, Opening, OpeningKind, Room, Wall};
#[allow(unused_imports)]
pub use names::{guess_kind, normalize_room_name, parse_dims_ft};
#[allow(unused_imports)]
pub use sniff::{sniff, sniff_bytes, FileKind, Route};

/// Why a file could not be imported. `Display` gives a user-facing sentence.
#[derive(Clone, Debug, PartialEq)]
pub enum ImportError {
    Io {
        path: String,
        message: String,
    },
    Empty,
    /// A picture or PDF: route it to a vision model.
    NeedsVision {
        kind: FileKind,
    },
    /// A known format this crate cannot read; see [`FileKind::guidance`].
    Unsupported {
        kind: FileKind,
    },
    /// The contents do not match any supported format.
    Unrecognized {
        name: String,
        kind: FileKind,
    },
    Malformed {
        format: &'static str,
        detail: String,
    },
    NoGeometry {
        format: &'static str,
        detail: String,
    },
}

impl ImportError {
    /// The detected file kind, when known.
    pub fn kind(&self) -> Option<FileKind> {
        match self {
            ImportError::NeedsVision { kind } | ImportError::Unsupported { kind } | ImportError::Unrecognized { kind, .. } => Some(*kind),
            ImportError::Empty => Some(FileKind::Empty),
            _ => None,
        }
    }
}

fn cap(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Io { path, message } => write!(f, "Could not open {path}: {message}."),
            ImportError::Empty => write!(f, "The file is empty."),
            ImportError::NeedsVision { kind } => write!(f, "{}", kind.guidance()),
            ImportError::Unsupported { kind } => write!(f, "{} files cannot be imported directly. {}", cap(kind.label()), kind.guidance()),
            ImportError::Unrecognized { name, kind } => {
                let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                let claimed = match ext.as_str() {
                    "dxf" => Some("a DXF drawing"),
                    "svg" => Some("an SVG drawing"),
                    "ifc" => Some("an IFC model"),
                    "json" | "geojson" => Some("a floor plan JSON file"),
                    "sh3d" => Some("a Sweet Home 3D project"),
                    _ => None,
                };
                let what = match kind {
                    FileKind::Unknown => "binary data of an unknown type".to_string(),
                    k => format!("a {}", k.label()),
                };
                match claimed {
                    Some(c) => write!(f, "{name} is named like {c}, but its contents are {what}. The file may be damaged or mislabelled."),
                    None => write!(f, "{name} does not look like a floor plan (its contents are {what}). {}", kind.guidance()),
                }
            }
            ImportError::Malformed { format, detail } => write!(f, "This {format} file could not be read: {detail}."),
            ImportError::NoGeometry { format, detail } => write!(f, "No floor plan was found in this {format} file: {detail}."),
        }
    }
}

impl std::error::Error for ImportError {}

/// Imports a plan file, detecting the format from its contents.
pub fn import(path: &Path) -> Result<FloorPlan, ImportError> {
    let bytes = std::fs::read(path).map_err(|e| ImportError::Io { path: path.display().to_string(), message: e.to_string() })?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    import_bytes(name, &bytes)
}

/// Imports from memory. `name` (a file name) is only used for messages and tie-breaks.
pub fn import_bytes(name: &str, bytes: &[u8]) -> Result<FloorPlan, ImportError> {
    let kind = sniff_bytes(name, bytes);
    match kind {
        FileKind::Empty => Err(ImportError::Empty),
        FileKind::Dxf => dxf::import(bytes),
        FileKind::Svg => svg::import(bytes),
        FileKind::Ifc => ifc::import(bytes),
        FileKind::IfcZip => match zip::find_read(bytes, |n| n.ends_with(".ifc")) {
            Some(Ok((_, data))) => ifc::import(&data),
            Some(Err(e)) => Err(ImportError::Malformed { format: "zipped IFC", detail: e }),
            None => Err(ImportError::Malformed { format: "zipped IFC", detail: "the archive has no .ifc file inside".into() }),
        },
        FileKind::RoomPlanJson => roomplan::import(bytes),
        FileKind::GeoJson => jsonplan::import_geojson(bytes),
        FileKind::FloorPlanJson => jsonplan::import_native(bytes),
        FileKind::RoomListJson => jsonplan::import_room_list(bytes),
        FileKind::SweetHome3d => sh3d::import_zip(bytes),
        FileKind::SweetHome3dXml => sh3d::import_xml(bytes),
        FileKind::Json => match serde_json::from_slice::<serde_json::Value>(bytes) {
            Err(e) => Err(ImportError::Malformed { format: "JSON", detail: format!("the JSON is invalid or cut off ({e})") }),
            Ok(_) => Err(ImportError::Unrecognized { name: name.to_string(), kind }),
        },
        k => match k.route() {
            Route::Vision => Err(ImportError::NeedsVision { kind: k }),
            Route::Convert => Err(ImportError::Unsupported { kind: k }),
            _ => Err(ImportError::Unrecognized { name: name.to_string(), kind: k }),
        },
    }
}
