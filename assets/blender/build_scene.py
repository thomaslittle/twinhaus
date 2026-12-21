"""
Twinhaus sample-home builder — Blender 5.2 source of truth.

All authoring numbers below are in FEET in Twinhaus world coordinates:

    x: 0 .. 18      right
    y: 0 .. 9       up
    z: 0 .. 12      depth (z=0 is the desk/back wall, z=12 is the near wall)

Blender's native axes are mapped with R(x, y, z) -> (x, -z, y).  That is a
rotation (not a mirror), and the glTF exporter's +Y-up conversion composes
with it so that exported glTF coordinates are exactly the Twinhaus world
coordinates above.  Do not edit geometry in raw Blender coordinates; use R()
or the box helpers.

Run headless:

    blender -b --factory-startup --python assets/blender/build_scene.py

Outputs:
    assets/blender/sample_home.blend
    assets/sample_home.glb
    assets/textures/*.png
    assets/reference/hero.png
    assets/reference/interior.png
    assets/reference/floorplan.png
    assets/scene.json
"""

import math
import os
import random
import sys

import bpy
import numpy as np
from mathutils import Matrix, Vector

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
ASSETS = os.path.join(ROOT, "assets")
TEX = os.path.join(ASSETS, "textures")
REF = os.path.join(ASSETS, "reference")
BLEND = os.path.join(ASSETS, "blender", "sample_home.blend")
GLB = os.path.join(ASSETS, "sample_home.glb")

for d in (ASSETS, TEX, REF, os.path.dirname(BLEND)):
    os.makedirs(d, exist_ok=True)

random.seed(7)
np.random.seed(7)

# ---------------------------------------------------------------------------
# coordinate helpers
# ---------------------------------------------------------------------------


def R(x, y, z):
    """Twinhaus (x right, y up, z depth) -> Blender (x, -z, y)."""
    return Vector((x, -z, y))


def RB(x0, y0, z0, x1, y1, z1):
    """Twinhaus AABB -> Blender (min, max)."""
    a = R(x0, y0, z0)
    b = R(x1, y1, z1)
    return (
        Vector((min(a.x, b.x), min(a.y, b.y), min(a.z, b.z))),
        Vector((max(a.x, b.x), max(a.y, b.y), max(a.z, b.z))),
    )


# ---------------------------------------------------------------------------
# scene reset / collections
# ---------------------------------------------------------------------------

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
scene.unit_settings.system = "IMPERIAL"
scene.unit_settings.length_unit = "FEET"
scene.unit_settings.scale_length = 1.0
scene.render.fps = 60

COLL = {}


def collection(name):
    if name in COLL:
        return COLL[name]
    c = bpy.data.collections.new(name)
    scene.collection.children.link(c)
    COLL[name] = c
    return c


ARCH = collection("Architecture")
FURN = collection("Furniture")
ELEC = collection("Electronics")
LIGHT = collection("Lighting")
DECOR = collection("Decor")
CUT = collection("Cutaway")


def put(obj, coll, cutaway=False):
    for c in list(obj.users_collection):
        c.objects.unlink(obj)
    coll.objects.link(obj)
    if cutaway:
        CUT.objects.link(obj) if coll != CUT else None
        obj["cutaway"] = True
    return obj


# ---------------------------------------------------------------------------
# procedural textures
# ---------------------------------------------------------------------------


def smooth(t):
    return t * t * (3.0 - 2.0 * t)


def value_noise(w, h, cells, octaves=4, seed=0):
    rng = np.random.default_rng(seed)
    out = np.zeros((h, w), np.float32)
    amp = 0.5
    total = 0.0
    for o in range(octaves):
        gw = max(2, int(cells * (2**o)))
        gh = max(2, int(cells * (2**o) * h / w))
        grid = rng.random((gh, gw)).astype(np.float32)
        xs = np.linspace(0, gw, w, endpoint=False)
        ys = np.linspace(0, gh, h, endpoint=False)
        x0 = np.floor(xs).astype(int) % gw
        y0 = np.floor(ys).astype(int) % gh
        x1 = (x0 + 1) % gw
        y1 = (y0 + 1) % gh
        fx = smooth(xs - np.floor(xs))[None, :]
        fy = smooth(ys - np.floor(ys))[:, None]
        a = grid[y0][:, x0]
        b = grid[y0][:, x1]
        c = grid[y1][:, x0]
        d = grid[y1][:, x1]
        out += amp * ((a * (1 - fx) + b * fx) * (1 - fy) + (c * (1 - fx) + d * fx) * fy)
        total += amp
        amp *= 0.5
    return out / total


def save_image(name, rgb, colorspace="sRGB"):
    h, w, _ = rgb.shape
    img = bpy.data.images.new(name, width=w, height=h, alpha=False)
    img.colorspace_settings.name = colorspace
    rgba = np.ones((h, w, 4), np.float32)
    rgba[:, :, :3] = np.clip(rgb, 0.0, 1.0)
    img.pixels.foreach_set(rgba.ravel())
    path = os.path.join(TEX, name + ".png")
    img.filepath_raw = path
    img.file_format = "PNG"
    img.save()
    return img


def normal_from_height(hgt, strength=2.0):
    gx = (np.roll(hgt, -1, axis=1) - np.roll(hgt, 1, axis=1)) * strength
    gy = (np.roll(hgt, -1, axis=0) - np.roll(hgt, 1, axis=0)) * strength
    n = np.dstack((-gx, -gy, np.ones_like(hgt)))
    n /= np.linalg.norm(n, axis=2, keepdims=True)
    return n * 0.5 + 0.5


def make_wood(name, dark, light, seed, planks=False):
    w = h = 1024
    n = value_noise(w, h, 14, 5, seed)
    streak = value_noise(w, h, 2, 3, seed + 11)
    yy = np.linspace(0, 1, h)[:, None]
    xx = np.linspace(0, 1, w)[None, :]
    # long, low-contrast grain running along V (the plank length)
    fibers = np.sin((yy * 125 + n * 0.9 + xx * 0.5) * math.pi)
    t = np.clip(0.58 + n * 0.10 + streak * 0.08 + fibers * 0.022, 0, 1)
    base = np.array(dark, np.float32)[None, None, :] * (1 - t[..., None]) + np.array(
        light, np.float32
    )[None, None, :] * t[..., None]
    # a gentle sheen variation, still subtle
    base *= (0.93 + 0.07 * value_noise(w, h, 5, 2, seed + 7))[..., None]
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(t, 0.35), "Non-Color"),
    )


def make_plaster(name, tone, seed):
    w = h = 512
    n = value_noise(w, h, 14, 5, seed)
    fine = value_noise(w, h, 90, 2, seed + 3)
    t = 0.82 + n * 0.12 + fine * 0.06
    base = np.array(tone, np.float32)[None, None, :] * t[..., None]
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(n * 0.35 + fine * 0.15, 1.0), "Non-Color"),
    )


def make_fabric(name, tone, seed, weave=140):
    w = h = 512
    xx = np.arange(w)[None, :]
    yy = np.arange(h)[:, None]
    warp = 0.5 + 0.5 * np.sin(xx * math.pi * 2 / 5.0)
    weft = 0.5 + 0.5 * np.sin(yy * math.pi * 2 / 5.0)
    fuzz = value_noise(w, h, 70, 3, seed)
    t = 0.82 + 0.06 * warp + 0.06 * weft + fuzz * 0.10
    base = np.array(tone, np.float32)[None, None, :] * t[..., None]
    hgt = 0.25 * warp + 0.25 * weft + fuzz * 0.5
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(hgt, 0.8), "Non-Color"),
    )


def make_rug(name):
    w = h = 1024
    n = value_noise(w, h, 24, 5, 21)
    fine = value_noise(w, h, 120, 2, 22)
    xx = np.linspace(0, 1, w)[None, :]
    yy = np.linspace(0, 1, h)[:, None]
    border = ((xx < 0.06) | (xx > 0.94) | (yy < 0.06) | (yy > 0.94)).astype(np.float32)
    stripe = (0.5 + 0.5 * np.sin(xx * math.pi * 26)) * (0.5 + 0.5 * np.sin(yy * math.pi * 7))
    base = np.zeros((h, w, 3), np.float32)
    base[:] = [0.10, 0.115, 0.14]
    base += stripe[..., None] * np.array([0.006, 0.005, 0.004])[None, None, :]
    base += n[..., None] * 0.05
    base = base * (1 - border[..., None] * 0.18) + border[..., None] * np.array(
        [0.14, 0.12, 0.10]
    )[None, None, :]
    base *= 0.9 + fine[..., None] * 0.1
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(n + fine * 0.4, 1.2), "Non-Color"),
    )


def make_foil(name):
    """Crinkled silver insulation foil with taped panel seams."""
    w = h = 1024
    wrinkle = value_noise(w, h, 9, 5, 31)
    crinkle = value_noise(w, h, 190, 2, 33)
    clump = value_noise(w, h, 42, 3, 35)
    xx = np.linspace(0, 1, w)[None, :]
    yy = np.linspace(0, 1, h)[:, None]
    hgt = 0.55 * wrinkle + 0.30 * crinkle + 0.15 * clump
    # faint quilted puckers between the tape seams
    quilt = (0.5 + 0.5 * np.sin(xx * math.pi * 18)) * (
        0.5 + 0.5 * np.sin(yy * math.pi * 14)
    )
    hgt = hgt * 0.85 + quilt * 0.15
    seam_y = np.abs(((yy * 4.0) % 1.0) - 0.0) < 0.012
    seam_x = np.abs(((xx * 3.0) % 1.0) - 0.0) < 0.010
    seam = np.clip(seam_y.astype(np.float32) + seam_x.astype(np.float32), 0.0, 1.0)
    base = np.array([0.62, 0.63, 0.64], np.float32)[None, None, :] * (
        0.74 + 0.34 * hgt[..., None]
    )
    base = base * (1.0 - seam[..., None] * 0.42) + seam[..., None] * np.array(
        [0.34, 0.34, 0.35]
    )[None, None, :]
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(hgt - seam * 0.6, 1.8), "Non-Color"),
    )


