"""Побайтовый дамп тела записи uoTempFaceTessData_c: от заголовка до массивов координат.

Цель — увидеть, что лежит между 16-u32 заголовком и первым массивом «тег 2, счётчик, тройки»:
у сферы там паттерн «3, 5, 3, 7, 3, 9…» (похоже на явные strip-команды), у ящика «8, 12».

    python -I dl_dump.py <файл.sldprt> [имя-класса]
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


def is_normal(p):
    return 0.85 <= sum(v * v for v in p) ** 0.5 <= 1.15


def is_coord(p):
    return all(v == v and abs(v) <= 1e4 for v in p) and not is_coord_zero(p) and not is_normal(p)


def is_coord_zero(p):
    return p == (0.0, 0.0, 0.0)


def array_at(d, at):
    """Если по смещению at начинается «тег 2, счётчик n, n троек координат» — вернуть (n, конец)."""
    if at + 8 > len(d):
        return None
    tag, n = struct.unpack_from("<2I", d, at)
    end = at + 8 + n * 12
    if tag != 2 or not (3 <= n <= 200000) or end > len(d):
        return None
    return (n, end) if all(is_coord(t3(d, at + 8 + i * 12)) for i in range(n)) else None


def main():
    cname_want = sys.argv[2].encode() if len(sys.argv) > 2 else b"uoTempFaceTessData_c"
    for path in sys.argv[1:2]:
        recs = ssf.load(path)
        data = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if data is None:
            print("нет DisplayLists")
            return 1
        print("=" * 110)
        print(os.path.basename(path))
        shown = 0
        for m in re.finditer(MARKER, data):
            ln = struct.unpack_from("<H", data, m.end())[0]
            cname = data[m.end() + 2 : m.end() + 2 + ln]
            if cname != cname_want or shown >= 4:
                continue
            shown += 1
            body = m.end() + 2 + ln
            print("-" * 110)
            print("запись @%#x, тело @%#x, первые 16 u32: %s" % (
                m.start(), body, struct.unpack_from("<16I", data, body)[:12]))
            # первый массив координат где-то после тела; ищем в пределах 4 КБ
            arr = None
            for p in range(body, min(body + 4096, len(data) - 8)):
                a = array_at(data, p)
                if a:
                    arr = (p, a[0], a[1])
                    break
            if arr is None:
                print("  массив не найден в 4 КБ после тела")
                continue
            print("  первый массив координат @%#x (смещение от тела %#x): %d вершин" % (
                arr[0], arr[0] - body, arr[1]))
            # дамп от тела до массива + 64 байта массива
            stop = min(arr[0] + 72, len(data))
            row = []
            for p in range(body, stop):
                if (p - body) % 16 == 0:
                    if row:
                        print("  %#08x +%4d  %s" % (row[0], row[0] - body, " ".join(row[1:])))
                    row = [p]
                row.append("%02x" % data[p])
                if (p - body) % 16 == 15 and p + 1 < stop:
                    pass
            if row:
                print("  %#08x +%4d  %s" % (row[0], row[0] - body, " ".join(row[1:])))
            # u16-вид того же диапазона (индексы могут быть u16)
            u16s = struct.unpack_from("<%dH" % ((arr[0] - body) // 2), data, body)
            print("  u16 до массива: %s" % (list(u16s[:48]),))
            u32s = struct.unpack_from("<%dI" % ((arr[0] - body) // 4), data, body)
            print("  u32 до массива: %s" % (list(u32s[:48]),))
            # что сразу после первого массива: перемычка и нормали?
            n_end = arr[2]
            if n_end + 8 <= len(data):
                print("  после массива 8 байт: %s" % (struct.unpack_from("<2I", data, n_end),))
            for p in range(n_end, min(n_end + 32, len(data) - 8)):
                tag, n = struct.unpack_from("<2I", data, p)
                if tag == 2 and 3 <= n <= 200000 and p + 8 + n * 12 <= len(data):
                    if all(is_normal(t3(data, p + 8 + i * 12)) for i in range(n)):
                        print("  нормали @%#x: %d шт (перемычка %d байт)" % (p, n, p - n_end))
                        break
    return 0


if __name__ == "__main__":
    sys.exit(main())
