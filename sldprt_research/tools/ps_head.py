"""Разбор заголовка и внешних таблиц бинарного transmit-файла Parasolid (.x_b).

    python -I ps_head.py <файл.sldprt>...

В разделе печатается только то, что читается по счётчикам. Всё остальное — гипотезы.
"""
import os
import re
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def first_parasolid(recs):
    d = next(r["data"] for r in recs if r["name"] == "Contents/Config-0-Partition" and r["data"] is not None)
    dec = zlib.decompressobj(15)
    x = dec.decompress(d[28:])
    return d, x, 28 + len(d[28:]) - len(dec.unused_data)


def rows(x, a, b):
    for j in range(a, b, 16):
        print("  %06x: %-48s |%s|" % (j, x[j : j + 16].hex(" "), ssf.text(x[j : j + 16])))


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        d, x, end = first_parasolid(recs)
        print("=" * 110)
        print("%s: Partition %d байт -> Parasolid %d байт (байты Partition[%#x..%#x])" % (
            os.path.basename(path), len(d), len(x), 28, end))
        print("первые 256 байт:")
        rows(x, 0, 256)
        print("последние 96 байт:")
        rows(x, len(x) - 96, len(x))
        heads = [(m.start(), m.group()) for m in re.finditer(rb"\*\*[A-Z_]+[0-9]*", x)]
        print("маркеры разделов:")
        for pos, name in heads:
            print("  %#06x %s  далее: %s" % (pos, name.decode(), x[pos + len(name) : pos + len(name) + 24].hex(" ")))
        print("строки ASCII длиной от 5:")
        for m in re.finditer(rb"[\x20-\x7e]{5,}", x):
            if not m.group().startswith(b"**"):
                print("  %#06x %r" % (m.start(), m.group()[:60]))
        print("Partition после zlib-потока (%d байт):" % (len(d) - end))
        rows(d, end, min(end + 160, len(d)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
