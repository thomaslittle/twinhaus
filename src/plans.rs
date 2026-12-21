//! Floor plan import: the files people already have become rooms.
//!
//! - Drawings with real geometry (DXF, SVG, IFC, Apple RoomPlan JSON, GeoJSON,
//!   Sweet Home 3D) are read by `floorplan` and turned into rooms at their real
//!   sizes and plan positions, with doors, windows and scanned furniture.
//! - Pictures of plans (PNG, JPG, and PDF pages rendered by Windows) go to the
//!   user's AI, which reads the plan and builds each room.
//! - DWG, SketchUp and USDZ get a specific way forward.

use std::path::{Path, PathBuf};

use gpui::Context;

use crate::app::{ToastKind, Twinhaus};

/// Extensions routed to the floor plan importer (raster plans go to the AI).
pub fn is_plan_ext(ext: &str) -> bool {
    matches!(ext, "dxf" | "dwg" | "svg" | "ifc" | "ifczip" | "json" | "geojson" | "sh3d" | "pdf" | "usdz" | "skp" | "rvt")
}

/// The prompt that goes with pictures of a floor plan.
pub const PLAN_PROMPT: &str = "This is the floor plan of my home. Build every room as its own room (new_room with its real size, and \"at\":[x,z] for where it sits in the plan, in feet from the top-left corner), add the doors and windows you can see, and tell me which dimensions you had to guess.";

/// Renders the first pages of a PDF to PNG files (Windows' own PDF renderer).
#[cfg(target_os = "windows")]
pub fn pdf_pages(path: &Path, max_pages: u32, width: u32, dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    use windows::core::HSTRING;
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Graphics::Imaging::BitmapEncoder;
    use windows::Storage::StorageFile;
    use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};
    struct Apartment(bool);
    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: This guard is dropped on the thread that initialized WinRT.
                unsafe { windows::Win32::System::WinRT::RoUninitialize() };
            }
        }
    }
    // SAFETY: The matching uninitialization is owned by the same-thread guard.
    let initialized = unsafe { windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED) }.is_ok();
    let _apartment = Apartment(initialized);
    let abs = std::path::absolute(path)?;
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(abs.to_string_lossy().as_ref()))?.join()?;
    let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let pages = doc.PageCount()?.clamp(0, max_pages);
    if pages == 0 {
        anyhow::bail!("That PDF has no pages.");
    }
    std::fs::create_dir_all(dir)?;
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("plan").to_string();
    let mut out = Vec::new();
    for i in 0..pages {
        let page = doc.GetPage(i)?;
        let stream = InMemoryRandomAccessStream::new()?;
        let opts = PdfPageRenderOptions::new()?;
        opts.SetDestinationWidth(width)?;
        opts.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
        page.RenderWithOptionsToStreamAsync(&stream, &opts)?.join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut buf = vec![0u8; size as usize];
        reader.ReadBytes(&mut buf)?;
        // Release WinRT's PDF and graphics resources before the apartment ends.
        reader.Close()?;
        stream.Close()?;
        page.Close()?;
        let p = dir.join(format!("{stem}-page{}-{}.png", i + 1, crate::house::now()));
        std::fs::write(&p, &buf)?;
        out.push(p);
    }
    Ok(out)
}

#[cfg(not(target_os = "windows"))]
pub fn pdf_pages(_path: &Path, _max_pages: u32, _width: u32, _dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    anyhow::bail!("PDF plans need Windows' PDF renderer.")
}

impl Twinhaus {
    /// File picker for a floor plan.
    pub fn pick_plan(&mut self, cx: &mut Context<Self>) {
        if crate::kit_gate::intercept_effect("picker:floor-plan") {
            return;
        }
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import a floor plan".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |app, cx| app.import_plan(p, cx));
                }
            }
        })
        .detach();
    }

    pub fn import_plan(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("that file").to_string();
        match ext.as_str() {
            "pdf" => {
                self.toast(format!("Reading {name}"), ToastKind::Info, cx);
                let dir = crate::app::data_dir().join("attachments");
                let task = cx.background_executor().spawn(async move { pdf_pages(&path, 2, 2000, &dir) });
                cx.spawn(async move |this, cx| {
                    let result = task.await;
                    let _ = this.update(cx, |app, cx| match result {
                        Ok(pages) => app.plan_to_ai(pages, cx),
                        Err(e) => app.toast(format!("Couldn't read {name}: {e}"), ToastKind::Warn, cx),
                    });
                })
                .detach();
            }
            "dwg" => self.toast(
                "Twinhaus can't open DWG. Save it as DXF from your CAD app, or convert it with the free ODA File Converter.",
                ToastKind::Info,
                cx,
            ),
            "skp" => {
                self.toast("Twinhaus can't open SketchUp files yet. Export a 2D plan as DXF or PDF and drop that in.", ToastKind::Info, cx)
            }
            "usdz" => self.toast(
                "For a RoomPlan scan, export the room as JSON from your scanning app, or drop a screenshot of the plan.",
                ToastKind::Info,
                cx,
            ),
            _ => self.import_vector_plan(path, cx),
        }
    }

    /// Pictures of a plan: attach them and set up the prompt.
    pub fn plan_to_ai(&mut self, images: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.studio.attachments.clear();
        self.add_attachments(images);
        self.studio.tab = crate::studio::Tab::Studio;
        if let Some(c) = &self.studio.composer {
            c.update(cx, |t, cx| t.set_text(PLAN_PROMPT, cx));
        }
        self.toast("Your plan is attached. Press Send and your AI builds each room.", ToastKind::Ok, cx);
        cx.notify();
    }
}

