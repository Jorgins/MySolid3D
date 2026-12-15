"""Проверка связности тесселяции по записанным нормалям вершин.

Запись в Contents/DisplayLists (по дампу ящика и сферы):

    u32 тип=2, u32 count, count троек float32 (координаты)
    u32, u32  (перемычка 8 байт)
    u32 тип=2, u32 count, count троек float32 (нормали, единичные)

Для записи координат ищется запись нормалей через 8 байт после данных. Связность не задана,
поэтому перебираются решётки/полоса/веер, и лучшая берётся по согласию нормалей треугольников
с записанными нормалями вершин. Случайная связность даёт ~0.5, верная — около 1.

    python -I dl_connect.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

GAP = 8


def triple_at(d, at):
    return struct.unpack_from("<3f", d, at)


def is_coord(p):
    return all(v == v and abs(v) <= 1e4 for v in p) and max(abs(v) for v in p) > 1e-9 and not (0.85 <= sum(v * v for v in p) ** 0.5 <= 1.15)


def is_normal(p):
    r = sum(v * v for v in p) ** 0.5
    return 0.85 <= r <= 1.15


def coord_records(data):
    """Записи «u32 count + count троек координат»."""
    out, at = [], 0
    while at + 4 <= len(data):
        count = struct.unpack_from("<I", data, at)[0]
        end = at + 4 + count * 12
        if 3 <= count <= 65536 and end <= len(data):
            pts = [triple_at(data, at + 4 + i * 12) for i in range(count)]
            if all(is_coord(p) for p in pts):
                out.append((at, count, pts))
                at = end
                continue
        at += 1
    return out


def normals_for(data, at, count):
    n_at = at + 4 + count * 12 + GAP
    if n_at + 4 > len(data):
        return None
    n = struct.unpack_from("<I", data, n_at)[0]
    if n != count or n_at + 4 + n * 12 > len(data):
        return None
    pts = [triple_at(data, n_at + 4 + i * 12) for i in range(n)]
    return pts if all(is_normal(p) for p in pts) else None


def candidates(count):
    out = []
    for w in range(2, min(65, count)):
        if count % w:
            continue
        rows = count // w
        if rows < 2:
            continue
        tris = []
        for r in range(rows - 1):
            for c in range(w):
                c2 = (c + 1) % w if w >= 3 else c + 1
                if w < 3 and c + 1 >= w:
                    continue
                a, b = r * w + c, r * w + c2
                cc, d = (r + 1) * w + c2, (r + 1) * w + c
                tris += [(a, b, cc), (a, cc, d)]
        if tris:
            out.append(("решётка %dx%d" % (rows, w), tris))
    strip = [(k, k + 1, k + 2) if k % 2 == 0 else (k + 1, k, k + 2) for k in range(count - 2)]
    out.append(("полоса", strip))
    out.append(("веер", [(0, k, k + 1) for k in range(1, count - 1)]))
    return out


def agreement(verts, norms, tris):
    ok = tot = 0
    for a, b, c in tris:
        pa, pb, pc = verts[a], verts[b], verts[c]
        ux, uy, uz = pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]
        vx, vy, vz = pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]
        nx, ny, nz = uy * vz - uz * vy, uz * vx - ux * vz, ux * vy - uy * vx
        if nx * nx + ny * ny + nz * nz < 1e-24:
            continue
        for i in (a, b, c):
            n = norms[i]
            tot += 1
            if nx * n[0] + ny * n[1] + nz * n[2] > 0:
                ok += 1
    return ok / tot if tot else 0.0


def main():
    print("%-32s %6s %6s %8s  %s" % ("файл", "записей", "с норм", "лучшее", "записи с вершинами и нормалями"))
    good = 0
    for path in sorted(sys.argv[1:]):
        recs = ssf.load(path)
        data = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if data is None:
            print("%-32s нет DisplayLists" % os.path.basename(path)[:32])
            continue
        coords = coord_records(data)
        best_overall = 0.0
        n_with = 0
        info = []
        for at, count, verts in coords:
            norms = normals_for(data, at, count)
            if norms is None:
                continue
            n_with += 1
            best = (0.0, "-", 0)
            for name, tris in candidates(count):
                ag = agreement(verts, norms, tris)
                if ag > best[0]:
                    best = (ag, name, len(tris))
            best_overall = max(best_overall, best[0])
            if len(info) < 4:
                info.append("%d верт: %s = %.2f (%d тр)" % (count, best[1], best[0], best[2]))
        flag = "ОК" if best_overall >= 0.95 else ("?" if best_overall >= 0.85 else "нет")
        print("%-32s %6d %6d %8.2f  %s | %s" % (
            os.path.basename(path)[:32], len(coords), n_with, best_overall, flag,
            "; ".join(info)))
        if best_overall >= 0.95:
            good += 1
    print()
    print("файлов с согласием >= 0.95: %d из %d" % (good, len(sys.argv) - 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
