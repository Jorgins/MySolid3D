"""Проба сборки сетки из Contents/DisplayLists: участки float32-троек -> треугольники.

Проверка качества — доля рёбер, входящих ровно в два треугольника (у замкнутой сетки она близка к 1).
Треугольники склеиваются по позициям вершин (округление 1e-6), потому что на стыках полос вершины
дублируются.

    python -I dl_mesh.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

EPS = 1e-6


def triple_runs(dl, lo, hi):
    """Максимальные участки float32-троек в габаритах (для всех сдвигов 0..11), без перекрытий."""
    found = []
    for shift in range(12):
        n = (len(dl) - shift) // 12
        start = None
        for k in range(n + 1):
            ok = False
            if k < n:
                x, y, z = struct.unpack_from("<3f", dl, shift + 12 * k)
                ok = (
                    all(lo[i] <= v <= hi[i] for i, v in enumerate((x, y, z)))
                    and max(abs(x), abs(y), abs(z)) > EPS
                )
            if ok and start is None:
                start = k
            elif not ok and start is not None:
                if k - start >= 3:
                    found.append((shift + 12 * start, shift + 12 * k))
                start = None
    found.sort(key=lambda r: (r[0], -(r[1] - r[0])))
    kept = []
    for s, e in found:
        if kept and s < kept[-1][1]:
            continue
        kept.append((s, e))
    return kept


def build(runs, dl, strip):
    verts, tris = [], []
    for s, e in runs:
        n = (e - s) // 12
        base = len(verts)
        for k in range(n):
            verts.append(struct.unpack_from("<3f", dl, s + 12 * k))
        if strip:
            for k in range(n - 2):
                a, b, c = base + k, base + k + 1, base + k + 2
                tris.append((a, c, b) if k % 2 else (a, b, c))
        else:
            for k in range(0, n - 2, 3):
                tris.append((base + k, base + k + 1, base + k + 2))
    return verts, tris


def weld(verts, tris):
    """Склейка одинаковых позиций: индексы -> канонические, отдельные вершины -> уникальные."""
    key = lambda p: (round(p[0] / 1e-6), round(p[1] / 1e-6), round(p[2] / 1e-6))
    ids = {}
    remap = []
    for p in verts:
        k = key(p)
        if k not in ids:
            ids[k] = len(ids)
        remap.append(ids[k])
    out = [(remap[a], remap[b], remap[c]) for a, b, c in tris]
    out = [t for t in out if t[0] != t[1] and t[1] != t[2] and t[0] != t[2]]
    return len(ids), out


def stats(nverts, tris):
    edges = Counter()
    for a, b, c in tris:
        for u, v in ((a, b), (b, c), (c, a)):
            edges[tuple(sorted((u, v)))] += 1
    twice = sum(1 for v in edges.values() if v == 2)
    return len(edges), (twice / len(edges) if edges else 0.0), Counter(edges.values())


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-38s нет DisplayLists" % os.path.basename(path)[:38])
            continue
        box = struct.unpack_from("<6d", dl, 0x18)
        lo = [min(box[0], box[3]) * 1.15 - 1e-9, min(box[1], box[4]) * 1.15 - 1e-9, min(box[2], box[5]) * 1.15 - 1e-9]
        hi = [max(box[0], box[3]) * 1.15 + 1e-9, max(box[1], box[4]) * 1.15 + 1e-9, max(box[2], box[5]) * 1.15 + 1e-9]
        runs = triple_runs(dl, lo, hi)
        print("=" * 110)
        print("%s: участков %d (суммарно %d байт из %d)" % (
            os.path.basename(path)[:38], len(runs), sum(e - s for s, e in runs), len(dl)))
        for strip in (True, False):
            verts, tris = build(runs, dl, strip)
            nv, tris2 = weld(verts, tris)
            nedges, frac, hist = stats(nv, tris2)
            xs = [p[0] for p in verts] or [0]
            ys = [p[1] for p in verts] or [0]
            zs = [p[2] for p in verts] or [0]
            got = (min(xs), max(xs), min(ys), max(ys), min(zs), max(zs))
            print("  %-8s троек %5d, склеенных вершин %5d, рёбер %5d, доля рёбер с 2 гранями %.3f  %s" % (
                "полосы" if strip else "тройки", len(tris2), nv, nedges, frac,
                "габариты (%.4g..%.4g, %.4g..%.4g, %.4g..%.4g)" % got))
            print("           кратность рёбер: %s" % dict(sorted(hist.items())))
    return 0


if __name__ == "__main__":
    sys.exit(main())
