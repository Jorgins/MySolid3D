"""Раскладка записи uoTempFaceTessData_c: заголовок, массивы и связность.

Гипотеза (по дампу ящика): в заголовке записи есть число вершин и число треугольников,
далее идут массивы «u32 тег=2, u32 счётчик, счётчик троек float32» (координаты, затем нормали).
Связность восстанавливается решёткой rows x cols с числом треугольников, равным заголовочному.

    python -I dl_header.py <файл.sldprt>...
"""
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

MARKER = b"\xff\xff\x01\x00"


def t3(d, at):
    return struct.unpack_from("<3f", d, at)


def is_coord(p):
    if not all(v == v and abs(v) <= 1e4 for v in p) or p == (0.0, 0.0, 0.0):
        return False
    return not (0.85 <= sum(v * v for v in p) ** 0.5 <= 1.15)


def is_normal(p):
    return 0.85 <= sum(v * v for v in p) ** 0.5 <= 1.15


def arrays_after(data, start):
    """Массивы «тег 2, счётчик, тройки» после start: список (at, count, kind, points)."""
    out = []
    p = start
    while p + 8 <= len(data):
        tag, count = struct.unpack_from("<2I", data, p)
        end = p + 8 + count * 12
        if tag != 2 or not (3 <= count <= 65536) or end > len(data):
            break
        pts = [t3(data, p + 8 + i * 12) for i in range(count)]
        if all(is_coord(x) for x in pts):
            out.append((p, count, "коорд", pts))
        elif all(is_normal(x) for x in pts):
            out.append((p, count, "норм", pts))
        else:
            break
        p = end
    return out


def grids(n, tri_want):
    """Решётки rows x w с числом треугольников tri_want (без замыкания и с ним)."""
    out = []
    for w in range(2, min(65, n)):
        if n % w:
            continue
        rows = n // w
        if rows < 2:
            continue
        open_t = (rows - 1) * (w - 1) * 2
        wrap_t = (rows - 1) * w * 2
        if open_t == tri_want:
            out.append(("откр. %dx%d" % (rows, w), rows, w, False))
        if wrap_t == tri_want:
            out.append(("замкн. %dx%d" % (rows, w), rows, w, True))
    if n - 2 == tri_want:
        out.append(("полоса", 1, n, False))
    return out


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        data = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if data is None:
            print("%-30s нет DisplayLists" % os.path.basename(path)[:30])
            continue
        print("=" * 100)
        print(os.path.basename(path))
        for m in re.finditer(MARKER, data):
            ln = struct.unpack_from("<H", data, m.end())[0]
            cname = data[m.end() + 2 : m.end() + 2 + ln]
            if cname != b"uoTempFaceTessData_c":
                continue
            body = m.end() + 2 + ln
            head = struct.unpack_from("<16I", data, body)
            arrs = arrays_after(data, body)
            if not arrs:
                print("  @%#x: массивов не найдено, заголовок %s" % (m.start(), head[:10]))
                continue
            nv = arrs[0][1]
            cands = []
            for tri in set(head):
                if 1 <= tri <= 200000:
                    for name, rows, w, wrap in grids(nv, tri):
                        cands.append((tri, name, rows, w, wrap))
            # где в заголовке стоит число треугольников?
            pos = [i for i, v in enumerate(head[:12]) if cands and v == cands[0][0]]
            print("  @%#x: вершин %d, массивы %s" % (
                m.start(), nv, [(a[1], a[2]) for a in arrs]))
            print("     заголовок[:12]: %s" % (head[:12],))
            if cands:
                print("     связность: %s  (позиция числа треугольников в заголовке: %s)" % (
                    ["%s=%d тр" % (c[1], c[0]) for c in cands[:4]], pos))
            else:
                print("     связность: не найдена (нет решётки/полосы с таким числом треугольников)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
