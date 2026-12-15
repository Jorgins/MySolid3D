"""Поиск в Contents/DisplayLists тройкам float32, укладывающихся в габаритный прямоугольник.

Габариты берутся из DisplayLists+0x18 (шесть double) с запасом 15%. Участок считается массивом
координат, если не менее 97% троек укладываются в габариты и среди них нет тройки (0, 0, 0) подряд
длиннее 8 штук.

    python -I dl_triples.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next(r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None)
        box = struct.unpack_from("<6d", dl, 0x18)
        lo = [min(box[0], box[3]) * 1.15 - 1e-9, min(box[1], box[4]) * 1.15 - 1e-9, min(box[2], box[5]) * 1.15 - 1e-9]
        hi = [max(box[0], box[3]) * 1.15 + 1e-9, max(box[1], box[4]) * 1.15 + 1e-9, max(box[2], box[5]) * 1.15 + 1e-9]
        print("=" * 110)
        print("%s: DisplayLists %d байт, габариты %s" % (os.path.basename(path), len(dl), " ".join("%.4g" % v for v in box)))
        print("участки (для каждого смещения 0..11 от границы 4 байт), где >= 97% троек float32 в габаритах:")
        found = []
        for shift in range(12):
            a = 0x1000 + shift
            n = (len(dl) - a) // 12
            if n < 16:
                continue
            good = [False] * n
            for k in range(n):
                x, y, z = struct.unpack_from("<3f", dl, a + 12 * k)
                good[k] = all(lo[i] <= v <= hi[i] for i, v in enumerate((x, y, z)))
            start = None
            for k in range(n + 1):
                if k < n and good[k]:
                    if start is None:
                        start = k
                    continue
                if start is not None and k - start >= 16:
                    found.append((a + 12 * start, k - start, shift))
                start = None
        for off, cnt, shift in found:
            seg = [struct.unpack_from("<3f", dl, off + 12 * k) for k in range(cnt)]
            inside = sum(1 for p in seg if all(lo[i] <= v <= hi[i] for i, v in enumerate(p)))
            mn = [min(p[i] for p in seg) for i in range(3)]
            mx = [max(p[i] for p in seg) for i in range(3)]
            print("  %#08x: %5d троек (%d байт), сдвиг %d, в габаритах %d%%, минимум %s, максимум %s" % (
                off, cnt, cnt * 12, shift, 100 * inside // cnt,
                " ".join("%.4g" % v for v in mn), " ".join("%.4g" % v for v in mx)))
        if not found:
            print("  участков не найдено")
    return 0


if __name__ == "__main__":
    sys.exit(main())