def make_fur(name, tone, seed):
    """Dense short-pile fur, used for the brown bed blanket."""
    w = h = 512
    fine = value_noise(w, h, 210, 3, seed)
    clump = value_noise(w, h, 34, 4, seed + 1)
    streak = value_noise(w, h, 6, 3, seed + 2)
    t = 0.78 + 0.13 * clump + 0.16 * fine + 0.05 * streak
    base = np.array(tone, np.float32)[None, None, :] * t[..., None]
    hgt = 0.55 * fine + 0.30 * clump + 0.15 * streak
    return (
        save_image(name + "_base", np.clip(base, 0, 1)),
        save_image(name + "_normal", normal_from_height(hgt, 1.9), "Non-Color"),
    )



def make_screen(name, w, h, kind, seed):
    rng = np.random.default_rng(seed)
    yy, xx = np.mgrid[0:h, 0:w].astype(np.float32)
    xx /= w
    yy /= h
    if kind == "desktop":
        base = np.zeros((h, w, 3), np.float32)
        base[:] = [0.010, 0.014, 0.024]
        # a restrained blue/violet wallpaper glow, not a neon field
        palette = [
            (0.22, 0.36, 0.65),
            (0.38, 0.26, 0.62),
            (0.16, 0.42, 0.50),
            (0.30, 0.20, 0.42),
        ]
        for cx, cy, rad, col in [
            (0.68, 0.30, 0.30, palette[0]),
            (0.30, 0.62, 0.34, palette[1]),
            (0.82, 0.72, 0.22, palette[2]),
            (0.12, 0.18, 0.25, palette[3]),
        ]:
            d = np.exp(-(((xx - cx) ** 2 + (yy - cy) ** 2) / (2 * rad * rad)))
            base += d[..., None] * np.array(col)[None, None, :] * 0.16
        # menu bar
        base[0:46, :] = [0.025, 0.032, 0.048]
        base[44:46, :] = [0.09, 0.11, 0.16]
        base[18:28, 24:36] = [0.85, 0.86, 0.88]
        for i, col in enumerate(
            [[0.045, 0.060, 0.085], [0.035, 0.048, 0.070], [0.040, 0.054, 0.078]]
        ):
            y0 = 130 + i * 190
            base[y0 : y0 + 155, 110:700] = col
            base[y0 : y0 + 26, 110:700] = [min(1, c * 1.8) for c in col]
            for row in range(5):
                lw = int(rng.uniform(110, 460))
                lx = 140 + int(rng.uniform(0, 50))
                tone = 0.42 + 0.20 * rng.random()
                colr = np.array([tone * 0.6, tone * 0.75, tone])
                base[y0 + 50 + row * 17 : y0 + 56 + row * 17, lx : lx + lw] = colr
        # dock
        base[h - 66 : h - 26, w // 3 : w - w // 3] = [0.035, 0.045, 0.065]
        for i in range(6):
            x0 = w // 3 + 28 + i * 52
            base[h - 60 : h - 32, x0 : x0 + 34] = np.array([0.28, 0.42, 0.68]) * (
                0.55 + 0.45 * rng.random()
            )
    elif kind == "tv":
        base = np.zeros((h, w, 3), np.float32)
        sky = np.array([0.05, 0.16, 0.32]) * (1 - yy[..., None]) + np.array(
            [0.95, 0.52, 0.26]
        ) * yy[..., None]
        base += sky
        sun = np.exp(-(((xx - 0.62) ** 2 + (yy - 0.58) ** 2) / (2 * 0.09**2)))
        base += sun[..., None] * np.array([1.0, 0.65, 0.32])[None, None, :] * 1.8
        ridge = 0.58 + 0.04 * np.sin(xx * 9) + 0.02 * np.sin(xx * 23)
        base *= (yy < ridge)[..., None]
        base += (yy >= ridge)[..., None] * np.array([0.02, 0.025, 0.04])[None, None, :]
    else:  # hub
        base = np.zeros((h, w, 3), np.float32)
        base[:] = [0.035, 0.045, 0.07]
        base += np.exp(-(((xx - 0.5) ** 2 + (yy - 0.45) ** 2) / 0.06))[..., None] * np.array(
            [0.9, 0.55, 0.28]
        )
        base[140:160, 90:430] = [0.85, 0.88, 0.95]
        base[190:210, 90:350] = [0.5, 0.55, 0.65]
        base[300:330, 90:430] = [0.75, 0.5, 0.3]
    return save_image(name, np.clip(base, 0, 1))


print("generating textures…")
WOOD_BASE, WOOD_NORM = make_wood("oak", (0.28, 0.17, 0.09), (0.55, 0.36, 0.20), 3)
WALNUT_BASE, WALNUT_NORM = make_wood("walnut", (0.13, 0.075, 0.04), (0.32, 0.19, 0.10), 8)
PLASTER_BASE, PLASTER_NORM = make_plaster("plaster", (0.72, 0.69, 0.62), 5)
FOIL_BASE, FOIL_NORM = make_foil("foil")
FABRIC_BASE, FABRIC_NORM = make_fabric("fabric", (0.11, 0.13, 0.18), 9)
FUZZ_BASE, FUZZ_NORM = make_fur("fuzz_brown", (0.30, 0.175, 0.095), 12)
FUZZ_DARK_BASE, FUZZ_DARK_NORM = make_fur("fuzz_espresso", (0.17, 0.095, 0.052), 15)
LINEN_BASE, LINEN_NORM = make_fabric("linen", (0.62, 0.60, 0.55), 10)
RUG_BASE, RUG_NORM = make_rug("rug")
SCREEN_MON = make_screen("screen_monitor", 1280, 720, "desktop", 4)
SCREEN_TV = make_screen("screen_tv", 1280, 720, "tv", 6)
SCREEN_HUB = make_screen("screen_hub", 512, 384, "hub", 9)


# ---------------------------------------------------------------------------
# materials
# ---------------------------------------------------------------------------


def _bsdf(mat):
    return mat.node_tree.nodes.get("Principled BSDF")


def mat(
    name,
    base=(0.5, 0.5, 0.5),
    metallic=0.0,
    roughness=0.5,
    base_tex=None,
    normal_tex=None,
    emission_tex=None,
    emission=(0.0, 0.0, 0.0),
    emission_strength=0.0,
    alpha=1.0,
    transmission=0.0,
    hue=None,
    uv_scale=1.0,
):
    m = bpy.data.materials.get(name)
    if m:
        return m
    m = bpy.data.materials.new(name)
    m.use_nodes = True
    m.use_backface_culling = True
    b = _bsdf(m)
    b.inputs["Base Color"].default_value = (*base, 1.0)
    b.inputs["Metallic"].default_value = metallic
    b.inputs["Roughness"].default_value = roughness
    b.inputs["Alpha"].default_value = alpha
    if "Transmission Weight" in b.inputs:
        b.inputs["Transmission Weight"].default_value = transmission
    if alpha < 1.0:
        m.surface_render_method = "DITHERED"
        m.use_transparency_overlap = False
    if emission_strength > 0:
        b.inputs["Emission Color"].default_value = (*emission, 1.0)
        b.inputs["Emission Strength"].default_value = emission_strength
    nt = m.node_tree
    if base_tex or normal_tex or emission_tex:
        uv = nt.nodes.new("ShaderNodeTexCoord")
        mp = nt.nodes.new("ShaderNodeMapping")
        mp.inputs["Scale"].default_value = (uv_scale, uv_scale, uv_scale)
        nt.links.new(uv.outputs["UV"], mp.inputs["Vector"])
    if base_tex:
        t = nt.nodes.new("ShaderNodeTexImage")
        t.image = base_tex
        t.interpolation = "Linear"
        nt.links.new(mp.outputs["Vector"], t.inputs["Vector"])
        nt.links.new(t.outputs["Color"], b.inputs["Base Color"])
    if normal_tex:
        t = nt.nodes.new("ShaderNodeTexImage")
        t.image = normal_tex
        t.interpolation = "Linear"
        nt.links.new(mp.outputs["Vector"], t.inputs["Vector"])
        nm = nt.nodes.new("ShaderNodeNormalMap")
        nm.inputs["Strength"].default_value = 1.0
        nt.links.new(t.outputs["Color"], nm.inputs["Color"])
        nt.links.new(nm.outputs["Normal"], b.inputs["Normal"])
    if emission_tex:
        t = nt.nodes.new("ShaderNodeTexImage")
        t.image = emission_tex
        t.interpolation = "Linear"
        nt.links.new(mp.outputs["Vector"], t.inputs["Vector"])
        nt.links.new(t.outputs["Color"], b.inputs["Emission Color"])
        b.inputs["Emission Strength"].default_value = max(emission_strength, 1.0)
    if hue:
        m["hue"] = hue
    return m


M = {}
M["floor"] = mat("Oak Floor", (0.42, 0.27, 0.15), roughness=0.36, base_tex=WOOD_BASE, normal_tex=WOOD_NORM)
M["walnut"] = mat("Walnut", (0.24, 0.14, 0.075), roughness=0.34, base_tex=WALNUT_BASE, normal_tex=WALNUT_NORM)
M["foil"] = mat("Foil Insulation", (0.62, 0.63, 0.64), metallic=0.55, roughness=0.34, base_tex=FOIL_BASE, normal_tex=FOIL_NORM, uv_scale=3.0)
M["ceiling"] = mat("Ceiling Paint", (0.82, 0.80, 0.76), roughness=0.95)
M["trim"] = mat("Painted Trim", (0.78, 0.76, 0.70), roughness=0.55)
M["dark_wood"] = mat("Dark Oak", (0.07, 0.045, 0.03), roughness=0.45, base_tex=WALNUT_BASE, normal_tex=WALNUT_NORM, uv_scale=1.4)
M["black_metal"] = mat("Blackened Steel", (0.018, 0.019, 0.022), metallic=0.85, roughness=0.42)
M["steel"] = mat("Brushed Steel", (0.42, 0.43, 0.45), metallic=0.9, roughness=0.32)
M["alu"] = mat("Anodized Aluminium", (0.20, 0.21, 0.23), metallic=0.8, roughness=0.38)
M["plastic_black"] = mat("Black Plastic", (0.010, 0.011, 0.013), roughness=0.36)
M["plastic_dark"] = mat("Dark Plastic", (0.035, 0.038, 0.045), roughness=0.48)
M["plastic_white"] = mat("White Plastic", (0.78, 0.78, 0.75), roughness=0.45)
M["duvet"] = mat("Brown Faux Fur Duvet", (0.30, 0.175, 0.095), roughness=0.97, base_tex=FUZZ_BASE, normal_tex=FUZZ_NORM)
M["blanket"] = mat("Espresso Faux Fur Throw", (0.17, 0.095, 0.052), roughness=0.98, base_tex=FUZZ_DARK_BASE, normal_tex=FUZZ_DARK_NORM)
M["linen"] = mat("Linen", (0.64, 0.62, 0.56), roughness=0.9, base_tex=LINEN_BASE, normal_tex=LINEN_NORM)
M["pillow"] = mat("Pillow Linen", (0.55, 0.54, 0.50), roughness=0.92, base_tex=LINEN_BASE, normal_tex=LINEN_NORM)
M["rug"] = mat("Wool Rug", (0.16, 0.17, 0.20), roughness=0.96, base_tex=RUG_BASE, normal_tex=RUG_NORM)
M["leather"] = mat("Black Leather", (0.028, 0.026, 0.025), roughness=0.58)
M["rubber"] = mat("Rubber", (0.012, 0.012, 0.012), roughness=0.82)
M["glass"] = mat("Window Glass", (0.62, 0.72, 0.78), metallic=0.0, roughness=0.04, alpha=0.28, transmission=0.85)
M["glass"].use_backface_culling = False
M["water_blue"] = mat("Blue Water Jug", (0.14, 0.32, 0.64), roughness=0.16, alpha=0.80, transmission=0.30)
M["water_blue"].use_backface_culling = False
M["water_white"] = mat("Water Cooler Shell", (0.82, 0.84, 0.86), roughness=0.34)
M["screen_mon"] = mat("Monitor Screen", (0.02, 0.02, 0.025), roughness=0.18, emission_tex=SCREEN_MON, emission_strength=1.15)
M["screen_tv"] = mat("TV Screen", (0.01, 0.01, 0.012), roughness=0.12, emission_tex=SCREEN_TV, emission_strength=1.5)
M["screen_hub"] = mat("Hub Screen", (0.01, 0.01, 0.012), roughness=0.2, emission_tex=SCREEN_HUB, emission_strength=1.1)
M["screen_off"] = mat("Screen Glass Off", (0.008, 0.009, 0.012), roughness=0.12)
M["plant"] = mat("Plant Leaf", (0.035, 0.10, 0.045), roughness=0.62)
M["plant"].use_backface_culling = False
M["terracotta"] = mat("Terracotta", (0.28, 0.12, 0.07), roughness=0.78)
M["paper"] = mat("Paper", (0.75, 0.73, 0.66), roughness=0.9)
M["white_fabric"] = mat("Lamp Shade", (0.78, 0.72, 0.60), roughness=0.85, alpha=1.0)
M["white_fabric"].use_backface_culling = False
M["led_diffuser"] = mat("LED Diffuser", (0.9, 0.9, 0.85), roughness=0.35, emission=(1.0, 0.9, 0.8), emission_strength=0.4)

# the sample room's own palette
M["wall"] = mat("Studio Plaster", (0.74, 0.70, 0.63), roughness=0.92, base_tex=PLASTER_BASE, normal_tex=PLASTER_NORM)
M["accent"] = mat("Fern Paint", (0.075, 0.125, 0.095), roughness=0.88)
M["sage"] = mat("Sage Linen", (0.24, 0.31, 0.23), roughness=0.94)
M["sage_enamel"] = mat("Sage Enamel", (0.30, 0.40, 0.31), roughness=0.22)
M["rust"] = mat("Rust Wool", (0.46, 0.155, 0.06), roughness=0.95)
M["wool"] = mat("Cream Wool", (0.66, 0.60, 0.49), roughness=0.97, base_tex=LINEN_BASE, normal_tex=LINEN_NORM)
M["boucle"] = mat("Cream Boucle", (0.70, 0.65, 0.55), roughness=0.96)
M["felt"] = mat("Grey Felt", (0.13, 0.14, 0.14), roughness=0.95)
M["glaze"] = mat("Ivory Glaze", (0.72, 0.67, 0.56), roughness=0.24)
M["brass"] = mat("Aged Brass", (0.48, 0.32, 0.13), metallic=0.9, roughness=0.34)
M["quilt"] = mat("Quilted Box Spring", (0.78, 0.76, 0.70), roughness=0.92, base_tex=LINEN_BASE, normal_tex=LINEN_NORM)
M["mesh_back"] = mat("Chair Mesh", (0.035, 0.035, 0.04), roughness=0.75)

HUE = {}


def hue_mat(device, tint):
    name = "HueEmissive_" + device
    if name not in HUE:
        HUE[name] = mat(
            name,
            base=(0.02, 0.02, 0.02),
            roughness=0.4,
            emission=tint,
            emission_strength=4.0,
            hue=device,
        )
    return HUE[name]


for dev, tint in {
    "desk_lamp": (1.0, 0.72, 0.42),
    "floor_lamp": (1.0, 0.66, 0.36),
    "bed_strip": (1.0, 0.45, 0.30),
    "ceiling": (1.0, 0.86, 0.68),
    "tv_bias": (0.55, 0.65, 1.0),
}.items():
    hue_mat(dev, tint)


# ---------------------------------------------------------------------------
# geometry helpers
# ---------------------------------------------------------------------------


def mesh_obj(name, verts, faces, mat_):
    me = bpy.data.meshes.new(name)
    me.from_pydata([tuple(v) for v in verts], [], [tuple(f) for f in faces])
    me.update()
    ob = bpy.data.objects.new(name, me)
    scene.collection.objects.link(ob)
    ob.data.materials.append(mat_)
    return ob


def world_uv(ob, scale=0.25):
    """Project UVs by dominant face normal, in world units (feet)."""
    me = ob.data
    if not me.uv_layers:
        me.uv_layers.new(name="UVMap")
    uv = me.uv_layers.active.data
    mw = ob.matrix_world
    for poly in me.polygons:
        n = (mw.to_3x3() @ poly.normal).normalized()
        ax = max(range(3), key=lambda i: abs(n[i]))
        for li in poly.loop_indices:
            co = mw @ me.vertices[me.loops[li].vertex_index].co
            if ax == 0:
                u, v = co.y, co.z
            elif ax == 1:
                u, v = co.x, co.z
            else:
                u, v = co.x, co.y
            uv[li].uv = (u * scale + 0.5, v * scale + 0.5)


def plane_uv(ob):
    """Map a flat quad 0..1, upright.  Blender's Z is up, so vertical planes
    (screens, glass) use X/Z or Y/Z rather than X/Y."""
    me = ob.data
    if not me.uv_layers:
        me.uv_layers.new(name="UVMap")
    uv = me.uv_layers.active.data
    xs = [v.co.x for v in me.vertices]
    ys = [v.co.y for v in me.vertices]
    zs = [v.co.z for v in me.vertices]
    ex = max(xs) - min(xs)
    ey = max(ys) - min(ys)
    ez = max(zs) - min(zs)
    if ez > max(ex, ey) * 0.2:
        # vertical plane: horizontal axis is x or y, vertical axis is z
        if ex >= ey:
            ua, va, u0, u1, v0, v1 = 0, 2, min(xs), max(xs), min(zs), max(zs)
        else:
            ua, va, u0, u1, v0, v1 = 1, 2, min(ys), max(ys), min(zs), max(zs)
    else:
        ua, va, u0, u1, v0, v1 = 0, 1, min(xs), max(xs), min(ys), max(ys)
    for poly in me.polygons:
        for li in poly.loop_indices:
            co = me.vertices[me.loops[li].vertex_index].co
            uv[li].uv = (
                (co[ua] - u0) / max(1e-6, u1 - u0),
                (co[va] - v0) / max(1e-6, v1 - v0),
            )


def add_bevel(ob, width, segments=2):
    if width <= 0:
        return
    md = ob.modifiers.new("Bevel", "BEVEL")
    md.width = width
    md.segments = segments
    md.limit_method = "ANGLE"
    md.angle_limit = math.radians(35)
    md.harden_normals = True


def box(
    name,
    p0,
    p1,
    material,
    bevel=0.02,
    segments=2,
    coll=FURN,
    cutaway=False,
    entity=None,
    uv_scale=0.25,
    smooth=False,
):
    lo, hi = RB(p0[0], p0[1], p0[2], p1[0], p1[1], p1[2])
    size = hi - lo
    bpy.ops.mesh.primitive_cube_add(size=1.0, location=(lo + hi) * 0.5)
    ob = bpy.context.object
    ob.name = name
    ob.scale = size
    bpy.ops.object.transform_apply(location=False, rotation=False, scale=True)
    ob.data.materials.append(material)
    world_uv(ob, uv_scale)
    if bevel:
        add_bevel(ob, bevel, segments)
    if smooth:
        for p in ob.data.polygons:
            p.use_smooth = True
    put(ob, coll, cutaway)
    if entity:
        ob["entity"] = entity
    ob["id"] = name
    return ob


def rbox(name, x0, y0, z0, x1, y1, z1, material, bevel=0.02, **kw):
    return box(name, (x0, y0, z0), (x1, y1, z1), material, bevel=bevel, **kw)


def cyl(
    name,
    center,
    radius,
    depth,
    material,
    verts=32,
    axis="Z",
    bevel=0.0,
    coll=FURN,
    cutaway=False,
    entity=None,
):
    c = R(*center)
    bpy.ops.mesh.primitive_cylinder_add(vertices=verts, radius=radius, depth=depth, location=c)
    ob = bpy.context.object
    ob.name = name
    if axis == "X":
        ob.rotation_euler = (0, math.pi / 2, 0)
    elif axis == "Y":
        ob.rotation_euler = (math.pi / 2, 0, 0)
    bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)
    ob.data.materials.append(material)
    world_uv(ob, 0.4)
    if bevel:
        add_bevel(ob, bevel, 2)
    for p in ob.data.polygons:
        p.use_smooth = True
    put(ob, coll, cutaway)
    if entity:
        ob["entity"] = entity
    ob["id"] = name
    return ob


