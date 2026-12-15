"""Решающая проба: собираются ли массивы вершин Contents/DisplayLists в замкнутые сетки.

Для каждого длинного участка координат перебирается ширина ряда 2..48: участок трактуется как
rows x width вершин, треугольники — по квадратам решётки, с замыканием последнего столбца
к первому (тело вращения). Качество — доля рёбер с двумя гранями; 1.0 = замкнутая сетка.

    python -I dl_grid.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

MAXV = 1000.0


def sane(p):
    return all(v == v and abs(v) <= MAXV for v in p) and max(abs(v) for v in p) > 1e-9


def unit(p):
    r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]) ** 0.5
    return 0.85 <= r <= 1.15


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-38s нет DisplayLists" % os.path.basename(path)[:38])
            continue
        n = len(dl) // 12
        trips = [struct.unpack_from("<3f", dl, 12 * k) for k in range(n)]
        # участки вершин: конечные, не единичные, не нули
        runs, start = [], None
        for k in range(n + 1):
            ok = k < n and sane(trips[k]) and not unit(trips[k])
            if ok and start is None:
                start = k
            elif not ok and start is not None:
                if k - start >= 24:
                    runs.append((start, k))
                start = None
        print("=" * 110)
        print("%s: участков вершин %d: %s" % (os.path.basename(path)[:38], len(runs),
              [(a, b, b - a) for a, b in runs[:6]]))
        for a, b in runs[:6]:
            verts = trips[a:b]
            nv = b - a
            best = None
            for width in range(2, min(49, nv)):
                if nv % width:
                    continue
                rows = nv // width
                if rows < 2:
                    continue
                edges = Counter()
                wrap = width if width >= 3 else width
                for r in range(rows - 1):
                    for c in range(width):
                        c2 = (c + 1) % width if width >= 3 else c + 1
                        if width < 3 and c + 1 >= width:
                            continue
                        v = [(r, c), (r, c2), (r + 1, c2), (r + 1, c)]
                        for t in ((v[0], v[1], v[2]), (v[0], v[2], v[3])):
                            for u, w in ((t[0], t[1]), (t[1], t[2]), (t[2], t[0])):
                                edges[tuple(sorted((u, w)))] += 1
                frac = sum(1 for v in edges.values() if v == 2) / len(edges) if edges else 0.0
                if best is None or frac > best[0]:
                    best = (frac, width, rows, len(edges))
            if best:
                frac, width, rows, ne = best
                tag = "ОТЛИЧНО" if frac >= 0.95 else ("похоже" if frac >= 0.80 else "нет")
                print("  %#08x: %4d вершин -> лучший вариант %2d x %2d (ширина x строки), рёбер %4d, доля 2-гран %.3f  %s" % (
                    a * 12, nv, width, rows, ne, frac, tag))
    return 0


if __name__ == "__main__":
    sys.exit(main())
