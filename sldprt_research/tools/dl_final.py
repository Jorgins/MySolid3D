"""Финальная проба: сборка сетки из Contents/DisplayLists как «вершины + нормали + индексы».

Габариты из заголовка НЕ используются (они не являются габаритами модели). Массивы находятся
по виду данных: вершины — конечные float32 разумной величины, не единичные; нормали — единичные
троки; индексы — u32 < числа вершин. Качество — доля рёбер, входящих ровно в два треугольника.

    python -I dl_final.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

MAXV = 1000.0


def finite_sane(p):
    return all(v == v and abs(v) <= MAXV for v in p) and max(abs(v) for v in p) > 1e-9


def is_normal(p):
    r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]) ** 0.5
    return 0.85 <= r <= 1.15


def runs(dl, pred, min_len=8):
    n = len(dl) // 12
    out, start = [], None
    for k in range(n + 1):
        ok = k < n and pred(struct.unpack_from("<3f", dl, 12 * k))
        if ok and start is None:
            start = k
        elif not ok and start is not None:
            if k - start >= min_len:
                out.append((start, k))
            start = None
    return out


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-38s нет DisplayLists" % os.path.basename(path)[:38])
            continue
        print("=" * 110)
        print("%s: %d байт" % (os.path.basename(path)[:38], len(dl)))
        vruns = runs(dl, lambda p: finite_sane(p) and not is_normal(p))
        nruns = runs(dl, is_normal)
        vruns.sort(key=lambda r: r[1] - r[0], reverse=True)
        nruns.sort(key=lambda r: r[1] - r[0], reverse=True)
        print("  участки вершин (топ-5): %s" % [(a, b, b - a) for a, b in vruns[:5]])
        print("  участки нормалей (топ-5): %s" % [(a, b, b - a) for a, b in nruns[:5]])
        if not vruns:
            continue
        va, vb = vruns[0]
        verts = [struct.unpack_from("<3f", dl, 12 * k) for k in range(va, vb)]
        nv = len(verts)
        na, nb = nruns[0] if nruns else (0, 0)
        print("  вершин %d (с %#x), нормалей %d (с %#x)" % (nv, va * 12, nb - na, na * 12))
        # индексы: участки u32 со значениями < nv
        n = len(dl) // 4
        vals = struct.unpack_from("<%dI" % n, dl, 0)
        best = None
        for shift in range(4):
            run, start = [], None
            for k in range(n + 1):
                ok = k < n and vals[k] < nv
                if ok:
                    if start is None:
                        start = k
                    run.append(vals[k])
                else:
                    if start is not None and len(run) >= 12:
                        if best is None or len(run) > len(best[2]):
                            best = (start * 4 + shift, shift, list(run))
                    start = None
                    run = []
        if best is None:
            print("  индексов < числа вершин не найдено")
            continue
        off, shift, idx = best
        tris = [tuple(idx[i : i + 3]) for i in range(0, len(idx) - 2, 3)]
        tris = [t for t in tris if t[0] != t[1] and t[1] != t[2] and t[0] != t[2]]
        edges = Counter()
        for a, b, c in tris:
            for u, w in ((a, b), (b, c), (c, a)):
                edges[tuple(sorted((u, w)))] += 1
        frac = sum(1 for v in edges.values() if v == 2) / len(edges) if edges else 0.0
        hist = Counter(edges.values())
        xs = [p[0] for p in verts]
        ys = [p[1] for p in verts]
        zs = [p[2] for p in verts]
        print("  индексы: %d слов с %#x, треугольников %d, рёбер %d, доля рёбер 2-гран %.3f  %s" % (
            len(idx), off, len(tris), len(edges), frac, dict(sorted(hist.items()))))
        print("  габариты вершин: (%.5g..%.5g, %.5g..%.5g, %.5g..%.5g)" % (
            min(xs), max(xs), min(ys), max(ys), min(zs), max(zs)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
