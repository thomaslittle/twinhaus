# Architecture

Twinhaus is a single native Windows binary. The shell uses published gpui-kit 0.9.0 on [GPUI Fast](https://github.com/longbridge/gpui-fast) 0.1.13; the 3D room is a custom wgpu renderer composited into the GPUI window through DirectComposition, with no readback or pixel copy.

## The big picture

```
                 ┌───────────────────────── Twinhaus process ─────────────────────────┐
  you ── mouse ─▶│ app.rs (state, input, overlays)   panels.rs / studio.rs (right panel) │
                 │        │                                   │                        │
                 │        ▼                                   ▼                        │
                 │   layout.rs  ◀── home.rs (Home document) ◀── run_ops() ◀── agent ops │
                 │        │             │                                    ▲         │
                 │        │        house.rs (rooms + history)                │         │
                 │        ▼                                                  │         │
                 │   gpu_scene.rs ─▶ gpu.rs (wgpu renderer) ─▶ DirectComposition       │
                 │                                                           │         │
                 │   agent.rs (OriginLM, in-process) ── Claude Code / Codex ─┤         │
                 │   mcp.rs (127.0.0.1 server) ◀── `twinhaus mcp` ◀── external agents  │
                 │   hue.rs · scan.rs · displays.rs · capture.rs · tv.rs (devices)     │
                 └────────────────────────────────────────────────────────────────────┘
```

## Core ideas

**The home document is the source of truth.** A room is a `Home`: size, finishes, roof, an optional template (the authored sample) and a list of `Item`s (kind, position, yaw, size, colour, material, wall, picture, custom parts). Agents and hand edits both change the document through the same ops. Nothing edits the 3D scene directly.

**Compile, don't mutate.** `home::compile()` turns a `Home` into a scene description: authored template pieces plus prefab geometry from `prefabs::build()`. `gpu_scene::build_pieces()` resolves that against the *library* (materials, textures and meshes parsed once from `assets/sample_home.glb` at startup) and swaps it into the renderer in a few milliseconds without re-encoding textures. The house view uses the same path with several rooms offset side by side.

**Every change is a revision.** `house.rs` keeps every room plus a revision history. Agent batches, finished drags, room changes, imports and restores each record one revision, and identical states collapse. Batches record a baseline first, so Undo returns to exactly what the user saw.

**One op runner.** `Twinhaus::run_ops()` (in `studio.rs`) splits house ops (`new_room`, `open_room` and so on) from room ops and applies them in order. The MCP tool, the studio agent, floor plan import, presets and hand edits (`edit_ui.rs`, through `user_ops()`) all go through it.

**Live textures survive rebuilds.** Monitor mirroring, the TV picture and user pictures are uploaded as named live textures. Materials reference them by key, so the scene can be rebuilt freely without dropping a frame.

## Module map

| Area | Files |
| --- | --- |
| Entry point, fonts, `twinhaus mcp` | `src/main.rs` |
| App state, viewport input, toolbar, overlays, toasts | `src/app.rs` |
| Right panel: Controls tab | `src/panels.rs` |
| Studio: onboarding, chat, tool execution, agent events | `src/studio.rs`, `src/chat.rs` |
| AI runtime (OriginLM in-process: discovery, consent, sessions, conversation handoff) | `src/agent.rs` |
| MCP server and stdio bridge | `src/mcp.rs` |
| Home document, ops, compile, summaries, ASCII plan | `src/home.rs` |
| House, rooms, revision history | `src/house.rs`, `src/house_ui.rs`, `src/house_view.rs` |
| Prefab library, room shells and roofs, monitor arrays | `src/prefabs.rs`, `src/presets.rs` |
| The demo home | `src/demo.rs`, `assets/demo_home.json` |
| Home Assistant, credentials | `src/homeassistant.rs`, `src/ha_ui.rs`, `src/creds.rs` |
| Hey Twin (experimental) | `src/voice.rs`, `src/voice_worker.rs` |
| Layout editing, mounts, surfaces, picking | `src/layout.rs`, `src/scene_meta.rs`, `src/math.rs` |
| Hand editing, pictures, right-click menu | `src/edit_ui.rs` |
| Command palette | `src/palette.rs` |
| Floor plan readers and import | `src/floorplan/`, `src/plans.rs` |
| Renderer | `src/gpu.rs`, `src/gpu_scene.rs`, `src/gpu_textures.rs`, `src/gpu_shader.wgsl`, `src/post.wgsl` |
| Material library (procedural PBR) | `src/materials.rs` |
| Daylight | `src/daylight.rs` |
| Hue, LAN discovery | `src/hue.rs`, `src/scan.rs`, `src/devices.rs` |
| Monitors, screen capture, TV over adb, PC stats | `src/displays.rs`, `src/capture.rs`, `src/tv.rs`, `src/live.rs`, `src/live_ui.rs` |
| Kit composer and sliders | `src/kit_composer.rs`, `src/kit_slider.rs` |
| Kit read-only chat text and shared paste/event types | `src/text_input.rs` |
| Design tokens, type, widgets, springs | `src/ui.rs`, `src/motion.rs` |
| Tests and harness | `src/tests.rs`, `src/e2e.rs`, `src/e2e_ai.rs`, `src/selftest.rs` |

## Renderer

- Forward PBR in linear HDR, then bloom and AgX tone mapping (`post.wgsl`).
- Soft shadows (PCSS) from a sun that follows the local clock. Windows are real openings in the wall, so the sun comes in through them, and each also lights the room as a rectangle of sky.
- Ambient occlusion: a normals and depth prepass, half-size SSAO with a depth-aware blur, combined with the analytic contact occlusion from furniture footprints. It darkens ambient light and part of the lamp light (lamps have no shadow maps).
- Ambient light is the daylight and Hue gradient shaped by a light probe: an HDR panorama of the sample room lit from a bright opening (`assets/env/room_daylight.hdr`, rendered by `assets/blender/env_probe.py` with `TWINHAUS_PROBE_DAYLIGHT=1`), normalised to a mean of 1 and blurred through its mips by roughness. So metal and glass reflect a room, while daylight and the Hue lights still set the level.
- Materials have colour, normal, occlusion and glTF metallic-roughness maps. Every texture lives in one grow-only image store (`gpu_scene::add_image`) and is compressed the first time a scene uses it.
- A resolve pass (`fs_resolve`) runs on the resolved scene: glossy non-metal surfaces get screen-space reflections (a ray marched against the prepass depth, blurred by roughness through a blur pyramid of the scene), and each pixel's depth of field blur circle goes into alpha. The lens is f/2.8 focused at the orbit target (`gpu::lens`); the composite gathers the blur before tone mapping.
- After AgX, FXAA runs on the display-encoded picture. The scene resolves in a compressed space (`resolve_safe`) so bright edges against dark walls antialias cleanly.
- `src/hero.rs` holds the locked realism cameras. `tools/hero.ps1` re-renders them off-screen at 1920x1080 with GPU timing.
- Each entity has its own uniform block: model matrix, Hue light tint, selection and hover state, and a materialising glow used when pieces are built.
- Textures are compressed to BC7 (colour) and BC5 (normals) at load with `intel_tex_2`.
- wgpu is pinned to the exact version GPUI Fast's DirectComposition path was built against (see `Cargo.toml`).

`examples/gpu_probe.rs` is a minimal, standalone proof of the GPUI to DirectComposition to wgpu path, useful when bringing up a new GPU or driver.

## Assets

`assets/blender/build_scene.py` (Blender 5.2, headless) authors the sample home procedurally, generates every texture in `assets/textures/`, and writes `assets/sample_home.glb` and `assets/scene.json` (the entity table: ids, mounts, surfaces, lights). The room is invented. A `template` folder in the data directory with its own `sample_home.glb` and `scene.json` replaces it on that PC only.

```powershell
$env:TWINHAUS_RENDER = "0"   # "all" also makes Cycles reference renders
& "C:\Program Files\Blender Foundation\Blender 5.2\blender.exe" -b --factory-startup --python-exit-code 1 --python assets\blender\build_scene.py
```

## Threads

The GPUI main thread owns all state. Network calls (Hue, scans, adb), file imports, screen capture and the AI runtime run on background executors or their own threads and report back through `cx.spawn` and channels. The MCP server thread forwards each tool call to the main thread and waits for the reply.

## Shell components

`main.rs` registers Kit assets, initializes Kit, maps the warm design tokens,
and wraps Twinhaus in Kit Base Root. `ui.rs` styles Kit Base controls with the
existing shell geometry and palette. Naming and palette fields use Component
Input; the multiline composer uses Base Textarea with a Kit editing state.
Dialog, Sheet, Popover and Toast provide overlay semantics around the viewport.

The custom wgpu/DirectComposition surface remains unchanged. Projected room
labels and viewport geometry retain their existing input path. Read-only chat
text uses Base Editor in readonly mode for desktop selection and copy. Its public range decorations retain selection highlighting in inactive windows. An
invisible static sizing span preserves the authored chat geometry; Kit owns
painting and interaction. 