/// Catalog kind for scanned furniture (Apple RoomPlan categories and friends).
pub fn furniture_kind(category: &str) -> &'static str {
    match category.to_ascii_lowercase().as_str() {
        "bed" => "bed.queen",
        "sofa" | "couch" => "sofa",
        "chair" => "chair",
        "table" => "table",
        "storage" | "cabinet" | "dresser" => "dresser",
        "shelf" | "bookshelf" => "shelf",
        "refrigerator" | "fridge" => "fridge",
        "television" | "tv" => "tv.stand",
        "stove" | "oven" | "sink" | "dishwasher" => "counter",
        "plant" => "plant",
        _ => "box",
    }
}

/// The ops that build every room of an imported plan. Rooms keep their plan
/// positions; storeys sit side by side so the whole-house view shows them all.
pub fn plan_ops(boxes: &[crate::floorplan::RoomBox]) -> Vec<serde_json::Value> {
    use serde_json::json;
    let mut levels: Vec<(String, f32)> = Vec::new();
    for b in boxes {
        if !levels.iter().any(|(n, _)| *n == b.level) {
            levels.push((b.level.clone(), b.elevation_ft));
        }
    }
    levels.sort_by(|a, b| a.1.total_cmp(&b.1));
    let width = boxes.iter().map(|b| b.origin_ft[0] + b.w).fold(0.0f32, f32::max);
    let mut ops = Vec::new();
    for b in boxes {
        let li = levels.iter().position(|(n, _)| *n == b.level).unwrap_or(0);
        let name = if levels.len() > 1 { format!("{} ({})", b.name, b.level) } else { b.name.clone() };
        let ox = b.origin_ft[0] + li as f32 * (width + 8.0);
        ops.push(json!({"new_room": {"name": name, "size": [b.w.clamp(6.0, 60.0), b.d.clamp(6.0, 60.0), b.h.clamp(6.5, 16.0)], "at": [ox, b.origin_ft[1]]}}));
        for (k, door) in b.doors.iter().enumerate() {
            ops.push(json!({"add": {"kind": "door", "id": format!("door{}", k + 1), "wall": door.wall, "at": door.at(), "size": [door.width.clamp(1.5, 8.0), door.height.clamp(5.0, 9.0), 0.3]}}));
        }
        for (k, win) in b.windows.iter().enumerate() {
            ops.push(json!({"add": {"kind": "window", "id": format!("window{}", k + 1), "wall": win.wall, "at": win.at(), "size": [win.width.clamp(1.0, 16.0), win.height.clamp(1.0, 9.0), 0.3]}}));
        }
        for f in &b.furniture {
            let kind = furniture_kind(&f.category);
            let mut add = json!({"kind": kind, "at": f.at, "yaw": -f.yaw_deg, "label": crate::prefabs::pretty(kind)});
            if kind != "tv.stand" {
                add["size"] = json!(f.size);
            }
            if kind == "box" {
                add["label"] = json!(f.category.clone());
            }
            ops.push(json!({ "add": add }));
        }
    }
    ops
}

impl Twinhaus {
    /// DXF, SVG, IFC, RoomPlan JSON, GeoJSON, Sweet Home 3D, and Twinhaus houses.
    pub fn import_vector_plan(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("that file").to_string();
        // A Twinhaus house file imports as a house.
        if crate::house::House::from_file(&path).is_ok() {
            self.import_from(&path, cx);
            return;
        }
        self.toast(format!("Reading {name}"), ToastKind::Info, cx);
        let p = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { crate::floorplan::import(&p).map(|plan| (crate::floorplan::to_room_boxes(&plan), plan.warnings.clone())) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |app, cx| match result {
                Ok((boxes, warnings)) => app.build_from_plan(&name, boxes, warnings, cx),
                Err(crate::floorplan::ImportError::NeedsVision { .. }) => app.plan_to_ai(vec![path.clone()], cx),
                Err(e) => app.toast(e.to_string(), ToastKind::Warn, cx),
            });
        })
        .detach();
    }

    pub fn build_from_plan(&mut self, file: &str, boxes: Vec<crate::floorplan::RoomBox>, warnings: Vec<String>, cx: &mut Context<Self>) {
        if boxes.is_empty() {
            self.toast(format!("Couldn't make out any rooms in {file}. A cleaner drawing or a DXF usually works."), ToastKind::Warn, cx);
            return;
        }
        if self.studio.onboarding() {
            self.finish_onboarding(false, cx);
        }
        // An empty starter room makes way for the real ones.
        let starter =
            (self.house.rooms.len() == 1 && self.home.items.is_empty() && self.home.template.is_none()).then_some(self.house.active);
        let n = boxes.len();
        let ops = plan_ops(&boxes);
        let label = format!("Imported {n} {} from {file}", if n == 1 { "room" } else { "rooms" });
        self.user_ops(serde_json::Value::Array(ops), &label, cx);
        if let Some(i) = starter {
            if self.house.rooms.len() > 1 {
                self.delete_room(i, cx);
            }
        }
        let irregular = boxes.iter().filter(|b| b.irregular).count();
        let mut note = label.clone();
        if irregular > 0 {
            note.push_str(&format!(". {irregular} odd-shaped {} became rectangles", if irregular == 1 { "room" } else { "rooms" }));
        }
        if let Some(w) = warnings.first() {
            log::info!("floor plan: {w}");
        }
        self.toast(note, ToastKind::Ok, cx);
        if self.house.rooms.len() > 1 {
            self.enter_house_view(cx);
        }
    }
}
