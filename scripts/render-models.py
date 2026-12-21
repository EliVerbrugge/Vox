"""Look at the building models without the game: rasterise the scene `models::dump_models`
writes (triangles, x y z r g b as f32 per corner) to a PNG.

    MODELS_DUMP=/tmp/scene.bin cargo test -p vs-game --lib dump_models -- --ignored
    python3 scripts/render-models.py /tmp/scene.bin out.png [yaw pitch] [cx cz scale] [W H]

Yaw 0 looks north like the game's camera, pitch is degrees down; cx cz scale frame a part of the
scene (pixels per block)."""
import sys, math
import numpy as np
from PIL import Image

data = np.fromfile(sys.argv[1], dtype='<f4').reshape(-1, 3, 6)
out = sys.argv[2]
yaw = math.radians(float(sys.argv[3])) if len(sys.argv) > 3 else 0.0
pitch = math.radians(float(sys.argv[4])) if len(sys.argv) > 4 else 54.0
cx, cz, scale = (float(sys.argv[5]), float(sys.argv[6]), float(sys.argv[7])) if len(sys.argv) > 7 else (10.0, 9.0, 55.0)
W, H = (int(sys.argv[8]), int(sys.argv[9])) if len(sys.argv) > 9 else (1600, 1000)

pos = data[:, :, :3].astype(np.float64)
col = data[:, 0, 3:].astype(np.float64)
# Ground plane.
g = 40
ground = np.array([[[-g, 0, -g], [g, 0, g], [g, 0, -g]], [[-g, 0, -g], [-g, 0, g], [g, 0, g]]], dtype=np.float64)
pos = np.concatenate([pos, ground])
col = np.concatenate([col, np.array([[0.16, 0.36, 0.10]] * 2)])

# Camera: from +z rotated by yaw, looking down by pitch; orthographic.
fwd = -np.array([math.sin(yaw) * math.cos(pitch), math.sin(pitch), math.cos(yaw) * math.cos(pitch)])
right = np.cross(fwd, [0, 1, 0]); right /= np.linalg.norm(right)
up = np.cross(right, fwd)
centre = np.array([cx, 1.5, cz])
rel = pos - centre
sx = (rel @ right) * scale + W / 2
sy = -(rel @ up) * scale + H / 2
depth = rel @ fwd

n = np.cross(pos[:, 1] - pos[:, 0], pos[:, 2] - pos[:, 0])
n /= np.linalg.norm(n, axis=1, keepdims=True) + 1e-12
sun = np.array([0.45, 1.0, 0.55]); sun /= np.linalg.norm(sun)
light = 0.42 + 0.68 * np.clip(n @ sun, 0, 1) + 0.08 * n[:, 1]
shade = np.clip(col * light[:, None], 0, 1)
srgb = np.where(shade <= 0.0031308, shade * 12.92, 1.055 * shade ** (1 / 2.4) - 0.055)
facing = (n @ fwd) < 0  # back-face cull

img = np.zeros((H, W, 3)); img[:] = [0.62, 0.80, 0.98]
zb = np.full((H, W), np.inf)
for t in np.nonzero(facing)[0]:
    xs, ys, zs = sx[t], sy[t], depth[t]
    x0, x1 = max(int(xs.min()), 0), min(int(xs.max()) + 1, W)
    y0, y1 = max(int(ys.min()), 0), min(int(ys.max()) + 1, H)
    if x0 >= x1 or y0 >= y1:
        continue
    px, py = np.meshgrid(np.arange(x0, x1) + 0.5, np.arange(y0, y1) + 0.5)
    (ax, bx, cx2), (ay, by, cy) = xs, ys
    d = (by - cy) * (ax - cx2) + (cx2 - bx) * (ay - cy)
    if abs(d) < 1e-9:
        continue
    l1 = ((by - cy) * (px - cx2) + (cx2 - bx) * (py - cy)) / d
    l2 = ((cy - ay) * (px - cx2) + (ax - cx2) * (py - cy)) / d
    l3 = 1 - l1 - l2
    inside = (l1 >= -1e-6) & (l2 >= -1e-6) & (l3 >= -1e-6)
    z = l1 * zs[0] + l2 * zs[1] + l3 * zs[2]
    sub = zb[y0:y1, x0:x1]
    m = inside & (z < sub)
    sub[m] = z[m]
    img[y0:y1, x0:x1][m] = srgb[t]
Image.fromarray((img * 255).astype(np.uint8)).save(out)
print("ok", out)