def tube(name, p0, p1, radius, material, coll=FURN, entity=None, verts=16):
    a, b = R(*p0), R(*p1)
    d = b - a
    bpy.ops.mesh.primitive_cylinder_add(vertices=verts, radius=radius, depth=d.length, location=(a + b) * 0.5)
    ob = bpy.context.object
    ob.name = name
    ob.rotation_mode = "QUATERNION"
    ob.rotation_quaternion = d.to_track_quat("Z", "Y")
    bpy.ops.object.transform_apply(location=False, rotation=True, scale=True)
    ob.data.materials.append(material)
    world_uv(ob, 0.5)
    for p in ob.data.polygons:
        p.use_smooth = True
    put(ob, coll)
    if entity:
        ob["entity"] = entity
    ob["id"] = name
    return ob


def quad(name, pts, material, coll=FURN, entity=None, scale_uv=1.0, cutaway=False):
    """pts in Twinhaus coords, counter-clockwise when viewed from the front."""
    vs = [R(*p) for p in pts]
    ob = mesh_obj(name, vs, [(0, 1, 2, 3)], material)
    put(ob, coll, cutaway)
    plane_uv(ob)
    if entity:
        ob["entity"] = entity
    ob["id"] = name
    return ob


def screen(name, plane_pts, material, coll=ELEC, entity=None, cutaway=False):
    ob = quad(name, plane_pts, material, coll, entity, cutaway=cutaway)
    # ensure the screen reads as a lit surface from both sides in glTF
    ob.data.materials[0] = material
    return ob


