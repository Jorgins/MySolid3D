"""Проба: раскладка 480-байтовых блоков Contents/DisplayLists по порядку и сборка решётки.

Блок помечается: K — все 40 троек координаты (в габаритах), N — все нормали (единичные),
Z — все нули, ? — смешанный. Затем блоки K подряд трактуются как строки вершин:
треугольники между строками i и i+1. Критерий — доля рёбер с двумя гранями.

    python -I dl_rows.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

BLOCK = 480
PER = 40


def kind(base, dl, lo, hi):
    k = n = z = 0
    for i in range(PER):
        p = struct.unpack_from("<3f", dl, base + 12 * i)
        if p == (0.0, 0.0, 0.0):
            z += 1
            continue
        if all(lo[j] <= v <= hi[j] for j, v in enumerate(p)) and max(abs(v) for v in p) > 1e-9:
            k += 1
            continue
        r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]) ** 0.5
        if 0.85 <= r <= 1.15:
            n += 1
    if k == PER:
        return "K"
    if n == PER:
        return "N"
    if z == PER:
        return "Z"
    return "?"


def grid_quality(rows):
    if len(rows) < 2:
        return 0, 0.0
    edges = Counter()
    tris = 0
    for i in range(len(rows) - 1):
        a, b = rows[i], rows[i + 1]
        for c in range(PER - 1):
            v = [(i, c), (i, c + 1), (i + 1, c + 1), (i + 1, c)]
            for t in ((v[0], v[1], v[2]), (v[0], v[2], v[3])):
                for u, w in ((t[0], t[1]), (t[1], t[2]), (t[2], t[0])):
                    edges[tuple(sorted((u, w)))] += 1
                tris += 1
    frac = sum(1 for v in edges.values() if v == 2) / len(edges) if edges else 0.0
    return tris, frac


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
        nb = len(dl) // BLOCK
        print("=" * 110)
        print("%s: %d байт, блоков 480 байт: %d" % (os.path.basename(path)[:38], len(dl), nb))
        seq = "".join(kind(b * BLOCK, dl, lo, hi) for b in range(nb))
        for a in range(0, nb, 100):
            print("  %4d: %s" % (a, seq[a : a + 100]))
        rows = [b for b in range(nb) if seq[b] == "K"]
        consecutive = [r for r in rows if seq[r : r + 2] == "KK"]
        tris, frac = grid_quality(rows)
        print("  блоков K: %d, соседних пар KK: %d; решётка из K-строк: треугольников %d, доля рёбер 2-гран %.3f" % (
            len(rows), len(consecutive), tris, frac))
    return 0


if __name__ == "__main__":
    sys.exit(main())
