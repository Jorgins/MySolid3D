"""Где ещё в файле встречаются шесть double из Contents/DisplayLists+0x18.

    python -I dl_where.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def main():
    for path in sys.argv[1:]:
        recs = [r for r in ssf.load(path) if r["data"] is not None]
        dl = next(r["data"] for r in recs if r["name"] == "Contents/DisplayLists")
        vals = struct.unpack_from("<6d", dl, 0x18)
        print("=" * 110)
        print("%s" % os.path.basename(path))
        print("  DisplayLists+0x18: %s" % " ".join("%r" % round(v, 9) for v in vals))
        for v in vals:
            pat = struct.pack("<d", v)
            where = ["%s@%#x" % (r["name"], r["data"].find(pat)) for r in recs if pat in r["data"]]
            print("  %r -> %s" % (round(v, 9), ", ".join(where) if where else "больше нигде"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