# ---------------------------------------------------------------------------
# architecture
# ---------------------------------------------------------------------------

print("building architecture…")

ROOM_W, ROOM_D, ROOM_H = 18.0, 12.0, 9.0

rbox("room.subfloor", 0, -0.30, 0, ROOM_W, -0.18, ROOM_D, M["plastic_dark"], bevel=0, coll=ARCH, entity="room")
# boards run left to right, in staggered lengths
plank_w = 0.5
gap = 0.012
i = 0
for row in range(int(ROOM_D / plank_w)):
    z0 = row * plank_w
    cuts = [0.0, 4.0 + (row * 2.7) % 5.0, 11.0 + (row * 1.9) % 4.0, ROOM_W]
    for a, b in zip(cuts, cuts[1:]):
        ob = rbox(f"room.floor.plank.{i:03d}", a, -0.10, z0, b - gap, 0.0, z0 + plank_w - gap, M["floor"], bevel=0.008, coll=ARCH, entity="room", uv_scale=0.18)
        off = random.uniform(0, 1)
        for lp in ob.data.uv_layers.active.data:
            # the grain runs along the board
            lp.uv = (lp.uv[1] * 0.55 + off, lp.uv[0] * 1.3 + off)
        i += 1

# walls (back and left visible; right/front are cutaway)
rbox("room.wall.back", 0, 0, -0.22, ROOM_W, ROOM_H, 0, M["wall"], bevel=0.015, coll=ARCH, entity="room")
rbox("room.wall.left", -0.22, 0, 0, 0, ROOM_H, ROOM_D, M["accent"], bevel=0.015, coll=ARCH, entity="room")
rbox("room.wall.right", ROOM_W, 0, 0, ROOM_W + 0.22, ROOM_H, ROOM_D, M["wall"], bevel=0.015, coll=CUT, cutaway=True, entity="room")
rbox("room.ceiling", 0, ROOM_H, 0, ROOM_W, ROOM_H + 0.18, ROOM_D, M["ceiling"], bevel=0, coll=CUT, cutaway=True, entity="room")
for z in (2.0, 6.0, 10.0):
    rbox(f"room.beam.{z:.2f}", 0, ROOM_H - 0.42, z - 0.16, ROOM_W, ROOM_H - 0.02, z + 0.16, M["floor"], bevel=0.02, coll=CUT, cutaway=True, entity="room")

rbox("room.base.back", 0, 0, 0, ROOM_W, 0.36, 0.055, M["trim"], bevel=0.008, coll=ARCH, entity="room")
rbox("room.base.left", 0, 0, 0, 0.055, 0.36, ROOM_D, M["trim"], bevel=0.008, coll=ARCH, entity="room")
rbox("room.base.right", ROOM_W - 0.055, 0, 0, ROOM_W, 0.36, ROOM_D, M["trim"], bevel=0.008, coll=CUT, cutaway=True, entity="room")

# Prefabs look materials up by name in this file, so library materials the
# sample itself does not use still ship: tiny swatches inside the subfloor.
for k, key in enumerate(("foil", "dark_wood", "duvet", "blanket", "rug", "leather", "quilt", "mesh_back", "alu", "steel", "rubber", "walnut", "plastic_dark", "plastic_black", "glass", "linen", "pillow")):
    rbox(f"room.swatch.{key}", 1 + k * 0.5, -0.26, 1, 1.1 + k * 0.5, -0.22, 1.1, M[key], bevel=0, coll=ARCH, entity="room")

# ---------------------------------------------------------------------------
# furniture, electronics, fixtures
#
# Every movable thing is its own `entity`.  The runtime turns each entity into
# local-space geometry around a pivot (written to scene.json below) and drives
# it with a per-entity model matrix, so all of these can be dragged in-app.
#
# The room is invented, not a copy of anyone's home:
#   back wall (z=0):  bed on the left, a mini fridge, then an oak desk with an
#                     ultrawide and a small side screen
#   left wall (x=0):  TV over a low sideboard
#   middle:           rug, armchair and coffee table facing the TV
# ---------------------------------------------------------------------------

print("building furniture…")


def rotate_group(objs, pivot, degrees, axis="Y"):
    """Rotate objects about a Twinhaus-space pivot.  axis Y = up (Blender Z),
    axis X = Twinhaus/Blender X.  Positive Y turns a +z-facing front toward +x."""
    p = R(*pivot)
    bl_axis = {"Y": "Z", "X": "X"}[axis]
    m = Matrix.Translation(p) @ Matrix.Rotation(math.radians(degrees), 4, bl_axis) @ Matrix.Translation(-p)
    bpy.context.view_layer.update()
    for ob in objs:
        ob.matrix_world = m @ ob.matrix_world


def cone(name, center, r_bottom, r_top, depth, material, verts=40, coll=FURN, entity=None):
    bpy.ops.mesh.primitive_cone_add(vertices=verts, radius1=r_bottom, radius2=r_top, depth=depth, location=R(*center))
    ob = bpy.context.object
    ob.name = name
    ob.data.materials.append(material)
    world_uv(ob, 0.4)
    for p in ob.data.polygons:
        p.use_smooth = True
    put(ob, coll)
    if entity:
        ob["entity"] = entity
    ob["id"] = name
    return ob


def leaf(name, base, tip, width, coll, entity):
    """A broad leaf folded along its midrib, from base to tip."""
    b, t = Vector(base), Vector(tip)
    d = t - b
    side = d.cross(Vector((0, 1, 0)))
    side = side.normalized() * width if side.length > 1e-4 else Vector((width, 0, 0))
    mid, up = b + d * 0.5, Vector((0, width * 0.35, 0))
    pts = [b, b + d * 0.25 + side * 0.75 + up, mid + side + up, b + d * 0.8 + side * 0.55 + up, t,
           b + d * 0.8 - side * 0.55 + up, mid - side + up, b + d * 0.25 - side * 0.75 + up, b + d * 0.25, mid, b + d * 0.8]
    faces = [(0, 1, 8), (8, 1, 2, 9), (9, 2, 3, 10), (10, 3, 4), (0, 8, 7), (8, 9, 6, 7), (9, 10, 5, 6), (10, 4, 5)]
    ob = mesh_obj(name, [R(*p) for p in pts], faces, M["plant"])
    world_uv(ob, 0.4)
    put(ob, coll)
    ob["entity"], ob["id"] = entity, name
    return ob


def group(entity, before):
    """Objects of an entity added since `before`."""
    return [o for o in bpy.data.objects if o.get("entity") == entity and o.name not in before]


def legs(prefix, x0, x1, z0, z1, h, r, material, entity):
    for k, (x, z) in enumerate([(x0, z0), (x1, z0), (x0, z1), (x1, z1)]):
        tube(f"{prefix}.leg.{k}", (x, 0.0, z), (x + (0.10 if x == x0 else -0.10), h, z + (0.08 if z == z0 else -0.08)), r, material, entity=entity)


