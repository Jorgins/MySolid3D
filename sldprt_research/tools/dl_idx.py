"""Проба: есть ли в Contents/DisplayLists индексы треугольников и собирается ли из них сетка.

Вершины берутся как все тройки-координаты (K) в порядке появления. Индексы ищутся как участки
u32 или u16, где все значения < числа вершин. Собираются треугольники, считается доля рёбер
с двумя гранями (у замкнутой сетки близка к 1).

    python -I dl_idx.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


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
        n = len(dl) // 12
        verts = []
        vidx = {}
        for k in range(n):
            p = struct.unpack_from("<3f", dl, 12 * k)
            if p == (0.0, 0.0, 0.0):
                continue
            if all(lo[i] <= v <= hi[i] for i, v in enumerate(p)) and max(abs(v) for v in p) > 1e-9:
                vidx[k] = len(verts)
                verts.append(p)
        print("=" * 110)
        print("%s: вершин-троек %d" % (os.path.basename(path)[:38], len(verts)))
        if len(verts) < 3:
            continue
        nv = len(verts)
        best = None
        for width, fmt in ((2, "<H"), (4, "<I")):
            step = 3 * width
            for shift in range(step):
                vals = struct.unpack_from("<%d%s" % ((len(dl) - shift) // width, fmt[-1]), dl, shift)
                run = []
                runs = []
                for i, v in enumerate(vals):
                    if v < nv:
                        run.append((i, v))
                    else:
                        if len(run) >= 6:
                            runs.append(run)
                        run = []
                if len(run) >= 6:
                    runs.append(run)
                for r in runs:
                    idxs = [v for _, v in r]
                    tris = [tuple(idxs[i : i + 3]) for i in range(0, len(idxs) - 2, 3)]
                    tris = [t for t in tris if t[0] != t[1] and t[1] != t[2] and t[0] != t[2]]
                    edges = Counter()
                    for a, b, c in tris:
                        for u, w in ((a, b), (b, c), (c, a)):
                            edges[tuple(sorted((u, w)))] += 1
                    frac = sum(1 for v in edges.values() if v == 2) / len(edges) if edges else 0.0
                    if len(tris) >= 8 and (best is None or frac > best[0]):
                        best = (frac, width, shift, r[0][0], len(tris), len(edges))
        if best:
            frac, width, shift, off, ntris, nedges = best
            print("  лучший вариант: индексы %d байт, сдвиг %d, смещение слова %d (байт %#x): треугольников %d, рёбер %d, доля рёбер 2-гран %.3f" % (
                width, shift, off, off * width, ntris, nedges, frac))
        else:
            print("  участков индексов не найдено")
    return 0


if __name__ == "__main__":
    sys.exit(main())
