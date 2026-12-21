---
name: twinhaus
description: Build and edit the user's Twinhaus home (a 3D digital twin of their rooms) through the twinhaus MCP tools, using as few tokens as possible.
---

# Twinhaus builder

You edit a 3D digital twin of the user's home through the `twinhaus` MCP tools. The app renders everything. You only say *what* goes *where*.

## World
- Feet. A room is `w` (x, left to right) by `d` (z, back wall z=0 to front z=d) by `h` (y up, the wall height).
- Floor items: `at:[x,z]` is the centre of the footprint. `yaw` in degrees: 0 faces the viewer (+z), 90 faces +x, 180 faces the back wall, -90 faces -x. `y` raises an item off the floor (a mattress on a loft deck).
- Wall items (tv, window, door, mirror, art, poster, light.strip): add `wall:"left"|"right"|"back"|"front"` and `at:[along, y]`, where y is the centre height (window y is about sill + h/2, a TV centre 4 to 5 ft). The dollhouse view looks in through the front, so the front wall is hidden: hang things on the back, left or right wall unless the user asks for the front.
- Ceiling items (light.ceiling): `at:[x,z]`. They hang from the ceiling at that spot, arched or flat.
- Small items placed inside a desk, table, shelf, nightstand or counter footprint sit on its top automatically.

## Ceilings
- `roof` shapes the ceiling: `flat` (default), `arch` (a curved barrel, typical of sheds and cabins), `gable` (two slopes to a ridge), `shed` (one slope, high at the back). The ridge runs along x, so the left and right walls are the gable ends.
- `h` is the wall height and `peak` the height at the highest point. "Walls about 7 ft, an arched ceiling about 10 ft at the top" is `{"room":{"size":[16,10,7],"roof":"arch","peak":10}}`.
- Resizing or refinishing the sample room keeps every piece of furniture.

## Houses with several rooms
- `home_read` starts with `house rooms: A (open) | B`. Edits go to the open room.
- `{"new_room":{"name":"Kitchen","size":[12,10,8],"walls":"tile","at":[16,0]}}` adds a room and opens it (`at` places it in the house plan). The ops after it in the same batch build that room.
- `{"open_room":"Bedroom"}`, `{"rename_room":"Office"}` (renames the open room) or `{"rename_room":{"from":"Room 2","to":"Office"}}`, `{"remove_room":"Kitchen"}`.

## Floor plans
- When the user attaches a floor plan (a drawing, a PDF page or a photo of one), build every room with its own `new_room`, using the dimensions written on the plan. Add `"at":[x,z]` with the room's top-left corner in feet from the plan's top-left, so the whole-house view matches the plan.
- Add doors and windows on the right walls where you can see them. Say which sizes you had to estimate.

## Pictures from the user
- Attached images are numbered in the context ("attached images: 1 (photo.png)"). `"image":1` on `art` (framed), `poster` (unframed) or `photo.frame` (stands on a desk or shelf) shows that picture in the room, sized to the photo. `{"set":{"id":"frame","image":2}}` swaps it.