DESK_TOP = 2.45

# ---- desk -----------------------------------------------------------------
DX0, DX1 = 10.4, 16.6
rbox("desk.top", DX0, DESK_TOP - 0.12, 0.25, DX1, DESK_TOP, 2.65, M["floor"], bevel=0.04, entity="desk", uv_scale=0.25)
for k, x in enumerate((DX0 + 0.55, DX1 - 0.55)):
    tube(f"desk.trestle.{k}.a", (x, 0.0, 0.45), (x, DESK_TOP - 0.12, 1.25), 0.06, M["black_metal"], entity="desk")
    tube(f"desk.trestle.{k}.b", (x, 0.0, 2.45), (x, DESK_TOP - 0.12, 1.65), 0.06, M["black_metal"], entity="desk")
    rbox(f"desk.trestle.{k}.bar", x - 0.05, 0.80, 0.80, x + 0.05, 0.90, 2.10, M["black_metal"], bevel=0.01, entity="desk")
rbox("desk.mat", 12.0, DESK_TOP, 1.60, 14.9, DESK_TOP + 0.012, 2.50, M["felt"], bevel=0.01, coll=ELEC, entity="desk")
rbox("keyboard.body", 12.3, DESK_TOP + 0.012, 1.85, 13.7, DESK_TOP + 0.06, 2.25, M["plastic_white"], bevel=0.012, coll=ELEC, entity="desk")
for row in range(5):
    for col in range(14):
        kx, kz = 12.34 + col * 0.095, 1.875 + row * 0.072
        rbox(f"key.{row}.{col}", kx, DESK_TOP + 0.06, kz, kx + 0.08, DESK_TOP + 0.075, kz + 0.058, M["paper"], bevel=0.003, coll=ELEC, entity="desk")
rbox("mouse", 14.15, DESK_TOP + 0.012, 1.90, 14.36, DESK_TOP + 0.10, 2.25, M["plastic_white"], bevel=0.04, segments=3, coll=ELEC, entity="desk")
cyl("desk.mug", (11.70, DESK_TOP + 0.16, 2.15), 0.13, 0.32, M["glaze"], verts=28, bevel=0.01, coll=DECOR, entity="desk")
for k, m_ in enumerate(("terracotta", "paper", "glaze")):
    rbox(f"desk.book.{k}", 15.75 + k * 0.02, DESK_TOP + k * 0.10, 1.75, 16.40 - k * 0.03, DESK_TOP + 0.095 + k * 0.10, 2.25, M[m_], bevel=0.006, coll=DECOR, entity="desk")

# ---- an ultrawide and a small upright side screen ----------------------------


def monitor(k, cx, w, h, y0, z):
    """A flat panel facing +z centred on x=cx; returns its objects."""
    x0, x1, y1 = cx - w / 2, cx + w / 2, y0 + h
    e = dict(coll=ELEC, entity="monitors")
    return [
        rbox(f"monitor.{k}.bezel", x0, y0, z - 0.08, x1, y1, z, M["plastic_black"], bevel=0.018, **e),
        screen(f"monitor.{k}.screen", [(x0 + 0.03, y0 + 0.03, z + 0.004), (x1 - 0.03, y0 + 0.03, z + 0.004), (x1 - 0.03, y1 - 0.03, z + 0.004), (x0 + 0.03, y1 - 0.03, z + 0.004)], M["screen_mon"], ELEC, "monitors"),
        cyl(f"monitor.{k}.foot", (cx, DESK_TOP + 0.02, z - 0.18), 0.34, 0.04, M["black_metal"], verts=40, **e),
        rbox(f"monitor.{k}.column", cx - 0.05, DESK_TOP + 0.03, z - 0.24, cx + 0.05, y0 + h * 0.5, z - 0.12, M["black_metal"], bevel=0.01, **e),
    ]


monitor(0, 13.35, 2.72, 1.18, DESK_TOP + 0.42, 1.05)
rotate_group(monitor(1, 15.15, 0.98, 1.60, DESK_TOP + 0.30, 1.10), (14.75, 0.0, 1.10), -20.0)

# ---- compact PC ---------------------------------------------------------------
rbox("pc.case", 15.85, DESK_TOP + 0.03, 0.45, 16.40, DESK_TOP + 1.05, 1.45, M["plastic_white"], bevel=0.05, segments=3, coll=ELEC, entity="pc")
for k in range(9):
    rbox(f"pc.slat.{k}", 15.93, DESK_TOP + 0.16 + k * 0.09, 1.44, 16.32, DESK_TOP + 0.20 + k * 0.09, 1.46, M["floor"], bevel=0.004, coll=ELEC, entity="pc")
rbox("pc.foot", 15.90, DESK_TOP, 0.52, 16.35, DESK_TOP + 0.04, 1.38, M["rubber"], bevel=0.006, coll=ELEC, entity="pc")

# ---- smart display --------------------------------------------------------------
HX, HZ = 11.15, 2.05
rbox("hub.base", HX - 0.26, DESK_TOP, HZ - 0.14, HX + 0.26, DESK_TOP + 0.10, HZ + 0.14, M["felt"], bevel=0.04, segments=3, coll=ELEC, entity="hub")
rotate_group(
    [
        rbox("hub.body", HX - 0.34, DESK_TOP + 0.08, HZ - 0.03, HX + 0.34, DESK_TOP + 0.54, HZ + 0.03, M["plastic_white"], bevel=0.03, coll=ELEC, entity="hub"),
        screen("hub.screen", [(HX - 0.31, DESK_TOP + 0.11, HZ + 0.034), (HX + 0.31, DESK_TOP + 0.11, HZ + 0.034), (HX + 0.31, DESK_TOP + 0.51, HZ + 0.034), (HX - 0.31, DESK_TOP + 0.51, HZ + 0.034)], M["screen_hub"], ELEC, "hub"),
    ],
    (HX, DESK_TOP + 0.10, HZ),
    12.0,
    axis="X",
)

# ---- desk lamp: a dome on a stem ---------------------------------------------
LX, LZ = 11.0, 0.95
cyl("light.desk_lamp.base", (LX, DESK_TOP + 0.03, LZ), 0.26, 0.06, M["brass"], verts=40, bevel=0.012, coll=LIGHT, entity="desk_lamp")
tube("light.desk_lamp.stem", (LX, DESK_TOP + 0.05, LZ), (LX, DESK_TOP + 1.25, LZ), 0.028, M["brass"], coll=LIGHT, entity="desk_lamp")
cone("light.desk_lamp.shade", (LX, DESK_TOP + 1.22, LZ), 0.42, 0.16, 0.36, M["glaze"], verts=48, coll=LIGHT, entity="desk_lamp")
cyl("light.desk_lamp.diffuser", (LX, DESK_TOP + 1.035, LZ), 0.38, 0.02, hue_mat("desk_lamp", (1.0, 0.72, 0.42)), verts=40, coll=LIGHT, entity="desk_lamp")

# ---- chair: an upholstered shell on a swivel base -------------------------------
CH_X, CH_Z, SEAT_Y = 13.2, 3.75, 1.50
for k in range(4):
    a = k * math.tau / 4 + math.tau / 8
    tube(f"chair.leg.{k}", (CH_X, 0.42, CH_Z), (CH_X + math.cos(a) * 1.0, 0.05, CH_Z + math.sin(a) * 1.0), 0.05, M["floor"], entity="chair")
tube("chair.post", (CH_X, 0.40, CH_Z), (CH_X, SEAT_Y - 0.05, CH_Z), 0.06, M["black_metal"], entity="chair")
rbox("chair.seat", CH_X - 0.82, SEAT_Y - 0.06, CH_Z - 0.80, CH_X + 0.82, SEAT_Y + 0.24, CH_Z + 0.75, M["boucle"], bevel=0.14, segments=4, entity="chair")
back = [rbox("chair.back", CH_X - 0.84, SEAT_Y + 0.15, CH_Z + 0.62, CH_X + 0.84, SEAT_Y + 1.55, CH_Z + 0.86, M["boucle"], bevel=0.12, segments=4, entity="chair")]
rotate_group(back, (CH_X, SEAT_Y + 0.15, CH_Z + 0.74), 10.0, axis="X")
for s in (-1, 1):
    rbox(f"chair.arm.{s}", CH_X + s * 0.86 - 0.09, SEAT_Y + 0.10, CH_Z - 0.35, CH_X + s * 0.86 + 0.09, SEAT_Y + 0.75, CH_Z + 0.78, M["boucle"], bevel=0.08, segments=3, entity="chair")

# ---- TV over a low sideboard, on the left wall ------------------------------------
TV_Y0, TV_Y1 = 3.30, 5.75
TV_Z0, TV_Z1 = 7.15, 11.45
rbox("tv.bezel", 0.06, TV_Y0, TV_Z0, 0.18, TV_Y1, TV_Z1, M["plastic_black"], bevel=0.02, coll=ELEC, entity="tv")
screen(
    "tv.screen",
    [(0.186, TV_Y0 + 0.06, TV_Z0 + 0.06), (0.186, TV_Y1 - 0.06, TV_Z0 + 0.06), (0.186, TV_Y1 - 0.06, TV_Z1 - 0.06), (0.186, TV_Y0 + 0.06, TV_Z1 - 0.06)],
    M["screen_tv"],
    ELEC,
    "tv",
)
rbox("tv.mount", 0.005, 4.0, 8.8, 0.06, 5.0, 9.8, M["black_metal"], bevel=0.01, coll=ELEC, entity="tv")
for nm, b in {
    "top": (0.04, TV_Y1 - 0.08, TV_Z0 + 0.08, 0.07, TV_Y1 - 0.02, TV_Z1 - 0.08),
    "bottom": (0.04, TV_Y0 + 0.02, TV_Z0 + 0.08, 0.07, TV_Y0 + 0.08, TV_Z1 - 0.08),
    "left": (0.04, TV_Y0 + 0.08, TV_Z0 + 0.02, 0.07, TV_Y1 - 0.08, TV_Z0 + 0.08),
    "right": (0.04, TV_Y0 + 0.08, TV_Z1 - 0.08, 0.07, TV_Y1 - 0.08, TV_Z1 - 0.02),
}.items():
    rbox(f"light.tv_bias.{nm}", *b, hue_mat("tv_bias", (0.55, 0.65, 1.0)), bevel=0.004, coll=LIGHT, entity="tv_bias")

