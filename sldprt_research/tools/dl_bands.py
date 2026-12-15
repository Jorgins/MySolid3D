"""Проба записи длиной 480 байт (40 троек float32) в Contents/DisplayLists.

Для каждого такого блока (все сдвиги 0..11) считаем, сколько троек — координаты (в габаритах
из заголовка), сколько — нормали (единичные), сколько прочих. Если в блоке стабильно
N координат + M нормалей — раскладка найдена.

    python -I dl_bands.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

BLOCK = 480


def classify(p, lo, hi):
    x, y, z = p
    if not all(v == v and abs(v) < 1e6 for v in p):
        return "битый"
    if max(abs(x), abs(y), abs(z)) <= 1e-9:
        return "ноль"
    if all(lo[i] <= v <= hi[i] for i, v in enumerate(p)):
        return "коорд"
    n = (x * x + y * y + z * z) ** 0.5
    if 0.85 <= n <= 1.15:
        return "нормаль"
    return "прочее"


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
        print("=" * 110)
        print("%s: %d байт" % (os.path.basename(path)[:38], len(dl)))
        for shift in range(12):
            nb = (len(dl) - shift) // BLOCK
            if nb < 4:
                continue
            pats = Counter()
            for b in range(nb):
                base = shift + BLOCK * b
                c = Counter()
                for k in range(40):
                    c[classify(struct.unpack_from("<3f", dl, base + 12 * k), lo, hi)] += 1
                pats[(c["коорд"], c["нормаль"], c["ноль"], c["прочее"])] += 1
            top = pats.most_common(5)
            distinct = len(pats)
            print("  сдвиг %2d: блоков %4d, различных раскладок %d, частые (коорд, нормаль, ноль, прочее): %s" % (
                shift, nb, distinct, top))
    return 0


if __name__ == "__main__":
    sys.exit(main())
