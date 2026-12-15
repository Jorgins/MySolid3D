"""Разбор структуры Contents/DisplayLists: массив вершин, что идёт за ним, шаг записей.

    python -I dl_struct.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

EPS = 1e-6


def unit(x, y, z):
    n = (x * x + y * y + z * z) ** 0.5
    return 0.85 <= n <= 1.15


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next(r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None)
        box = struct.unpack_from("<6d", dl, 0x18)
        lo = [min(box[0], box[3]) * 1.15 - 1e-9, min(box[1], box[4]) * 1.15 - 1e-9, min(box[2], box[5]) * 1.15 - 1e-9]
        hi = [max(box[0], box[3]) * 1.15 + 1e-9, max(box[1], box[4]) * 1.15 + 1e-9, max(box[2], box[5]) * 1.15 + 1e-9]
        print("=" * 110)
        print("%s: %d байт, габариты %s" % (os.path.basename(path), len(dl), " ".join("%.4g" % v for v in box)))

        # 1. Шаг 24 байта (вершина + нормаль): где такие записи идут подряд
        print("шаг 24 байта, сдвиг 0..23: число записей «вершина в габаритах + нормаль единичная»")
        for shift in range(24):
            n = (len(dl) - shift) // 24
            ok = []
            for k in range(n):
                x, y, z, nx, ny, nz = struct.unpack_from("<6f", dl, shift + 24 * k)
                pos = all(lo[i] <= v <= hi[i] for i, v in enumerate((x, y, z))) and max(abs(x), abs(y), abs(z)) > EPS
                nor = unit(nx, ny, nz)
                ok.append(pos and nor)
            total = sum(ok)
            if total:
                longest = cur = 0
                for v in ok:
                    cur = cur + 1 if v else 0
                    longest = max(longest, cur)
                print("  сдвиг %2d: записей %5d, самая длинная серия %5d" % (shift, total, longest))

        # 2. Самый длинный чистый массив вершин (тройки подряд, только координаты)
        best = (0, None, 0)
        for shift in range(12):
            n = (len(dl) - shift) // 12
            run = start = 0
            for k in range(n + 1):
                ok = False
                if k < n:
                    x, y, z = struct.unpack_from("<3f", dl, shift + 12 * k)
                    ok = all(lo[i] <= v <= hi[i] for i, v in enumerate((x, y, z))) and max(abs(x), abs(y), abs(z)) > EPS
                if ok:
                    if not run:
                        start = k
                    run += 1
                else:
                    if run > best[0]:
                        best = (run, shift + 12 * start, shift)
                    run = 0
        cnt, off, shift = best
        print("массив вершин: %d троек с %#x (сдвиг %s)" % (cnt, off or 0, shift))
        if off is None:
            continue
        end = off + 12 * cnt
        print("  64 байта до начала:")
        for j in range(max(0, off - 64), off, 16):
            print("    %06x: %-48s |%s|" % (j, dl[j : j + 16].hex(" "), ssf.text(dl[j : j + 16])))
        print("  128 байт после конца (u16 | u32 | f32):")
        for j in range(end, min(len(dl), end + 128), 16):
            u16s = struct.unpack_from("<8H", dl, j)
            u32s = struct.unpack_from("<4I", dl, j)
            f32s = struct.unpack_from("<4f", dl, j)
            print("    %06x: %-48s u16=%s u32=%s f32=%s" % (
                j, dl[j : j + 16].hex(" "),
                " ".join("%6d" % v for v in u16s), " ".join("%9d" % v for v in u32s),
                " ".join(("%.4g" % v) if abs(v) < 1e6 else "-" for v in f32s)))

        # 3. За массивом вершин — нормали? (единичные тройки) и индексы (u16/u32 < 4*cnt)
        n_norm = 0
        j = end
        while j + 12 <= len(dl):
            x, y, z = struct.unpack_from("<3f", dl, j)
            if unit(x, y, z):
                n_norm += 1
                j += 12
            else:
                break
        print("  подряд единичных троек float32 после вершин: %d (со смещения %d и %d)" % (n_norm, end, end + 4))
        for j2 in (end, end + 12 * n_norm, end + 4, end + 12 * n_norm + 4):
            if j2 + 32 > len(dl):
                continue
            u16s = struct.unpack_from("<8H", dl, j2)
            u32s = struct.unpack_from("<4I", dl, j2)
            print("    с %#x: u16=%s  u32=%s" % (j2, " ".join("%6d" % v for v in u16s), " ".join("%9d" % v for v in u32s)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
