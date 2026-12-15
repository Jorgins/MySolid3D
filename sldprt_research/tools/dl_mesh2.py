"""Решающая проба: собирается ли из Contents/DisplayLists замкнутая сетка.

Отличия от dl_mesh.py: габариты берутся из самих данных (по всем тройкам), тройки с нулями
разрешены, разрывы длиной до 2 троек сшиваются. Критерий — доля рёбер с двумя гранями.

    python -I dl_mesh2.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def all_triples(dl):
    n = len(dl) // 12
    return [struct.unpack_from("<3f", dl, 12 * k) for k in range(n)]


def data_box(triples):
    xs = [p[0] for p in triples]
    ys = [p[1] for p in triples]
    zs = [p[2] for p in triples]
    return (min(xs), max(xs), min(ys), max(ys), min(zs), max(zs))


def finite(p):
    return all(v == v and abs(v) < 1e6 for v in p)


def runs(triples, box, gap=2, margin=2.0):
    span_x = box[1] - box[0] or 1.0
    span_y = box[3] - box[2] or 1.0
    span_z = box[5] - box[4] or 1.0
    lo = (box[0] - margin * span_x, box[2] - margin * span_y, box[4] - margin * span_z)
    hi = (box[1] + margin * span_x, box[3] + margin * span_y, box[5] + margin * span_z)
    ok = [
        finite(p) and all(lo[i] <= p[i] <= hi[i] for i in range(3)) and max(abs(v) for v in p) > 1e-9
        for p in triples
    ]
    out, start, miss = [], None, 0
    for k, good in enumerate(ok + [False] * (gap + 1)):
        if good:
            if start is None:
                start = k
            miss = 0
        elif start is not None:
            miss += 1
            if miss > gap:
                out.append((start, k - miss))
                start = None
    return out


def build(triples, rs, strip):
    verts, tris = [], []
    for a, b in rs:
        base = len(verts)
        verts.extend(triples[a:b])
        n = b - a
        if strip:
            for k in range(n - 2):
                i, j, m = base + k, base + k + 1, base + k + 2
                tris.append((i, m, j) if k % 2 else (i, j, m))
        else:
            for k in range(0, n - 2, 3):
                tris.append((base + k, base + k + 1, base + k + 2))
    return verts, tris


def weld(verts, tris, eps):
    ids = {}
    remap = []
    for p in verts:
        key = (round(p[0] / eps), round(p[1] / eps), round(p[2] / eps))
        if key not in ids:
            ids[key] = len(ids)
        remap.append(ids[key])
    out = [(remap[a], remap[b], remap[c]) for a, b, c in tris]
    out = [t for t in out if t[0] != t[1] and t[1] != t[2] and t[0] != t[2]]
    return len(ids), out


def quality(tris):
    edges = Counter()
    for a, b, c in tris:
        for u, v in ((a, b), (b, c), (c, a)):
            edges[tuple(sorted((u, v)))] += 1
    if not edges:
        return 0, 0.0, {}
    twice = sum(1 for v in edges.values() if v == 2)
    return len(edges), twice / len(edges), Counter(edges.values())


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-38s нет DisplayLists" % os.path.basename(path)[:38])
            continue
        triples = all_triples(dl)
        box = data_box(triples)
        print("=" * 110)
        print("%s: %d байт, троек %d, габариты (%.4g..%.4g, %.4g..%.4g, %.4g..%.4g)" % (
            os.path.basename(path)[:38], len(dl), len(triples), *box))
        for gap in (0, 2):
            rs = runs(triples, box, gap=gap)
            cov = sum(b - a for a, b in rs)
            for strip in (True, False):
                for eps in (1e-6, 1e-5):
                    verts, tris = build(triples, rs, strip)
                    nv, tris2 = weld(verts, tris, eps)
                    ne, frac, hist = quality(tris2)
                    print("  зазор %d, %-6s, eps %g: троек %5d, вершин %5d, рёбер %5d, доля рёбер 2-гран %.3f  %s" % (
                        gap, "полосы" if strip else "тройки", eps, len(tris2), nv, ne, frac, dict(sorted(hist.items()))))
            print("     покрыто троек: %d из %d (%d%%)" % (cov, len(triples), 100 * cov // max(1, len(triples))))
    return 0


if __name__ == "__main__":
    sys.exit(main())
