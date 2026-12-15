"""Из чего состоит Contents/DisplayLists: классификация каждого 4-байтного слова и поиск float64-координат.

Слово относится к одному из классов (по приоритету):
  ноль        — все байты 0
  f32-коорд.  — float32 конечный, в габаритах ±15%, |x| > 1e-6
  f32-норм.   — float32 конечный, 0.2 <= |x| <= 1.0 (компонента нормали или параметр)
  маленькое   — u32 от 1 до 200000 (счётчики, индексы)
  прочее

Затем ищутся участки троек float64 в габаритах (то же правило, что для float32).

    python -I dl_comp.py <файл.sldprt>...
"""
import math
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

CLASSES = ("ноль", "f32-коорд.", "f32-норм.", "маленькое", "прочее")


def classify(dl, lo, hi):
    n = len(dl) // 4
    out = []
    for (u,) in struct.iter_unpack("<I", dl[: n * 4]):
        x = struct.unpack("<f", struct.pack("<I", u))[0]
        if u == 0:
            out.append(0)
        elif x == x and abs(x) < 1e30 and lo <= x <= hi and abs(x) > 1e-6:
            out.append(1)
        elif x == x and 0.2 <= abs(x) <= 1.0:
            out.append(2)
        elif 1 <= u <= 200000:
            out.append(3)
        else:
            out.append(4)
    return out


def f64_runs(dl, lo, hi, shift):
    n = (len(dl) - shift) // 24
    runs, start = [], None
    for k in range(n + 1):
        ok = False
        if k < n:
            p = struct.unpack_from("<3d", dl, shift + 24 * k)
            ok = all(math.isfinite(v) and lo[i] * 1.15 - 1e-9 <= v <= hi[i] * 1.15 + 1e-9 for i, v in enumerate(p))
            ok = ok and max(abs(v) for v in p) > 1e-6
        if ok and start is None:
            start = k
        elif not ok and start is not None:
            if k - start >= 16:
                runs.append((shift + 24 * start, k - start))
            start = None
    return runs


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-40s нет DisplayLists" % os.path.basename(path)[:40])
            continue
        box = struct.unpack_from("<6d", dl, 0x18)
        span = max(max(box[0], box[3]) - min(box[0], box[3]), max(box[1], box[4]) - min(box[1], box[4]),
                   max(box[2], box[5]) - min(box[2], box[5]))
        lo, hi = min(min(box[0], box[3]), min(box[1], box[4]), min(box[2], box[5])) * 1.15 - 1e-9, span * 1.15 + 1e-9
        cls = classify(dl, lo, hi)
        counts = [cls.count(i) for i in range(len(CLASSES))]
        total = len(cls)
        d64 = []
        for shift in range(0, 24, 4):
            d64 += f64_runs(dl, [lo] * 3, [hi] * 3, shift)
        best64 = max(d64, key=lambda r: r[1]) if d64 else None
        print("%-40s %7d байт | %s | f64-троек: %d участков, лучший %s" % (
            os.path.basename(path)[:40], len(dl),
            "  ".join("%s %3d%%" % (CLASSES[i], 100 * counts[i] // total) for i in range(len(CLASSES))),
            len(d64), ("%#x: %d троек" % best64) if best64 else "-"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
