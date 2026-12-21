# User guide

Everything Twinhaus does, and how to use it.

- [First run](#first-run)
- [Working with the agent](#working-with-the-agent)
- [Pictures and your own things](#pictures-and-your-own-things)
- [Editing by hand](#editing-by-hand)
- [Import your house](#import-your-house)
- [The whole house](#the-whole-house)
- [Rooms, saving and history](#rooms-saving-and-history)
- [Daylight](#daylight)
- [Live devices](#live-devices)
- [Hands-on controls](#hands-on-controls)
- [Keyboard shortcuts](#keyboard-shortcuts)

## First run

1. **Your place, in miniature.** *Look around* takes you straight into a furnished five-room house you can walk around and change. To see it again later, press `Ctrl+K` and choose *Open the demo home*. Your own home stays in History.
2. **Let's see what you've got.** *Make my own* checks two things, and you can skip the wait.
   - **In your home:** lights, TVs, speakers and other smart devices on your network, found with SSDP and mDNS. If there is a Hue bridge you have not connected yet, it offers to.
   - **Who does the building:** whether Claude Code or Codex is signed in on this PC, found through [OriginLM](https://github.com/thomaslittle/originlm). If neither is, **Sign in with ChatGPT** runs Codex's sign-in, and the Claude option gives you the one line to run. **Check again** picks up a new sign-in.
3. **Tell us about the room.** Type a description, attach up to four photos, bring a floor plan, or start from one of the examples.
4. **The studio.** Chat on the right, the live room on the left. The **Controls** tab is the hands-on panel.

## Working with the agent

- **Watch it work.** Each reply is a live timeline: *Thinking*, *Reading your home* (a warm light sweeps across the room), *Building* (each change ticks into the list while the matching piece grows into the room and moved pieces glide to their new spot), then the reply streams in. A pill over the 3D view says what it is doing and for how long, and the camera eases toward the changes unless you are steering. Finished turns fold to one line ("Read your home and built 6 changes") that unfolds on click.
- **Undo any batch.** Each batch of edits gets a card with **Undo** and **Redo** that returns the house to exactly the state before or after it. Batches that take three or more pieces out of the room are flagged.
- **Copy, edit, retry.** Select and copy any text. Hover a message for Copy, Edit (puts it back in the composer) and Retry. Code blocks have their own Copy. Enter sends, Shift+Enter adds a line, Up recalls your last message, Esc stops the agent. Suggestions follow each build. The conversation is saved and comes back after a restart.
- **Switch models without starting over.** Pick another model in the AI menu and the conversation carries over: the new model gets the prior chat and a fresh summary of the current home.
- **Photos in, any way.** Paste a screenshot (Ctrl+V), paste files copied in Explorer, or drag photos anywhere onto the studio panel.
- **Point at things.** Select an object and the composer shows *About: Twin bed*, so "make this bigger" means that bed.
- **Ctrl+K** opens one box for rooms, objects, scenes, daylight, history, import and export. A sentence that matches nothing goes to the AI.

## Pictures and your own things

- **Pictures on the wall.** Drag a photo from Explorer onto the 3D room and it hangs on the wall under your cursor, framed and sized to the photo. Or attach a photo and ask the AI to "put this on the wall": it can show attached images on `art` (framed), `poster` or `photo.frame` (stands on a desk). *Choose a picture* swaps it later. Pictures are copied into the house folder, so they survive the original moving.
- **Your exact furniture.** Attach a photo of something you own and ask for it. The AI builds a `custom` object from up to 160 shaped parts (boxes, cylinders, cones, rods and spheres) at real dimensions and colours, then swaps it in for the old one. This is careful modelling from parts, not photogrammetry.

## Editing by hand

- **Select** anything by clicking it in the room, the minimap or the Controls list.
- **Move** by dragging. Things follow their mount: the floor, a wall or the ceiling. Small things set down on desks and shelves and ride along when those move.
- **Rotate** with Shift+drag, the ring handle, or `Q` and `E`.
- **Delete** with `Del`, the panel or the right-click menu. The toast has Undo.
- **Right-click** an object to ask the AI about it, look at it, turn it 90°, duplicate it, move it to another wall, choose a picture, put it back, or delete it. Right-click empty space to hang a picture there, add a furnished room, or see the whole house. Right-drag still pans.
- **Move to another wall.** Wall pieces (TVs, art, windows, LED strips) move to the left, back or right wall from the panel or the menu.
- **Furnished rooms in one click:** bedroom, home office, living room, kitchen or studio apartment, from Rooms or `Ctrl+K`.
- **Layout mode** (`L`) adds a grid and snapping.

## Import your house

Drop a floor plan onto the studio, use *Import my floor plan* on the first-run screen, or *Import plan* in Rooms.

- **Drawings become rooms directly:** DXF from CAD apps, SVG, IFC from Revit or ArchiCAD, Apple RoomPlan scans, GeoJSON, Sweet Home 3D and simple JSON room lists. Every room keeps its real size and position, doors and windows land on the right walls, scanned furniture comes along, and the import is one undoable change.
- **PDF plans** are rendered by Windows' built-in PDF engine and handed to your AI with a prompt to build every room at its real size.
- **Pictures of plans** (PNG, JPG, a phone photo of a printed plan) go to your AI the same way.
- **DWG, SketchUp and USDZ** get a specific way forward (save as DXF, export a 2D plan, or export RoomPlan JSON).

Details are in [floor-plans.md](floor-plans.md).

## The whole house

Press `V` (or *House* in the toolbar) to see every room at once as a dollhouse, laid out where each sits in the plan. Double-click a room or its name to go in; Esc comes back out.

## Rooms, saving and history

- **Rooms.** The switcher next to the logo lists every room. Open, add, rename, duplicate or delete rooms there, or press Ctrl+PageUp and Ctrl+PageDown. The agent can manage rooms too.
- **Always saved.** The house autosaves to `%APPDATA%\Twinhaus\house.json` after every change.
- **History** (`H`). Every agent batch, finished drag, room change, import and restore is a revision you can go back to, and a restore is itself undoable. *Save this version* pins a named version that is never trimmed (the latest 150 unnamed revisions are kept).
- **Export and import** whole houses as JSON.

## Daylight

The sun follows your real clock. It rises on one side of the room and sets warm on the other, and at night a cool moon leaves your lamps to carry the room. Pin *Day*, *Golden hour* or *Night* in Controls, or go back to *Live*.

## Live devices

### Your monitors

Twinhaus reads every monitor from Windows: model, maker, resolution, refresh rate, physical size (from EDID), rotation, HDR and position on the desktop. The sample's generic monitors are swapped once for an array that matches yours. Side screens turn toward the chair, and a monitor above another sits on an arm. The swap is undoable, and the array rebuilds when you plug in or rearrange monitors.

With *Mirror my screens* on, each 3D monitor shows what the real one shows, a few times a second (DXGI Desktop Duplication at 640 px, only when the picture changes). Frames stay in memory on your PC. They are never saved and never sent to the AI. Protected video shows black.

### Your TV

Clicking the TV connects to it over adb. The address comes from the network scan or `tv_ip` in `config.json`. Once connected, the 3D TV shows the TV's screen live, and the panel becomes a remote (d-pad, Home, Back, play and pause, volume, power), lists the TV's apps, and shows the model, Android TV version and what is playing.

- **"Allow debugging" prompt:** accept it on the TV, then press *Check again*.
- **Network debugging off:** the panel shows the exact steps to turn it on.

### Hue

Discovery, pairing, per-light power, brightness, hue, saturation and white temperature (true black-body colour), swatches, apply-to-all, blink and re-binding. Scenes Warm, Focus, Movie, Night and Party cross-fade. The 3D room is lit by your lights as they are right now.

### This PC

Processor load, memory and uptime, refreshed every second.

## Hands-on controls

The **Controls** tab shows the selected object's details and actions, or, with nothing selected, the room: Hue master power and brightness, scenes, daylight, every light and device, and the furniture list.

## Keyboard shortcuts

Press `?` in the app for this list.

| Keys | Action |
| --- | --- |
| `Ctrl+K` | Go anywhere, or ask the AI |
| Drag | Orbit, or move an object |
| Right-drag | Pan |
| Shift+drag, ring handle | Rotate an object |
| Double-click, `F` | Focus an object |
| `Q` / `E` | Rotate 15° |
| Arrows | Nudge (Shift for 0.5 ft) |
| `Del`, right-click | Delete, more options |
| `Shift+Del` | Reset the whole layout |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `L` | Layout mode: grid and snapping |
| `W` | Walls or cutaway |
| `R` | Reset view |
| `1` to `5`, `[` `]` | Scenes |
| `T` | TV power |
| `V` | The whole house |
| `H`, `Ctrl+PgUp` / `Ctrl+PgDn` | History, switch rooms |
| `Esc` | Deselect, stop the AI |
| `?` | Shortcut card |

## Home Assistant and Hey Twin

Both are experimental.

- **[Connect Home Assistant](home-assistant.md)** to bring your own lights, plugs, thermostats, locks and sensors into the room.
- **[Hey Twin](hey-twin.md)** controls them by voice, on this PC only. That page says what works today and what does not.
