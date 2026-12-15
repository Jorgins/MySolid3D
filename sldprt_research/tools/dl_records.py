"""Проверка раскладки записи тесселяции в Contents/DisplayLists.

Раскладка по дампу ящика (f32, смещения проверены):

    <u32 флаг=2><u32 count><count * 12 байт: тройки float32><8 байт хвост>
    хвост: u32 (число треугольников?), u32 (100 — материал/флаг?)

За записью координат идёт такая же запись нормалей (тройки единичные). Хвост = счётчик
треугольников записи: например, 8 вершин + хвост 12 — сетка 4x2 (12 треугольников).

    python -I dl_records.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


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


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        data = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if data is None:
            print("%-32s нет DisplayLists" % os.path.basename(path)[:32])
            continue
        print("=" * 100)
        print("%s: %d байт" % (os.path.basename(path)[:32], len(data)))
        # Ищем записи по схеме: count словo, данные, хвост 8 байт, и рядом запись нормалей.
        found = 0
        at = 0
        while at + 4 <= len(data):
            count = struct.unpack_from("<I", data, at)[0]
            end = at + 4 + count * 12
            if 3 <= count <= 4096 and end + 8 <= len(data):
                pts = [triple_at(data, at + 4 + i * 12) for i in range(count)]
                if all(is_coord(p) for p in pts):
                    tail = struct.unpack_from("<2I", data, end)
                    n_at = end + 8 + 4  # хвост (8 байт) + флаг следующей записи (4 байта)
                    n_tail = ""
                    if n_at + 4 <= len(data):
                        n_count = struct.unpack_from("<I", data, n_at)[0]
                        if n_count == count and n_at + 4 + n_count * 12 <= len(data):
                            norms = [triple_at(data, n_at + 4 + i * 12) for i in range(n_count)]
                            if all(is_normal(p) for p in norms):
                                n_tail = " + нормали"
                            else:
                                n_tail = " (счётчик совпал, но не нормали)"
                        else:
                            n_tail = " (нормалей нет: count=%d)" % n_count
                    print("  запись @%#08x: %4d вершин, хвост (%d, %d)%s" % (at, count, tail[0], tail[1], n_tail))
                    found += 1
                    at = end + 8
                    continue
            at += 1
        print("  всего записей:", found)
    return 0


if __name__ == "__main__":
    sys.exit(main())
