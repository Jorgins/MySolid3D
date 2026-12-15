"""Проверка связности тесселяции по согласию нормалей треугольников с нормалями вершин.

Раскладка записи (по дампу ящика, f32):

    <u32 тип=2><u32 count><count троек float32: координаты>
    <8 байт перемычки>
    <u32 тип=2><u32 count><count троек float32: нормали>

Координаты записаны в порядке полосы/решётки — связность не задана явно, поэтому
перебираются решётки, полоса и веер, а лучшая берётся по согласию нормалей
(нормаль треугольника должна смотреть в ту же сторону, что и записанные нормали вершин).

    python -I dl_normcheck.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402

TRAILER = 8


def triple_at(d, at):
    return struct.unpack_from("<3f", d, at)


def is_coord(p):
    if not all(v == v and abs(v) <= 1e4 for v in p) or p == (0.0, 0.0, 0.0):
        return False
    r = sum(v * v for v in p) ** 0.5
    return not (0.85 <= r <= 1.15)


def is_normal(p):
    r = sum(v * v for v in p) ** 0.5
    return 0.85 <= r <= 1.15


def pairs(data):
    """Все пары (координаты, нормали) из потока."""
    out, at = [], 0
    while at + 8 <= len(data):
        tag, count = struct.unpack_from("<2I", data, at)
        end = at + 8 + count * 12
        if tag == 2 and 3 <= count <= 65536 and end + TRAILER <= len(data):
            verts = [triple_at(data, at + 8 + i * 12) for i in range(count)]
            if all(is_coord(p) for p in verts):
                n_at = end + TRAILER
                if n_at + 8 <= len(data):
                    n_tag, n_count = struct.unpack_from("<2I", data, n_at)
                    n_end = n_at + 8 + n_count * 12
                    if n_tag == 2 and n_count == count and n_end <= len(data):
                        norms = [triple_at(data, n_at + 8 + i * 12) for i in range(n_count)]
                        if all(is_normal(p) for p in norms):
                            out.append((at, verts, norms, n_end))
                            at = n_end
                            continue
                out.append((at, verts, None, end))
                at = end
                continue
        at += 1
    return out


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
    out.append(("полоса", [(k, k + 1, k + 2) if k % 2 == 0 else (k + 1, k, k + 2) for k in range(count - 2)]))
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
    print("%-32s %6s %6s %8s  %s" % ("файл", "пар", "с норм", "лучшее", "лучшие варианты"))
    ok_files = 0
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        data = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if data is None:
            print("%-32s нет DisplayLists" % os.path.basename(path)[:32])
            continue
        ps = pairs(data)
        n_with = sum(1 for _, _, norms, _ in ps if norms)
        best_all = 0.0
        shown = []
        for at, verts, norms, _ in ps:
            if norms is None:
                continue
            best = (0.0, "-", 0)
            for name, tris in candidates(len(verts)):
                ag = agreement(verts, norms, tris)
                if ag > best[0]:
                    best = (ag, name, len(tris))
            best_all = max(best_all, best[0])
            if len(shown) < 3:
                shown.append("%dв:%s=%.2f" % (len(verts), best[1], best[0]))
        flag = "ОК" if best_all >= 0.95 else ("?" if best_all >= 0.85 else "нет")
        print("%-32s %6d %6d %8.2f  %s | %s" % (os.path.basename(path)[:32], len(ps), n_with, best_all, flag, " ".join(shown)))
        if best_all >= 0.95:
            ok_files += 1
    print()
    print("файлов с согласием >= 0.95: %d из %d" % (ok_files, len(sys.argv) - 1))
    return 0


if __name__ == "__main__":
    sys.exit(main())
