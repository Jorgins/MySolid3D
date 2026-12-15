"""Поиск массивов вершин в Contents/DisplayLists.

Тройка считается координатой, если все три float32 конечны и попадают в габаритный прямоугольник
(DisplayLists+0x18, шесть double) с запасом 15%, и хотя бы одна компонента по модулю больше 1e-6
(сплошные нули и околонулевой мусор не считаются). Участок от 24 троек подряд считается массивом
координат. Для каждого файла печатается лучший участок: самый длинный среди найденных со сдвигом,
кратным 4 (координаты в потоке выровнены).

    python -I dl_vertices.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

MIN_RUN = 24
EPS = 1e-6


def find_runs(dl, lo, hi, shift):
    n = (len(dl) - shift) // 12
    if n < MIN_RUN:
        return []
    coords = struct.unpack_from("<%df" % (3 * n), dl, shift)
    runs, start = [], None
    for k in range(n + 1):
        ok = False
        if k < n:
            x, y, z = coords[3 * k : 3 * k + 3]
            ok = all(lo[i] <= v <= hi[i] for i, v in enumerate((x, y, z))) and max(abs(x), abs(y), abs(z)) > EPS
        if ok and start is None:
            start = k
        elif not ok and start is not None:
            if k - start >= MIN_RUN:
                runs.append((shift + 12 * start, k - start))
            start = None
    return runs


def describe(dl, off, cnt, lo, hi):
    pts = [struct.unpack_from("<3f", dl, off + 12 * k) for k in range(cnt)]
    inside = sum(1 for p in pts if all(lo[i] <= v <= hi[i] for i, v in enumerate(p)))
    uniq = len(set(pts))
    mn = [min(p[i] for p in pts) for i in range(3)]
    mx = [max(p[i] for p in pts) for i in range(3)]
    return inside, uniq, mn, mx


def main():
    print("лучший участок файла: самый длинный среди участков со сдвигом, кратным 4, после 0x800")
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-40s нет DisplayLists" % os.path.basename(path)[:40])
            continue
        box = struct.unpack_from("<6d", dl, 0x18)
        lo = [min(box[0], box[3]) * 1.15 - 1e-9, min(box[1], box[4]) * 1.15 - 1e-9, min(box[2], box[5]) * 1.15 - 1e-9]
        hi = [max(box[0], box[3]) * 1.15 + 1e-9, max(box[1], box[4]) * 1.15 + 1e-9, max(box[2], box[5]) * 1.15 + 1e-9]
        found = []
        for shift in range(0x800, 0x800 + 12, 4):
            for off, cnt in find_runs(dl, lo, hi, shift):
                found.append((cnt, off))
        found.sort(reverse=True)
        name = os.path.basename(path)
        if not found:
            print("%-40s %7d байт  участков нет; габариты %s" % (name[:40], len(dl), " ".join("%.4g" % v for v in box)))
            continue
        cnt, off = found[0]
        inside, uniq, mn, mx = describe(dl, off, cnt, lo, hi)
        print("%-40s %7d байт  @%#07x %5d троек  сдвиг%%4=%d  в габаритах %3d%%  различных %5d  мин (%s)  макс (%s)" % (
            name[:40], len(dl), off, cnt, off % 4, 100 * inside // cnt, uniq,
            " ".join("%.4g" % v for v in mn), " ".join("%.4g" % v for v in mx)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
