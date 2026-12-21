"""Renders the sample home's light probe: an HDR panorama of the room seen
from its middle, used by the renderer for image-based lighting (reflections
on metal and glass, and the shape of the ambient light).

Six 90 degree Cycles renders (one per cube face, with explicit camera
matrices so orientation is unambiguous) are resampled into an equirect
panorama in Twinhaus world space: u = 0.5 + atan2(x, -z) / 2pi (u = 0.5 looks
at the back wall), v = acos(y) / pi (v = 0 straight up). Written as Radiance
RGBE so the app can read it without extra dependencies.

    blender -b assets/blender/sample_home.blend --python assets/blender/env_probe.py

With TWINHAUS_PROBE_DAYLIGHT=1 it renders room_daylight.hdr instead: the same
room, lit mainly from a bright front opening with the fixtures turned down.
"""

import math
import os
import sys

import bpy
import numpy as np
from mathutils import Matrix, Vector

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
DAYLIGHT = os.environ.get("TWINHAUS_PROBE_DAYLIGHT") == "1"
OUT = os.path.join(ROOT, "assets", "env", "room_daylight.hdr" if DAYLIGHT else "room.hdr")
FACE = int(os.environ.get("TWINHAUS_PROBE_FACE", "256"))
W, H = 512, 256
EYE = (9.0, 4.5, 7.0)  # Twinhaus feet: the middle of the sample room, eye height


def R(x, y, z):
    """Twinhaus (x right, y up, z depth) -> Blender (x, -z, y)."""
    return Vector((x, -z, y))


scene = bpy.context.scene
bpy.ops.preferences.addon_enable(module="cycles")
scene.render.engine = "CYCLES"
scene.cycles.samples = int(os.environ.get("TWINHAUS_PROBE_SAMPLES", "96"))
scene.cycles.use_denoising = True
scene.cycles.max_bounces = 6
try:
    scene.cycles.device = "GPU"
except Exception:
    scene.cycles.device = "CPU"
scene.view_settings.view_transform = "Standard"
scene.render.resolution_x = FACE
scene.render.resolution_y = FACE
scene.render.resolution_percentage = 100
scene.render.film_transparent = False
scene.render.image_settings.file_format = "OPEN_EXR"
scene.render.image_settings.color_depth = "32"

cam_data = bpy.data.cameras.new("probe")
cam_data.type = "PERSP"
cam_data.sensor_fit = "HORIZONTAL"
cam_data.angle = math.pi / 2
cam_data.clip_start = 0.05
cam = bpy.data.objects.new("probe", cam_data)
scene.collection.objects.link(cam)
scene.camera = cam

# Every movable piece and the room stay visible; cutaway walls too, so the
# probe sees a closed room.
for ob in scene.objects:
    if ob.type == "MESH":
        ob.hide_render = False

# The dollhouse has no front wall (the viewer looks in through it). Reflections
# facing the viewer would show the dark sky there, so the probe gets a plain
# wall in its place, finished like the others.
front = bpy.data.materials.new("probe front wall")
front.use_nodes = True
bsdf = front.node_tree.nodes["Principled BSDF"]
bsdf.inputs["Base Color"].default_value = (0.32, 0.31, 0.30, 1.0)
bsdf.inputs["Roughness"].default_value = 0.9
bpy.ops.mesh.primitive_cube_add(size=1.0)
wall = bpy.context.active_object
wall.scale = (18.4, 0.2, 9.2)
wall.location = R(9.0, 4.5, 12.1)
wall.data.materials.append(front)

if DAYLIGHT:
    # The front becomes the room's opening on to a bright sky.
    bsdf.inputs["Emission Color"].default_value = (0.82, 0.90, 1.0, 1.0)
    bsdf.inputs["Emission Strength"].default_value = 3.0
    for light in bpy.data.lights:
        light.energy *= 0.2

# (forward, up) per face, Twinhaus space.
FACES = [
    ((1, 0, 0), (0, 1, 0)),
    ((-1, 0, 0), (0, 1, 0)),
    ((0, 1, 0), (0, 0, 1)),
    ((0, -1, 0), (0, 0, -1)),
    ((0, 0, 1), (0, 1, 0)),
    ((0, 0, -1), (0, 1, 0)),
]

tmp = os.path.join(bpy.app.tempdir or os.path.dirname(OUT), "twinhaus_probe")
os.makedirs(tmp, exist_ok=True)
faces = []
for i, (fwd, up) in enumerate(FACES):
    f, u = R(*fwd), R(*up)
    right = f.cross(u)
    rot = Matrix((right, u, -f)).transposed()  # columns: camera x, y, z
    cam.matrix_world = Matrix.Translation(R(*EYE)) @ rot.to_4x4()
    path = os.path.join(tmp, f"face{i}.exr")
    scene.render.filepath = path
    bpy.ops.render.render(write_still=True)
    img = bpy.data.images.load(path)
    px = np.array(img.pixels[:], dtype=np.float32).reshape(FACE, FACE, 4)[::-1, :, :3]  # top row first
    bpy.data.images.remove(img)
    faces.append((np.array(f), np.array(u), np.array(right), px))
    print(f"probe face {i} done")

# Resample into the equirect panorama.
v, u = np.meshgrid((np.arange(H) + 0.5) / H, (np.arange(W) + 0.5) / W, indexing="ij")
theta, phi = v * math.pi, (u - 0.5) * 2 * math.pi
d = np.stack([np.sin(theta) * np.sin(phi), np.cos(theta), -np.sin(theta) * np.cos(phi)], -1)  # Twinhaus
db = np.stack([d[..., 0], -d[..., 2], d[..., 1]], -1)  # Blender
out = np.zeros((H, W, 3), np.float32)
best = np.full((H, W), -1.0)
for f, up, right, px in faces:
    fz = db @ f
    take = fz > best
    best = np.where(take, fz, best)
    x = (db @ right) / np.maximum(fz, 1e-6)
    y = (db @ up) / np.maximum(fz, 1e-6)
    cx = np.clip(((x + 1) * 0.5 * FACE).astype(int), 0, FACE - 1)
    cy = np.clip(((1 - y) * 0.5 * FACE).astype(int), 0, FACE - 1)
    out = np.where(take[..., None], px[cy, cx], out)
out = np.clip(out, 0.0, 64.0)


def write_hdr(path, rgb):
    h, w, _ = rgb.shape
    m = rgb.max(-1)
    e = np.where(m > 1e-32, np.ceil(np.log2(np.maximum(m, 1e-32))), -128).astype(np.int32)
    scale = np.where(m > 1e-32, 256.0 / np.exp2(e), 0.0)
    rgbe = np.zeros((h, w, 4), np.uint8)
    rgbe[..., :3] = np.clip(rgb * scale[..., None], 0, 255).astype(np.uint8)
    rgbe[..., 3] = np.clip(e + 128, 0, 255).astype(np.uint8)
    rgbe[m <= 1e-32] = 0
    with open(path, "wb") as fh:
        fh.write(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n")
        fh.write(f"-Y {h} +X {w}\n".encode())
        fh.write(rgbe.tobytes())


os.makedirs(os.path.dirname(OUT), exist_ok=True)
write_hdr(OUT, out)
print("wrote", OUT, out.mean(axis=(0, 1)))
