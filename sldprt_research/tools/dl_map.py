"""Карта Contents/DisplayLists по 12-байтовым тройкам: где координаты, нормали, нули, индексы.

Каждая тройка помечается символом:
  K — координаты (в габаритах из заголовка, не нулевые)
  N — нормаль (единичная)
  Z — три нуля
  I — похоже на индекс (u32-слова маленькие, < 100000, хотя бы одно ненулевое)
  . — прочее
Печатается карта с шагом 100 символов в строке, под ней — смещения.

    python -I dl_map.py <файл.sldprt>
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def main():
    path = sys.argv[1]
    recs = ssf.load(path)
    dl = next(r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None)
    box = struct.unpack_from("<6d", dl, 0x18)
    lo = [min(box[0], box[3]) * 1.15 - 1e-9, min(box[1], box[4]) * 1.15 - 1e-9, min(box[2], box[5]) * 1.15 - 1e-9]
    hi = [max(box[0], box[3]) * 1.15 + 1e-9, max(box[1], box[4]) * 1.15 + 1e-9, max(box[2], box[5]) * 1.15 + 1e-9]
    n = len(dl) // 12
    marks = []
    for k in range(n):
        p = struct.unpack_from("<3f", dl, 12 * k)
        u = struct.unpack_from("<3I", dl, 12 * k)
        if p == (0.0, 0.0, 0.0):
            marks.append("Z")
        elif all(lo[i] <= v <= hi[i] for i, v in enumerate(p)) and max(abs(v) for v in p) > 1e-9:
            marks.append("K")
        else:
            r = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]) ** 0.5
            if 0.85 <= r <= 1.15:
                marks.append("N")
            elif all(v < 100000 for v in u) and any(v > 0 for v in u):
                marks.append("I")
            else:
                marks.append(".")
    s = "".join(marks)
    print("%s: %d троек, габариты %s" % (os.path.basename(path), n, " ".join("%.4g" % v for v in box)))
    print("карта (K коорд, N нормаль, Z ноль, I индекс, . прочее):")
    for a in range(0, n, 100):
        print("  %5d %s" % (a, s[a : a + 100]))
    return 0


if __name__ == "__main__":
    sys.exit(main())
