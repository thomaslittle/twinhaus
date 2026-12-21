# Agent tools

Twinhaus never asks a model to generate geometry. The app owns a **home document** (rooms, finishes and items in feet) and a **prefab library** of about 40 parametric kinds. An agent only says *what* goes *where*; the app compiles that into a 3D scene in milliseconds.

That keeps building a full room down to **one tool call and about 2k tokens** on the user's own plan.

## The four tools

The same tools are served to the in-app studio agent and to any external MCP client.

| Tool | Input | What it returns |
| --- | --- | --- |
| `home_read` | `{ "plan"?: bool }` | The rooms in the house, then the open room's size, finishes and roof, and every item on one line (`bed bed.queen @7.0,3.6 - 0° 5.1x2.2x6.8`). `plan: true` adds an ASCII floor plan at 0.5 ft per character. |
| `home_apply` | `{ "ops": [ ... ] }` | Applies every op in one batch. Replies with one line per op (`ok`, `warn` or `ERR`), overlap warnings and the piece count. The batch becomes one undoable revision. |
| `catalog` | `{}` | Every placeable kind with its default size. |
| `devices` | `{}` | Monitors, network devices and Hue lights, and which item each is bound to. |

## Ops

Each op is a one-key object. Units are feet and degrees. The full, model-facing reference with coordinates, mounts and good habits is the builder skill, [`skills/twinhaus/SKILL.md`](../skills/twinhaus/SKILL.md). It is the source of truth and ships inside the binary.

| Op | Example |
| --- | --- |
| `room` | `{"room": {"size": [16, 10, 7], "walls": "foil", "floor": "oak", "roof": "arch", "peak": 10}}` |
| `add` | `{"add": {"kind": "bed.queen", "id": "bed", "at": [11, 4], "yaw": 0, "color": "navy"}}` |
| `add` (wall) | `{"add": {"kind": "tv", "wall": "left", "at": [5, 4.5], "inches": 75}}` |
| `add` (picture) | `{"add": {"kind": "art", "wall": "back", "at": [8, 5], "image": 1}}` |
| `add` (custom) | `{"add": {"kind": "custom", "id": "mesh_chair", "at": [5, 3], "parts": [{"box": {...}}, {"cyl": {...}}]}}` |
| `move` | `{"move": {"id": "bed", "at": [12, 5]}}` or `{"move": {"id": "tv", "wall": "back", "at": [8, 4.5]}}` |
| `rotate` | `{"rotate": {"id": "bed", "yaw": 90}}` |
| `set` | `{"set": {"id": "rug", "color": "#7a5c3e", "size": [8, 0.05, 5]}}` |
| `remove` | `{"remove": "plant2"}` |
| `light` | `{"light": {"id": "floor_lamp", "on": true, "bri": 60, "ct": 2700}}` (drives the real Hue light) |
| `scene` | `{"scene": "warm"}` (`warm`, `focus`, `movie`, `night`, `party`) |
| `template` | `{"template": "garden_studio"}` or `{"template": "empty"}` |
| `focus` | `{"focus": "bed"}` (eases the camera to it) |
| `new_room` | `{"new_room": {"name": "Kitchen", "size": [12, 10, 8], "at": [16, 0]}}` (later ops build this room) |
| `open_room`, `rename_room`, `remove_room` | `{"open_room": "Bedroom"}`, `{"rename_room": {"from": "Room 2", "to": "Office"}}` |

## How a call flows

```
MCP client ──HTTP──▶ mcp.rs (loopback server, bearer token)
studio agent ──────▶ studio.rs  handle_tool()
                          │
                          ├─ home_read  → home::summary()
                          └─ home_apply → resolve image refs → run_ops()
                                             ├─ house ops (new_room, open_room, ...) → house.rs
                                             └─ room ops → home::apply()  → Home document
                                                                 │
                                       history revision ◀────────┤
                                                                 ▼
                                       home::compile() → prefabs::build() → gpu_scene → renderer
```

Every agent batch records a baseline revision first, so Undo always returns to exactly what the user saw before the batch.

## Adding a new prefab kind

1. Add a `KindInfo` entry to `CATALOG` in `src/prefabs.rs` with a default size `[w, h, d]` in feet.
2. Add a match arm in `prefabs::build()` that emits geometry with the `Builder` (`cube`, `cyl`, `sphere` and friends). Set `mount`, `surface` (for things that hold other things) and `light` or `screen` where they apply.
3. Give it a friendly name in `prefabs::pretty()`.
4. List it under **Kinds** in `skills/twinhaus/SKILL.md`, so agents know it exists.
5. `every_kind_builds_valid_geometry_with_odd_params` in `src/tests.rs` covers new kinds automatically. Add a focused test if the kind has special behaviour.

## Adding a new op

1. Handle it in `home::apply()` in `src/home.rs` (room ops), or in `Twinhaus::run_ops()` in `src/studio.rs` if it changes the house rather than one room.
2. Return a clear `ok`, `warn` or `ERR` line. Agents read these to correct themselves.
3. Document it in the `home_apply` description in `src/mcp.rs` and in `skills/twinhaus/SKILL.md`. Keep both short: they are sent to the model.
4. Add a unit test in `src/tests.rs` and, if it affects the UI, an end-to-end check in `src/e2e.rs`.

## Connecting an external agent

With Twinhaus running:

```powershell
claude mcp add twinhaus -- "C:\path\to\twinhaus.exe" mcp
```

`twinhaus mcp` reads the address and token from `%APPDATA%\Twinhaus\mcp.json` and bridges stdio to the app's loopback server. Any MCP client that can launch a stdio server works the same way.
