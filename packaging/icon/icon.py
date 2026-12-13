import math, sys
from typing import Callable, NamedTuple
import numpy as np
from PIL import Image, ImageDraw, ImageFilter

N, OUT = 2048, 512
BLUE = np.array([0, 114, 178.0])
GLAZE = np.array([235, 235, 240.0])
LIGHT = np.array([-0.45, -0.6, 0.66]) / np.linalg.norm([-0.45, -0.6, 0.66])
ICING_HEIGHT, DRIP_DEPTH, DRIPS = 0.17, 0.09, 9


class Part(NamedTuple):
    tris: np.ndarray
    colour: Callable[[np.ndarray, np.ndarray], np.ndarray]
    wire_only: bool


def rot(T, ax, ay, az):
    cx, sx, cy, sy, cz, sz = math.cos(ax), math.sin(ax), math.cos(ay), math.sin(ay), math.cos(az), math.sin(az)
    R = np.array([[1, 0, 0], [0, cx, -sx], [0, sx, cx]]) @ np.array([[cy, 0, sy], [0, 1, 0], [-sy, 0, cy]]) \
        @ np.array([[cz, -sz, 0], [sz, cz, 0], [0, 0, 1]])
    return T @ R.T


def tile(dark=True):
    S = OUT * 4
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    top, bot = ((58, 61, 66), (22, 23, 26)) if dark else ((246, 247, 249), (214, 218, 224))
    grad = Image.new("RGBA", (S, S))
    g = np.linspace(0, 1, S)[:, None, None]
    arr = (np.array(top) * (1 - g) + np.array(bot) * g).repeat(S, 1)
    grad = Image.fromarray(np.dstack([arr, np.full((S, S), 255)]).astype(np.uint8))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([64, 64, S - 64, S - 64], radius=416, fill=255)
    img.paste(grad, (0, 0), mask)
    ring = Image.new("L", (S, S), 0)
    ImageDraw.Draw(ring).rounded_rectangle([70, 70, S - 70, S - 70], radius=410, outline=40 if dark else 70, width=10)
    edge = Image.new("RGBA", (S, S), (255, 255, 255, 255) if dark else (0, 0, 0, 255))
    img.paste(edge, (0, 0), ring)
    return img.resize((OUT, OUT), Image.LANCZOS)