SH_TOP, SZ0, SZ1 = 2.05, 6.9, 11.7
rbox("shelf.body", 0.10, 0.55, SZ0, 1.50, SH_TOP, SZ1, M["walnut"], bevel=0.03, entity="shelf")
for k in range(3):
    z0 = SZ0 + 0.06 + k * 1.57
    rbox(f"shelf.door.{k}", 1.49, 0.62, z0, 1.54, SH_TOP - 0.10, z0 + 1.53, M["walnut"], bevel=0.012, entity="shelf")
    cyl(f"shelf.knob.{k}", (1.57, 1.35, z0 + 1.32), 0.04, 0.06, M["brass"], axis="X", verts=16, entity="shelf")
legs("shelf", 0.28, 1.32, SZ0 + 0.35, SZ1 - 0.35, 0.56, 0.045, M["brass"], "shelf")
for k, (m_, h, w) in enumerate([("terracotta", 0.72, 0.11), ("paper", 0.80, 0.09), ("glaze", 0.66, 0.13), ("felt", 0.76, 0.10), ("paper", 0.70, 0.12)]):
    z = SZ0 + 0.35 + k * 0.135
    rbox(f"shelf.book.{k}", 0.30, SH_TOP, z, 0.85, SH_TOP + h, z + w, M[m_], bevel=0.006, coll=DECOR, entity="shelf")

VX, VZ = 0.80, 11.0
cone("water.vase.low", (VX, SH_TOP + 0.14, VZ), 0.14, 0.24, 0.28, M["glaze"], entity="water")
cone("water.vase.high", (VX, SH_TOP + 0.42, VZ), 0.24, 0.09, 0.28, M["glaze"], entity="water")
for k in range(7):
    a = k * math.tau / 7
    top = (VX + math.cos(a) * 0.28, SH_TOP + 1.10 + 0.18 * (k % 3), VZ + math.sin(a) * 0.28)
    tube(f"water.stem.{k}", (VX, SH_TOP + 0.50, VZ), top, 0.010, M["floor"], verts=8, entity="water")
    cone(f"water.bloom.{k}", top, 0.05, 0.015, 0.26, M["paper"], verts=12, entity="water")

# ---- bed: head against the back wall, by the left wall ---------------------------
BX0, BX1 = 1.5, 5.9
BZ0, BZ1 = 0.35, 6.75
rbox("bed.headboard", BX0 - 0.15, 0.0, 0.08, BX1 + 0.15, 3.45, 0.36, M["boucle"], bevel=0.10, segments=4, entity="bed")
rbox("bed.frame", BX0 - 0.05, 0.35, BZ0, BX1 + 0.05, 0.85, BZ1, M["floor"], bevel=0.03, entity="bed")
for k, (x, z) in enumerate([(BX0 + 0.15, 0.6), (BX1 - 0.35, 0.6), (BX0 + 0.15, BZ1 - 0.4), (BX1 - 0.35, BZ1 - 0.4)]):
    rbox(f"bed.leg.{k}", x, 0.0, z, x + 0.2, 0.36, z + 0.2, M["floor"], bevel=0.01, entity="bed")
rbox("bed.mattress", BX0 + 0.04, 0.85, BZ0 + 0.04, BX1 - 0.04, 1.60, BZ1 - 0.06, M["linen"], bevel=0.10, segments=3, entity="bed")
rbox("bed.duvet", BX0 - 0.08, 1.20, 2.05, BX1 + 0.08, 1.84, BZ1 + 0.06, M["sage"], bevel=0.14, segments=3, entity="bed")
rbox("bed.duvet_fold", BX0 - 0.06, 1.72, 1.75, BX1 + 0.06, 1.96, 2.75, M["linen"], bevel=0.09, segments=3, entity="bed")
rbox("bed.throw", BX0 - 0.12, 1.72, 4.85, BX1 + 0.12, 1.94, 6.05, M["rust"], bevel=0.06, segments=3, entity="bed")
for k, x in enumerate((BX0 + 0.20, BX0 + 2.30)):
    rotate_group([rbox(f"bed.pillow.{k}", x, 1.62, 0.50, x + 1.85, 2.12, 1.55, M["pillow"], bevel=0.18, segments=4, entity="bed")], (x, 1.62, 1.0), -14.0, axis="X")
rotate_group([rbox("bed.pillow.accent", BX0 + 1.45, 1.75, 1.25, BX0 + 2.95, 2.55, 1.65, M["rust"], bevel=0.16, segments=4, entity="bed")], (BX0 + 2.2, 1.75, 1.45), -18.0, axis="X")


def soften(name, levels=2, strength=0.035, scale=0.42):
    """Subdivide and displace fabric so duvets and pillows read as soft."""
    ob = bpy.data.objects[name]
    sub = ob.modifiers.new("Soft Subdivision", "SUBSURF")
    sub.levels = levels
    sub.render_levels = levels
    tex = bpy.data.textures.new(f"{name}.wrinkles", "CLOUDS")
    tex.noise_scale = scale
    tex.noise_depth = 2
    disp = ob.modifiers.new("Soft Wrinkles", "DISPLACE")
    disp.texture = tex
    disp.texture_coords = "GLOBAL"
    disp.strength = strength
    disp.mid_level = 0.5


for nm, strength in {
    "bed.duvet": 0.09, "bed.duvet_fold": 0.05, "bed.throw": 0.05, "bed.mattress": 0.02,
    "bed.pillow.0": 0.05, "bed.pillow.1": 0.05, "bed.pillow.accent": 0.04,
}.items():
    soften(nm, 2, strength)

# ---- art over the bed ---------------------------------------------------------------
rbox("art.frame", 2.35, 4.35, 0.01, 5.05, 6.45, 0.10, M["floor"], bevel=0.015, coll=DECOR, entity="art")
rbox("art.paper", 2.45, 4.45, 0.09, 4.95, 6.35, 0.112, M["paper"], bevel=0, coll=DECOR, entity="art")
for nm, x, y, r, m_ in [("sun", 4.15, 5.65, 0.42, "rust"), ("hill", 3.25, 5.05, 0.55, "accent"), ("stone", 4.25, 4.90, 0.28, "terracotta")]:
    cyl(f"art.{nm}", (x, y, 0.114 + 0.002 * len(nm)), r, 0.008, M[m_], axis="X", verts=48, coll=DECOR, entity="art").rotation_euler = (0, 0, math.pi / 2)

# ---- rug, armchair, coffee table ---------------------------------------------------
rbox("rug", 6.4, 0.0, 5.3, 14.2, 0.05, 10.9, M["wool"], bevel=0.02, coll=DECOR, entity="rug", uv_scale=0.5)
for z in (5.75, 10.35):
    rbox(f"rug.stripe.{z}", 6.42, 0.045, z, 14.18, 0.056, z + 0.12, M["rust"], bevel=0, coll=DECOR, entity="rug")

AX, AZ = 12.2, 8.6
rbox("armchair.seat", AX - 1.05, 0.60, AZ - 1.0, AX + 1.05, 1.42, AZ + 1.05, M["rust"], bevel=0.18, segments=4, entity="armchair")
rbox("armchair.back", AX - 1.35, 0.60, AZ - 1.45, AX + 1.35, 2.75, AZ - 0.85, M["rust"], bevel=0.20, segments=4, entity="armchair")
for s in (-1, 1):
    rbox(f"armchair.arm.{s}", AX + s * 1.22 - 0.22, 0.55, AZ - 1.2, AX + s * 1.22 + 0.22, 1.95, AZ + 1.05, M["rust"], bevel=0.18, segments=4, entity="armchair")
    for z in (AZ - 1.15, AZ + 0.80):
        tube(f"armchair.leg.{s}.{z:.1f}", (AX + s * 1.15, 0.0, z), (AX + s * 1.05, 0.62, z), 0.06, M["walnut"], entity="armchair")
rotate_group([o for o in bpy.data.objects if o.get("entity") == "armchair"], (AX, 0.0, AZ), -78.0)

CX, CZ, CT = 8.3, 8.1, 1.30
cyl("coffee.top", (CX, CT - 0.06, CZ), 1.35, 0.12, M["walnut"], verts=72, bevel=0.03, entity="coffee")
for k in range(3):
    a = k * math.tau / 3 + 0.5
    tube(f"coffee.leg.{k}", (CX + math.cos(a) * 1.05, 0.0, CZ + math.sin(a) * 1.05), (CX + math.cos(a) * 0.75, CT - 0.10, CZ + math.sin(a) * 0.75), 0.06, M["walnut"], entity="coffee")
rbox("coffee.book", CX - 0.75, CT, CZ - 0.35, CX + 0.05, CT + 0.10, CZ + 0.25, M["accent"], bevel=0.008, coll=DECOR, entity="coffee")
rbox("coffee.book2", CX - 0.68, CT + 0.10, CZ - 0.28, CX + 0.0, CT + 0.18, CZ + 0.20, M["paper"], bevel=0.008, coll=DECOR, entity="coffee")
cone("coffee.bowl", (CX + 0.55, CT + 0.11, CZ + 0.35), 0.18, 0.34, 0.22, M["glaze"], coll=DECOR, entity="coffee")

