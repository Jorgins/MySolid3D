"""Поиск массивов вершин и индексов в потоке Contents/DisplayLists. Исследовательский инструмент.

    python -I dl_scan.py <файл.sldprt>
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def plausible(x):
    return x == x and abs(x) <= 1e5 and (x == 0 or abs(x) >= 1e-4)


def runs(mask):
    out, start = [], None
    for i, m in enumerate(mask):
        if m and start is None:
            start = i
        elif not m and start is not None:
            out.append((start, i))
            start = None
    if start is not None:
        out.append((start, len(mask)))
    return out


def main():
    dl = next(r["data"] for r in ssf.load(sys.argv[1]) if r["name"] == "Contents/DisplayLists" and r["data"] is not None)
    n = len(dl) // 4
    f = struct.unpack_from("<%df" % n, dl, 0)
    u = struct.unpack_from("<%dI" % n, dl, 0)
    print("DisplayLists: %d байт, %d слов по 4 байта" % (len(dl), n))
    print("\nучастки длиной от 64 слов, где слова читаются как разумные float32:")
    for a, b in runs([plausible(x) for x in f]):
        if b - a >= 64:
            xs = f[a:b]
            lo = min(xs)
            hi = max(xs)
            print("  %#08x..%#08x  %6d слов  мин %.5g  макс %.5g" % (a * 4, b * 4, b - a, lo, hi))
    print("\nучастки длиной от 256 слов, где слова читаются как маленькие целые (0..200000):")
    for a, b in runs([x <= 200000 for x in u]):
        if b - a >= 256:
            us = u[a:b]
            print("  %#08x..%#08x  %6d слов  мин %d  макс %d" % (a * 4, b * 4, b - a, min(us), max(us)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
