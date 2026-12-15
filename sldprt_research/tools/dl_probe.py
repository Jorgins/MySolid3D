"""Разбор потока Contents/DisplayLists. Исследовательский инструмент.

    python -I dl_probe.py <файл.sldprt> [--dump КАТАЛОГ]
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def stream(recs, name):
    return next((r["data"] for r in recs if r["name"] == name and r["data"] is not None), None)


def u32s(d, a, b):
    return struct.unpack_from("<%dI" % ((b - a) // 4), d, a)


def i32s(d, a, b):
    return struct.unpack_from("<%di" % ((b - a) // 4), d, a)


def f32s(d, a, b):
    return struct.unpack_from("<%df" % ((b - a) // 4), d, a)


def hexdump(d, a, b, base=0):
    for j in range(a, b, 16):
        row = d[j : j + 16]
        print("  %06x: %-48s |%s|" % (base + j, row.hex(" "), ssf.text(row)))


def stats(vals):
    if not vals:
        return "пусто"
    lo, hi = min(vals), max(vals)
    return "мин %.6g  макс %.6g" % (lo, hi)


def plausible_float(x):
    return x == x and abs(x) < 1e6 and (x == 0 or abs(x) > 1e-6)


def main():
    args = sys.argv[1:]
    dump = None
    if "--dump" in args:
        k = args.index("--dump")
        dump = args[k + 1]
        del args[k : k + 2]
    path = args[0]
    dl = stream(ssf.load(path), "Contents/DisplayLists")
    print("%s: DisplayLists %d байт" % (path, len(dl)))
    print("\nпервые 256 байт:")
    hexdump(dl, 0, 256)
    print("\nпоследние 128 байт:")
    hexdump(dl, len(dl) - 128, len(dl), len(dl) - 128)

    print("\nчетыре интерпретации первых 160 байт как u32 / i32 / f32:")
    for j in range(0, 160, 4):
        u, i, f = struct.unpack_from("<Iif", dl, j)
        print("  +%#05x: u=%10d  i=%11d  f=%s" % (j, u, i, ("%.6g" % f) if plausible_float(f) else "-"))

    print("\nокна по 512 байт: доля значений f32 похожих на координаты, доля нулевых u32")
    w = 512
    for a in range(0, len(dl), w):
        b = min(a + w, len(dl))
        fs = f32s(dl, a, b - (b - a) % 4)
        us = u32s(dl, a, b - (b - a) % 4)
        ok = sum(1 for x in fs if plausible_float(x))
        print("  %#08x: похоже на float %3d%%  нулевых %3d%%  u32<=100000: %3d%%" % (
            a, 100 * ok // len(fs), 100 * us.count(0) // len(us),
            100 * sum(1 for x in us if x <= 100000) // len(us)))

    if dump:
        os.makedirs(dump, exist_ok=True)
        with open(os.path.join(dump, "DisplayLists.bin"), "wb") as out:
            out.write(dl)
        print("\nпоток записан в", dump)
    return 0


if __name__ == "__main__":
    sys.exit(main())