# ---- mini fridge, with the coffee things on top ----------------------------------
FX0, FX1, FZ1, FR_H = 7.7, 9.3, 1.65, 2.85
rbox("fridge.body", FX0, 0.18, 0.10, FX1, FR_H, FZ1 - 0.12, M["sage_enamel"], bevel=0.12, segments=4, entity="fridge")
rbox("fridge.door", FX0 + 0.01, 0.22, FZ1 - 0.14, FX1 - 0.01, FR_H - 0.03, FZ1, M["sage_enamel"], bevel=0.07, segments=4, entity="fridge")
rbox("fridge.handle", FX0 + 0.14, 1.55, FZ1, FX0 + 0.22, 2.30, FZ1 + 0.09, M["brass"], bevel=0.02, entity="fridge")
for k, (x, z) in enumerate([(FX0 + 0.2, 0.3), (FX1 - 0.2, 0.3), (FX0 + 0.2, FZ1 - 0.35), (FX1 - 0.2, FZ1 - 0.35)]):
    cyl(f"fridge.foot.{k}", (x, 0.10, z), 0.06, 0.20, M["brass"], verts=16, entity="fridge")
rbox("fridge.tray", FX0 + 0.12, FR_H, 0.35, FX1 - 0.12, FR_H + 0.05, 1.30, M["walnut"], bevel=0.015, entity="fridge")
cone("fridge.pot", (FX0 + 0.50, FR_H + 0.33, 0.80), 0.23, 0.15, 0.56, M["steel"], verts=8, entity="fridge")
cone("fridge.pot.lid", (FX0 + 0.50, FR_H + 0.66, 0.80), 0.16, 0.02, 0.10, M["steel"], verts=8, entity="fridge")
for k in range(2):
    cyl(f"fridge.cup.{k}", (FX0 + 0.95 + 0.24 * k, FR_H + 0.13, 0.70 + 0.25 * k), 0.10, 0.17, M["paper"], verts=24, bevel=0.01, entity="fridge")

# ---- floor lamp: a drum shade on a tripod ------------------------------------------
FL_X, FL_Z = 6.85, 0.95
for k in range(3):
    a = k * math.tau / 3 + math.pi / 6
    tube(f"light.floor_lamp.leg.{k}", (FL_X + math.cos(a) * 0.72, 0.0, FL_Z + math.sin(a) * 0.72), (FL_X, 4.55, FL_Z), 0.04, M["floor"], coll=LIGHT, entity="floor_lamp")
cyl("light.floor_lamp.hub", (FL_X, 4.52, FL_Z), 0.09, 0.22, M["brass"], verts=24, coll=LIGHT, entity="floor_lamp")
cone("light.floor_lamp.shade", (FL_X, 5.25, FL_Z), 0.72, 0.58, 1.10, M["white_fabric"], verts=64, coll=LIGHT, entity="floor_lamp")
cyl("light.floor_lamp.diffuser", (FL_X, 5.81, FL_Z), 0.52, 0.02, hue_mat("floor_lamp", (1.0, 0.66, 0.36)), verts=48, coll=LIGHT, entity="floor_lamp")

# ---- LED strip under a picture ledge above the desk ----------------------------------
rbox("light.bed_strip.ledge", 11.0, 6.10, 0.0, 16.0, 6.22, 0.55, M["floor"], bevel=0.012, coll=LIGHT, entity="bed_strip")
rbox("light.bed_strip.diffuser", 11.1, 6.05, 0.06, 15.9, 6.10, 0.14, hue_mat("bed_strip", (1.0, 0.62, 0.36)), bevel=0.004, coll=LIGHT, entity="bed_strip")
for k, (x, w, h, m_) in enumerate([(11.4, 0.9, 1.2, "accent"), (12.6, 1.3, 0.9, "terracotta"), (14.9, 0.8, 1.1, "rust")]):
    rbox(f"light.bed_strip.print.{k}", x, 6.22, 0.10, x + w, 6.22 + h, 0.16, M["walnut"], bevel=0.01, coll=DECOR, entity="bed_strip")
    rbox(f"light.bed_strip.print.{k}.art", x + 0.08, 6.30, 0.155, x + w - 0.08, 6.14 + h, 0.168, M[m_], bevel=0, coll=DECOR, entity="bed_strip")

# ---- ceiling pendant: a wide dome ----------------------------------------------------
PXC, PZC = 9.0, 6.6
cyl("light.ceiling.canopy", (PXC, ROOM_H - 0.03, PZC), 0.20, 0.06, M["brass"], verts=32, coll=LIGHT, entity="ceiling")
tube("light.ceiling.cord", (PXC, ROOM_H - 0.03, PZC), (PXC, 7.65, PZC), 0.018, M["black_metal"], coll=LIGHT, entity="ceiling")
cone("light.ceiling.shade", (PXC, 7.42, PZC), 0.95, 0.18, 0.52, M["glaze"], verts=72, coll=LIGHT, entity="ceiling")
cyl("light.ceiling.diffuser", (PXC, 7.17, PZC), 0.86, 0.02, hue_mat("ceiling", (1.0, 0.86, 0.68)), verts=64, coll=LIGHT, entity="ceiling")

# ---- floor plant ---------------------------------------------------------------------
PX, PZ = 16.9, 4.6
cone("plant.pot", (PX, 0.45, PZ), 0.42, 0.56, 0.90, M["terracotta"], verts=48, coll=DECOR, entity="plant")
cyl("plant.soil", (PX, 0.89, PZ), 0.50, 0.03, M["plastic_dark"], verts=32, coll=DECOR, entity="plant")
for k in range(16):
    a = k * 2.399  # golden angle, so leaves never line up
    h = 1.7 + 2.5 * (k / 15)
    reach = 0.75 - 0.35 * (k / 15)
    p1 = (PX + math.cos(a) * 0.22, h, PZ + math.sin(a) * 0.22)
    tube(f"plant.stem.{k}", (PX, 0.88, PZ), p1, 0.022, M["plant"], coll=DECOR, entity="plant", verts=8)
    leaf(f"plant.leaf.{k}", p1, (PX + math.cos(a) * (0.22 + reach), h + 0.30, PZ + math.sin(a) * (0.22 + reach)), 0.26, DECOR, "plant")

rbox("room.outlet.back", 9.75, 1.01, 0.0, 10.10, 1.29, 0.03, M["plastic_white"], bevel=0.004, coll=ARCH, entity="room")

# ---------------------------------------------------------------------------
# collections, metadata and export
# ---------------------------------------------------------------------------

# Everything in the cutaway shell gets the flag the runtime looks for.
for ob in bpy.data.objects:
    if ob.name.startswith("room.beam"):
        for c in list(ob.users_collection):
            if c != CUT:
                c.objects.unlink(ob)
        if ob.name not in CUT.objects:
            CUT.objects.link(ob)
        ob["cutaway"] = True

for ob in bpy.data.objects:
    if ob.type == "MESH":
        if ob.name.startswith(("room.floor", "room.wall", "room.ceiling")):
            ob["collision"] = "static"
        ob["asset"] = "twinhaus"

scene["twinhaus_room"] = {"width_ft": ROOM_W, "depth_ft": ROOM_D, "height_ft": ROOM_H}
scene["twinhaus_axes"] = "world x right, y up, z depth; blender = (x, -z, y)"

# camera
cam_data = bpy.data.cameras.new("Camera")
cam = bpy.data.objects.new("Camera", cam_data)
scene.collection.objects.link(cam)
scene.camera = cam
cam_data.lens = 28.0
cam.location = R(20.2, 14.6, 21.0)
target = R(8.0, 3.0, 5.0)
cam.rotation_euler = (target - cam.location).to_track_quat("-Z", "Y").to_euler()

# world: studio gradient
world = bpy.data.worlds.new("Studio")
scene.world = world
world.use_nodes = True
bg = world.node_tree.nodes["Background"]
bg.inputs["Color"].default_value = (0.018, 0.022, 0.030, 1.0)
bg.inputs["Strength"].default_value = 0.55


def area(name, loc, energy, size, color, target):
    d = bpy.data.lights.new(name, "AREA")
    d.energy = energy
    d.shape = "DISK"
    d.size = size
    d.color = color
    ob = bpy.data.objects.new(name, d)
    scene.collection.objects.link(ob)
    ob.location = R(*loc)
    ob.rotation_euler = (R(*target) - ob.location).to_track_quat("-Z", "Y").to_euler()
    return ob


area("Key", (8.0, 14.0, 16.0), 2400, 9.0, (1.0, 0.92, 0.82), (8.0, 1.0, 5.0))
area("Fill", (2.0, 6.0, 2.0), 900, 6.0, (0.62, 0.72, 1.0), (8.0, 3.0, 5.0))
area("Rim", (15.0, 5.0, 9.0), 700, 5.0, (0.85, 0.9, 1.0), (8.0, 3.0, 4.0))

# Hue light home positions (world feet).  The runtime attaches each to its
# fixture entity, so dragging the fixture carries the point light with it.
LIGHTS = {
    "desk_lamp": [LX, DESK_TOP + 0.98, LZ],
    "floor_lamp": [FL_X, 5.55, FL_Z],
    "bed_strip": [13.5, 6.0, 0.20],
    "ceiling": [PXC, 7.10, PZC],
    "tv_bias": [0.08, 4.5, 9.3],
}
for nm, pos in LIGHTS.items():
    d = bpy.data.lights.new(nm + "_ref", "POINT")
    d.energy = 60
    d.color = (1.0, 0.7, 0.45)
    d.shadow_soft_size = 0.35
    ob = bpy.data.objects.new(nm + "_ref", d)
    scene.collection.objects.link(ob)
    ob.location = R(*pos)