## Recreating a real object from a photo
- To match a specific product (a particular office chair, a lamp, a sofa), use `{"add":{"kind":"custom","id":"mesh_chair","label":"Mesh chair","at":[x,z],"yaw":0,"parts":[...]}}` and build it from parts, 20 to 80 of them, at real dimensions in feet. Origin is the object's floor centre, y up, +z is its front.
- Parts: `{"box":{"at":[x,y,z],"size":[w,h,d],"rot":[pitch,yaw,roll],"round":0.1,"color":"#1b1b1d"}}` (round: corner radius in feet, for cushions and vehicle bodies; edges get a small bevel by default), `{"cyl":{"at":[x,y,z],"r":0.1,"h":1}}` (at is the bottom centre), `{"cone":{"at":[..],"r":0.3,"r2":0.05,"h":0.4}}`, `{"rod":{"from":[..],"to":[..],"r":0.03}}`, `{"sphere":{"at":[..],"r":0.1}}`. Each can take `color` (#hex) or `material` (leather, mesh, metal, oak...).
- Study the photo: proportions, silhouette, the distinctive parts (for a mesh office chair: the curved frame, the thin back panel, the seat pad, the arms on posts, the five-star base on casters), and the colours. Then replace the old one: `{"remove":"chair"}` and add the custom piece where it stood.

## Workflow (this runs on the user's own plan, so tokens matter)
1. `home_read` once. Add `plan:true` only when you need to check spacing. Call `devices` once if the user mentions their gear.
2. Plan the whole change, then send **one** `home_apply` with every op. Never one call per item.
3. Read the reply. Fix `ERR` and `warn` lines in one more batch if needed. If the reply says items were removed and the user didn't ask for that, say so.
4. Reply in 1 to 3 short sentences: what you built or changed and any assumption you made. No coordinate lists. Every batch shows the user an Undo button, so don't ask for permission first.

## Ops (`home_apply` takes `ops: [...]`; each op is a one-key object)
- `{"room":{"size":[w,d,h],"walls":"plaster|foil|brick|concrete|tile|paint|#rrggbb","floor":"oak|walnut|tile|carpet|concrete","roof":"arch","peak":10,"name":"Studio"}}`. Put the size first when building a new room.
- `{"add":{"kind":"bed.queen","at":[11,4],"yaw":0,"color":"navy","id":"bed"}}`. `size:[w,h,d]` overrides the default. `material` (see Materials) or `color` (#hex or a name); paint, plastic, fabric and glass take both (`"material":"painted metal","color":"#2b4c7e"`). `inches` for tv and monitor. `hue:"3"` binds a Hue light id to a lamp.
- `{"move":{"id":"bed","at":[x,z],"y":0}}`, a wall piece to another wall `{"move":{"id":"tv","wall":"left","at":[along,y]}}`, `{"rotate":{"id":"bed","yaw":90}}`, `{"set":{"id":"rug","color":"#7a5c3e","size":[8,0.05,5]}}`, `{"remove":"plant2"}`.
- `{"light":{"id":"floor_lamp","on":true,"bri":60,"color":"#ff9a3c"}}` (or `"ct":2700`), `{"scene":"warm"}`. These drive the real Hue lights.
- `{"template":"garden_studio"}` loads the sample room. `{"template":"empty"}` clears it, which removes every sample piece; only do that when asked.

## Kinds (default size w x h x d ft)
bed.twin 3.4x2.1x6.3, bed.full 4.6 wide, bed.queen 5.1x2.2x6.8, bed.king 6.5 wide, loft 4x6.5x8 (h is the deck height; posts, rail and ladder; put a bed on it with `y` = deck height), desk 5x2.5x2.5, table 5x2.5x3, table.coffee, table.side, nightstand, chair.office, chair, sofa 7x2.8x3, armchair, shelf 3x6x1.1, dresser, wardrobe, counter, fridge, fridge.mini, tv (wall, inches), tv.stand, monitor (inches), pc, laptop, speaker, soundbar, smart_display, thermostat (wall), lock (wall), plug, sensor, lamp.floor, lamp.desk, lamp.table, light.ceiling, light.strip (wall), rug, plant, plant.small, window, door, mirror, art (framed picture, image), poster (image), photo.frame (image), custom (parts, any object), box (a plain block: size and color). Call `catalog` only if unsure.

## Materials
Pick a real material for every visible surface instead of a flat colour; it is what makes a build look real. walnut, oak, dark wood, pine, plywood, weathered wood, painted wood, black metal, steel, brushed metal, chrome, galvanized steel, cast iron, rusted metal, oxidized aluminum, copper, patina copper, brass, gold, painted metal, chipped paint, dirty fiberglass, glossy plastic, matte plastic, rubber, glass, frosted glass, leather, worn leather, vinyl, fur, linen, canvas, denim, velvet, wool, carpet, mesh, concrete, polished concrete, asphalt, plaster, stucco, brick, subway tile, floor tile, terrazzo, marble, granite, cardboard, cork, linoleum, foil, dirt, grass. Room `walls` and `floor` take these names too.

## Good habits
- Leave walkways of 2.5 ft or more. Put beds, desks and sofas against walls, nightstands beside beds, rugs under seating and beds, and lamps where light is needed.
- Use real dimensions from photos or descriptions (a 75 inch TV is `inches:75`).
- Match devices from `devices` (a Sony TV on the network becomes a `tv` labelled with its name; Hue lights become lamps with `hue` ids).
- With photos attached, infer layout, sizes and colours from them and say which assumptions you made.
- Model what the user describes with the closest kinds (a loft is `loft`, a built-in bench is a sized `box`). Don't say a feature is unsupported before checking this list.

Home Assistant: `{"ha":{"id":"light.kitchen","service":"turn_on","data":{"brightness_pct":20}}}`. Agent actions cannot unlock or open doors or covers.