def render(parts, fill=0.70, dark=True, edges=1.1, shadow=0.55):
    allp = np.concatenate([p.tris.reshape(-1, 3)[:, :2] for p in parts])
    lo, hi = allp.min(0), allp.max(0)
    sc = fill * N / (hi - lo).max(); cen = (lo + hi) / 2
    z = np.full((N, N), -1e9); col = np.zeros((N, N, 3)); al = np.zeros((N, N))
    P = lambda p: np.array([N / 2 + (p[0] - cen[0]) * sc, N / 2 - (p[1] - cen[1]) * sc + 24])
    for tris, colour, wire in parts:
        for t in tris:
            n = np.cross(t[1] - t[0], t[2] - t[0]); ln = np.linalg.norm(n)
            if ln == 0: continue
            n = n / ln
            if n[2] <= 0 and not wire: continue
            a, b, c = P(t[0]), P(t[1]), P(t[2])
            x0, y0 = np.maximum(np.floor(np.minimum(np.minimum(a, b), c)).astype(int), 0)
            x1, y1 = np.minimum(np.ceil(np.maximum(np.maximum(a, b), c)).astype(int), N - 1)
            if x1 < x0 or y1 < y0: continue
            ys, xs = np.mgrid[y0:y1 + 1, x0:x1 + 1] + 0.5
            d = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1])
            if abs(d) < 1e-9: continue
            w0 = ((b[1] - c[1]) * (xs - c[0]) + (c[0] - b[0]) * (ys - c[1])) / d
            w1 = ((c[1] - a[1]) * (xs - c[0]) + (a[0] - c[0]) * (ys - c[1])) / d
            w2 = 1 - w0 - w1
            inside = (w0 >= 0) & (w1 >= 0) & (w2 >= 0)
            zz = w0 * t[0][2] + w1 * t[1][2] + w2 * t[2][2]
            alt = np.array([abs(d) / np.linalg.norm(b - c), abs(d) / np.linalg.norm(c - a), abs(d) / np.linalg.norm(a - b)])
            ep = np.minimum(np.minimum(w0 * alt[0], w1 * alt[1]), w2 * alt[2])
            base = np.array(colour(t, n), float)
            if wire:
                win = inside & (ep < 2.2 * 4) & (zz + 0.02 > z[y0:y1 + 1, x0:x1 + 1])
                pix = np.broadcast_to(base, ep.shape + (3,))
            else:
                win = inside & (zz > z[y0:y1 + 1, x0:x1 + 1])
                k = 0.42 + 0.72 * max(0.0, float(n @ LIGHT)); spec = max(0.0, float(n[2])) ** 18 * 0.35
                c_ = np.clip(base * k + 255 * spec, 0, 255)
                if edges:
                    e = np.clip(ep / (edges * 4), 0, 1)[..., None]
                    pix = c_ * e + base * 0.5 * (1 - e)
                else:
                    pix = np.broadcast_to(c_, ep.shape + (3,))
                z[y0:y1 + 1, x0:x1 + 1][win] = zz[win]
            if not win.any(): continue
            col[y0:y1 + 1, x0:x1 + 1][win] = pix[win]
            al[y0:y1 + 1, x0:x1 + 1][win] = 1
    mesh = Image.fromarray(np.dstack([col, al * 255]).astype(np.uint8)).resize((OUT, OUT), Image.LANCZOS)
    base = tile(dark)
    sh = Image.new("RGBA", (OUT, OUT), (0, 0, 0, 0))
    sh.putalpha(mesh.split()[3].point(lambda v: int(v * shadow)))
    sh = sh.filter(ImageFilter.GaussianBlur(12)); s2 = Image.new("RGBA", (OUT, OUT)); s2.paste(sh, (0, 10))
    out = Image.alpha_composite(Image.alpha_composite(base, s2), mesh)
    out.putalpha(base.split()[3])
    return out


def torus(R, r, nu, nv, wobble=0.0):
    def point(u, v):
        rr = r * (1 + wobble * math.sin(3 * u + 2 * v))
        return ((R + rr * math.cos(v)) * math.cos(u), (R + rr * math.cos(v)) * math.sin(u),
                rr * math.sin(v))
    us = [2 * math.pi * i / nu for i in range(nu)]
    vs = [2 * math.pi * j / nv for j in range(nv)]
    V = [[point(u, v) for v in vs] for u in us]
    T = []
    for i in range(nu):
        for j in range(nv):
            a, b = V[i][j], V[i][(j + 1) % nv]
            c, d = V[(i + 1) % nu][j], V[(i + 1) % nu][(j + 1) % nv]
            T += [(a, c, b), (b, c, d)]
    return np.array(T)


def iced(t):
    c = t.mean(0)
    return c[2] > ICING_HEIGHT + DRIP_DEPTH * math.sin(DRIPS * math.atan2(c[1], c[0]))


if __name__ == "__main__":
    out_dir = sys.argv[1]
    view = (math.radians(-50), math.radians(8), math.radians(-10))
    dough = rot(torus(1.0, 0.45, 36, 16, 0.05), *view)
    icing = torus(1.0, 0.47, 36, 16, 0.05)
    icing = rot(np.array([t for t in icing if iced(t)]), *view)
    solid = lambda rgb: (lambda t, n: rgb)
    icon = render([Part(dough, solid(BLUE), False), Part(icing, solid(GLAZE), False)], fill=0.74)
    icon.save(f"{out_dir}/phenomesh-512.png")
    icon.resize((256, 256), Image.LANCZOS).save(f"{out_dir}/phenomesh.png")
