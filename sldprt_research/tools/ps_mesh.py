"""Проба: есть ли в блоках Parasolid (из *Partition) массивы координат/тесселяция.

    python -I ps_mesh.py <файл.sldprt>...
"""
import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402
from ps_chain import blocks  # noqa: E402


def scan(x, label):
    n64 = len(x) // 8
    f64 = struct.unpack_from("<%dd" % n64, x, 0)
    n32 = len(x) // 4
    f32 = struct.unpack_from("<%df" % n32, x, 0)
    for name, vals, unit in (("float64", f64, 8), ("float32", f32, 4)):
        sane = [v for v in vals if v == v and 1e-9 < abs(v) < 1000]
        if not sane:
            print("    %s %s: разумных значений нет" % (label, name))
            continue
        lo, hi = min(sane), max(sane)
        inside = sum(1 for v in sane if lo <= v <= hi)
        # тройки подряд, обе координаты разумные
        best = cur = 0
        step = 3
        for k in range(len(vals) // step):
            p = vals[k * step : k * step + 3]
            ok = all(v == v and 1e-9 < abs(v) < 1000 for v in p)
            cur = cur + 1 if ok else 0
            best = max(best, cur)
        print("    %s %s: разумных %d (диапазон %.5g..%.5g), самая длинная серия троек %d" % (
            label, name, len(sane), lo, hi, best))


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        print("=" * 110)
        print(os.path.basename(path))
        for r in recs:
            if r["name"] is None or "Partition" not in r["name"] or r["data"] is None:
                continue
            bs = blocks(r["data"])
            print("  %s: блоков %d" % (r["name"], len(bs)))
            for i, (pos, x, used) in enumerate(bs):
                strs = set()
                import re
                for m in re.finditer(rb"[\x20-\x7e]{6,}", x):
                    strs.add(m.group().decode())
                interesting = sorted(s for s in strs if any(
                    w in s.lower() for w in ("mesh", "node", "polyline", "index", "point", "body", "face", "edge", "surface", "plane", "sphere", "cylinder", "torus", "b-spline", "bspline", "curve")))
                print("    блок %d: %d байт, строки: %s" % (i, len(x), ", ".join(interesting[:14])))
                scan(x, "блок %d" % i)
    return 0


if __name__ == "__main__":
    sys.exit(main())