# Runtime metadata for each movable entity.
#   mount:   floor   - rests on the floor or on a support surface
#            wall_x  - hangs on the left wall (x fixed), slides in y/z
#            wall_z  - hangs on the back wall (z fixed), slides in x/y
#            ceiling - hangs from the ceiling, slides in x/z
#   parent:  moving the parent carries the child (monitors ride on the desk)
#   surface: top height (world feet) other things can be set down on
ENTITY_META = {
    "desk": {"label": "Desk", "mount": "floor", "surface": DESK_TOP},
    "chair": {"label": "Desk chair", "mount": "floor"},
    "bed": {"label": "Bed", "mount": "floor", "surface": 1.9},
    "rug": {"label": "Rug", "mount": "floor"},
    "plant": {"label": "Floor plant", "mount": "floor"},
    "fridge": {"label": "Mini fridge", "mount": "floor", "surface": FR_H},
    "shelf": {"label": "Sideboard", "mount": "floor", "surface": SH_TOP},
    "water": {"label": "Vase", "mount": "floor", "parent": "shelf"},
    "monitors": {"label": "Monitors", "mount": "floor", "parent": "desk"},
    "pc": {"label": "Desktop PC", "mount": "floor", "parent": "desk"},
    "hub": {"label": "Smart display", "mount": "floor", "parent": "desk"},
    "desk_lamp": {"label": "Desk lamp", "mount": "floor", "parent": "desk"},
    "floor_lamp": {"label": "Floor lamp", "mount": "floor"},
    "tv": {"label": "TV", "mount": "wall_x"},
    "tv_bias": {"label": "TV bias light", "mount": "wall_x", "parent": "tv"},
    "bed_strip": {"label": "Ledge light", "mount": "wall_z"},
    "ceiling": {"label": "Ceiling light", "mount": "ceiling"},
    "armchair": {"label": "Armchair", "mount": "floor"},
    "coffee": {"label": "Coffee table", "mount": "floor", "surface": CT},
    "art": {"label": "Framed print", "mount": "wall_z"},
}

depsgraph = bpy.context.evaluated_depsgraph_get()


def hh_bounds(objs):
    lo = [math.inf] * 3
    hi = [-math.inf] * 3
    for ob in objs:
        ev = ob.evaluated_get(depsgraph)
        me = ev.to_mesh()
        mw = ob.matrix_world
        for v in me.vertices:
            w = mw @ v.co
            p = (w.x, w.z, -w.y)  # Blender -> Twinhaus
            for i in range(3):
                lo[i] = min(lo[i], p[i])
                hi[i] = max(hi[i], p[i])
        ev.to_mesh_clear()
    return lo, hi


by_entity = {}
for ob in bpy.data.objects:
    if ob.type == "MESH" and ob.get("entity"):
        by_entity.setdefault(ob["entity"], []).append(ob)

entities = {}
report = []
for name, meta in ENTITY_META.items():
    objs = by_entity.get(name, [])
    if not objs:
        raise RuntimeError(f"entity {name} has no geometry")
    lo, hi = hh_bounds(objs)
    cx, cy, cz = [(lo[i] + hi[i]) / 2 for i in range(3)]
    mount = meta["mount"]
    if mount == "wall_x":
        pivot = [lo[0], cy, cz]
    elif mount == "wall_z":
        pivot = [cx, cy, lo[2]]
    elif mount == "ceiling":
        pivot = [cx, hi[1], cz]
    else:
        pivot = [cx, meta.get("rest", lo[1]), cz]
    e = dict(meta)
    # Bevels and curves leave a leg a hair off the ground; the piece still stands on it.
    if e["mount"] == "floor" and abs(pivot[1]) < 0.05:
        pivot[1] = 0.0
    e["pivot"] = [round(v, 4) for v in pivot]
    e["min"] = [round(v, 4) for v in lo]
    e["max"] = [round(v, 4) for v in hi]
    if name in LIGHTS:
        e["light"] = LIGHTS[name]
    entities[name] = e
    report.append(
        f"{name:11s} {hi[0]-lo[0]:5.2f} w x {hi[1]-lo[1]:5.2f} h x {hi[2]-lo[2]:5.2f} d   "
        f"x {lo[0]:6.2f}..{hi[0]:6.2f}  y {lo[1]:5.2f}..{hi[1]:5.2f}  z {lo[2]:5.2f}..{hi[2]:5.2f}"
    )

all_lo, all_hi = hh_bounds([ob for ob in bpy.data.objects if ob.type == "MESH"])
report.append(
    f"WORLD       x {all_lo[0]:.2f}..{all_hi[0]:.2f}  y {all_lo[1]:.2f}..{all_hi[1]:.2f}  z {all_lo[2]:.2f}..{all_hi[2]:.2f}"
)
TOL = 0.35
assert all_lo[0] > -TOL and all_hi[0] < ROOM_W + TOL, "x out of room"
assert all_lo[1] > -TOL and all_hi[1] < ROOM_H + TOL, "y out of room"
assert all_lo[2] > -TOL and all_hi[2] < ROOM_D + TOL, "z out of room"
for name, e in entities.items():
    if e["mount"] == "floor" and e.get("parent") is None:
        assert abs(e["min"][1]) < 0.02, f"{name} does not sit on the floor ({e['min'][1]:.3f})"
    if e.get("parent") in entities and e["mount"] == "floor":
        top = entities[e["parent"]].get("surface")
        if top is not None:
            assert abs(e["pivot"][1] - top) < 0.02, f"{name} floats above/below its {e['parent']} ({e['pivot'][1]:.3f} vs {top})"
print("\n".join(report))
with open(os.path.join(REF, "bounds.txt"), "w") as f:
    f.write("\n".join(report) + "\n")

import json

meta = {
    "name": "Garden studio",
    "units": "feet",
    "room": {"width": ROOM_W, "depth": ROOM_D, "height": ROOM_H},
    "axes": {"world": "x right, y up, z depth", "blender": "x, -z, y", "gltf": "x, y, z"},
    "entities": entities,
    "cutaway": sorted(ob.name for ob in bpy.data.objects if ob.get("cutaway")),
    "lights": LIGHTS,
}
with open(os.path.join(ASSETS, "scene.json"), "w") as f:
    json.dump(meta, f, indent=2)


# save the editable source
bpy.ops.wm.save_as_mainfile(filepath=BLEND)
print("saved", BLEND)

# export GLB
bpy.ops.preferences.addon_enable(module="io_scene_gltf2")
bpy.ops.export_scene.gltf(
    filepath=GLB,
    export_format="GLB",
    use_selection=False,
    export_apply=True,
    export_yup=True,
    export_extras=True,
    export_tangents=False,
    export_materials="EXPORT",
    export_cameras=False,
    export_lights=False,
    export_texcoords=True,
    export_normals=True,
    export_animations=False,
    export_image_format="AUTO",
    export_optimize_animation_size=False,
)
print("exported", GLB, os.path.getsize(GLB))

RENDER_MODE = os.environ.get("TWINHAUS_RENDER", os.environ.get("HUEHAUS_RENDER", "all"))
if RENDER_MODE == "0":
    print("TWINHAUS_RENDER=0, skipping reference renders")
    print("done")
    sys.exit(0)

# ---------------------------------------------------------------------------
# Cycles reference renders
# ---------------------------------------------------------------------------

print("rendering reference images…")
bpy.ops.preferences.addon_enable(module="cycles")
scene.render.engine = "CYCLES"
scene.cycles.samples = 96
scene.cycles.use_denoising = True
scene.cycles.max_bounces = 6
try:
    scene.cycles.device = "GPU"
except Exception:
    scene.cycles.device = "CPU"
scene.view_settings.view_transform = "AgX"
try:
    scene.view_settings.look = "AgX - Medium High Contrast"
except Exception:
    pass
scene.render.resolution_x = 1600
scene.render.resolution_y = 1150
scene.render.resolution_percentage = 100
scene.render.image_settings.file_format = "PNG"
scene.render.film_transparent = False

# hero: cutaway dollhouse
CUT.hide_render = True
for ob in CUT.objects:
    ob.hide_render = True
cam.location = R(20.5, 14.5, 23.0)
cam.rotation_euler = (R(8.8, 2.0, 5.4) - cam.location).to_track_quat("-Z", "Y").to_euler()
cam_data.lens = 38.0
scene.render.filepath = os.path.join(REF, "hero.png")
bpy.ops.render.render(write_still=True)
print("rendered", scene.render.filepath)
if os.environ.get("TWINHAUS_RENDER_ONLY", os.environ.get("HUEHAUS_RENDER_ONLY")) == "hero":
    print("done (hero only)")
    sys.exit(0)

if RENDER_MODE not in ("all", "interior"):
    print("done (hero only)")
    sys.exit(0)

# interior: full architecture, eye level near the door
CUT.hide_render = False
for ob in CUT.objects:
    ob.hide_render = False
cam.location = R(2.0, 5.6, 8.9)
cam.rotation_euler = (R(10.0, 3.0, 2.0) - cam.location).to_track_quat("-Z", "Y").to_euler()
cam_data.lens = 24.0
scene.render.filepath = os.path.join(REF, "interior.png")
bpy.ops.render.render(write_still=True)
print("rendered", scene.render.filepath)

# floor plan
CUT.hide_render = True
cam_data.type = "ORTHO"
cam_data.ortho_scale = 21.0
cam.location = R(9.0, 30.0, 6.0)
cam.rotation_euler = (R(9.0, 0.0, 6.0) - cam.location).to_track_quat("-Z", "Y").to_euler()
scene.render.resolution_x = 1400
scene.render.resolution_y = 900
scene.render.filepath = os.path.join(REF, "floorplan.png")
bpy.ops.render.render(write_still=True)
print("rendered", scene.render.filepath)

print("done")
