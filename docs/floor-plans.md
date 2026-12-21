# Floor plans

Twinhaus turns the plans people actually have into rooms. Vector formats are read directly by the app. Pictures and PDFs go to the user's AI, which reads dimensions off the page.

## Supported formats

| Format | Where it comes from | What is read |
| --- | --- | --- |
| DXF (ASCII) | AutoCAD, DraftSight, LibreCAD, most CAD apps | Wall lines and polylines, rooms from closed outlines and text labels, door and window blocks, arcs, `$INSUNITS` or a units guess, rotated plans |
| SVG | Floor plan web tools, Illustrator, Inkscape | Paths, rects, polygons and transforms, room labels, scale from `viewBox` and units |
| IFC (`.ifc`, `.ifczip`) | Revit, ArchiCAD, BricsCAD, FreeCAD | Storeys, `IfcSpace` rooms, walls, doors and windows (IFC2X3 and IFC4) |
| Apple RoomPlan JSON | iPhone and iPad LiDAR scans | Walls, doors, windows, openings and categorised furniture |
| GeoJSON | GIS and indoor mapping tools | Room polygons with `name` properties |
| Sweet Home 3D (`.sh3d`, `Home.xml`) | Sweet Home 3D | Rooms, walls, doors, windows and furniture |
| JSON room list | Hand written or generated | `{"units": "m", "rooms": [{"name": "Studio", "w": 5, "d": 4, "x": 0, "y": 0}]}`, with sizes or polygons |
| Twinhaus house JSON | Export from Twinhaus | The whole house, as an import |
| PDF | Listing brochures, builder plans | Rendered with Windows' PDF engine, then sent to the AI |
| PNG, JPG and other images | Photos and screenshots of plans | Sent to the AI |
| DWG, SketchUp, USDZ, Revit | Proprietary formats | Not read. The app explains how to export a supported format |

Formats are detected from file contents, not the extension, so a mislabelled file still imports, and a damaged one gets a clear message.

## How an import works

```
file ──▶ sniff()            content-based format detection
     ──▶ <format>::import() → FloorPlan   (feet, plan view, origin at the min corner)
     ──▶ to_room_boxes()    → RoomBox[]   (axis-aligned rooms, walls snapped, doors and windows on walls)
     ──▶ plans::plan_ops()  → home_apply ops (new_room with "at", door, window, furniture)
     ──▶ user_ops()         one undoable revision, then the house view opens
```

- Odd-shaped rooms become their bounding rectangle, and the toast says how many.
- Multi-storey plans place each storey side by side so the whole-house view shows them all.
- Readers report recoverable problems as warnings instead of failing (a truncated DXF still imports what it can).

## Code map

| File | Role |
| --- | --- |
| `src/floorplan/mod.rs` | Public API: `import`, `import_bytes`, `ImportError`, re-exports |
| `src/floorplan/sniff.rs` | Format detection and routing advice for unsupported files |
| `src/floorplan/model.rs` | The normalized `FloorPlan`: levels, rooms, walls, openings, furniture |
| `src/floorplan/dxf.rs`, `svg.rs`, `ifc.rs`, `roomplan.rs`, `jsonplan.rs`, `sh3d.rs` | One reader per format |
| `src/floorplan/build.rs`, `geom.rs`, `arrange.rs` | Finding rooms from walls, polygon helpers, laying out storeys |
| `src/floorplan/boxes.rs` | `FloorPlan` to axis-aligned `RoomBox`es for the app's room model |
| `src/floorplan/names.rs` | Room name normalisation and dimension parsing (`12'6" x 10'`) |
| `src/floorplan/zip.rs` | A small zip reader for `.ifczip` and `.sh3d` |
| `src/plans.rs` | App side: picking files, PDF rendering, AI hand-off, building rooms |

The `floorplan` module only uses `super::` paths and has no app dependencies, so it can be lifted into its own crate.

## Adding a format

1. Add a `FileKind` variant and detection in `src/floorplan/sniff.rs`. Detect from content first and use the extension only as a tie-break.
2. Write `src/floorplan/<format>.rs` with `pub fn import(bytes: &[u8]) -> Result<FloorPlan, ImportError>`. Convert to feet and put the origin at the min corner.
3. Route the new kind in `import_bytes` in `src/floorplan/mod.rs`, and add the extension to `is_plan_ext` in `src/plans.rs`.
4. Add fixtures under `tests/fixtures/plans/`: a good file, and a broken or empty one. Extend `floor_plans_become_rooms` in `src/tests.rs` with the expected room count.
5. Add the format to the table above and to the user guide.
