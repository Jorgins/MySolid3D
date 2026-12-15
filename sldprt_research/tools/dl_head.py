"""Разбор начала Contents/DisplayLists: строки и счётчики перед таблицей стилей.

    python -I dl_head.py <файл.sldprt>...
"""
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def strings(d):
    out = []
    for m in re.finditer(rb"(?:[\x20-\x7e]\x00){3,}", d):
        out.append((m.start(), m.end(), m.group().decode("utf-16le")))
    return out


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next(r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None)
        ss = strings(dl)
        print("=" * 110)
        print("%s: DisplayLists %d байт, строк UTF-16: %d, последняя на %#x" % (os.path.basename(path), len(dl), len(ss), ss[-1][0]))
        print("области со строками (шаг между началами <= 64 байт):")
        start = prev = ss[0][0]
        count = 0
        for a, b, t in ss + [(None, None, "")]:
            if a is not None and a - prev <= 64:
                prev, count = a, count + 1
                continue
            print("  %#08x..%#08x  строк %d" % (start, prev, count))
            if a is None:
                break
            start = a
            count = 1
            prev = a
        print("u32 с +0x60 по +0x120:")
        for j in range(0x60, 0x120, 4):
            (v,) = struct.unpack_from("<I", dl, j)
            txt = next((t for a, b, t in ss if a == j + 2), "")
            print("  +%#05x: %10d%s" % (j, v, "   <- строка сразу после 2-байтной длины: %r" % txt if txt else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
