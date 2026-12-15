"""Разбор Contents/Config-0-Partition как цепочки блоков с zlib-потоками.

Первый Parasolid лежит в Partition по смещению +28. Дальше идёт повторяющийся блок:
его начало видно по 16-байтному полю, одинаковой длине перед zlib-заголовком 78 xx.

    python -I ps_chain.py <файл.sldprt>...
"""
import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def blocks(d):
    """Возвращает список (смещение zlib в Partition, распакованные байты, длина сжатого)."""
    out, pos = [], 28
    while pos + 2 <= len(d):
        if d[pos] != 0x78 or d[pos + 1] not in (0x01, 0x9C, 0xDA):
            pos += 1
            continue
        try:
            dec = zlib.decompressobj(15)
            x = dec.decompress(d[pos:])
            if not dec.eof:
                pos += 1
                continue
        except zlib.error:
            pos += 1
            continue
        used = len(d) - pos - len(dec.unused_data)
        out.append((pos, x, used))
        pos += used
    return out


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        print("=" * 110)
        for r in recs:
            if r["name"] is None or "Partition" not in r["name"] or r["data"] is None:
                continue
            d = r["data"]
            bs = blocks(d)
            print("%s [%s]: %d байт, zlib-потоков %d" % (os.path.basename(path), r["name"], len(d), len(bs)))
            print("  первые 28 байт: %s" % d[:28].hex(" "))
            for n, (pos, x, used) in enumerate(bs):
                head = x[:4]
                kind = "Parasolid" if x[:2] == b"PS" else ("PNG" if x[:4] == b"\x89PNG" else "?")
                print("  [%d] zlib@%#06x сжатый %5d -> %6d байт, %s %s | перед ним: %s" % (
                    n, pos, used, len(x), kind, head.hex(),
                    d[max(0, pos - 40) : pos].hex(" ")))
    return 0


if __name__ == "__main__":
    sys.exit(main())
