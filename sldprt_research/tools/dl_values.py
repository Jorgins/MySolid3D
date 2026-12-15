"""Решающая проба: какими типами чисел записана геометрия в Contents/DisplayLists.

Смотрим распределение значений: float32 разумной величины, int16 как координаты
(масштабируются в габариты из заголовка), плотность нулей. Выводится по 8 интервалам.

    python -I dl_values.py <файл.sldprt>...
"""
import os
import struct
import sys
from collections import Counter

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def histogram(values, lo, hi, bins=8):
    out = [0] * bins
    for v in values:
        k = int((v - lo) / (hi - lo) * bins) if hi > lo else 0
        out[min(bins - 1, max(0, k))] += 1
    return out


def main():
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        if dl is None:
            print("%-38s нет DisplayLists" % os.path.basename(path)[:38])
            continue
        box = struct.unpack_from("<6d", dl, 0x18)
        n = len(dl) // 4
        f32 = struct.unpack_from("<%df" % n, dl, 0)
        u32 = struct.unpack_from("<%dI" % n, dl, 0)
        i16 = struct.unpack_from("<%dh" % (len(dl) // 2), dl, 0)
        sane = [v for v in f32 if v == v and 1e-9 < abs(v) < 1000]
        zero_f = sum(1 for v in f32 if v == 0.0)
        print("=" * 110)
        print("%s: %d байт, слов %d" % (os.path.basename(path)[:38], len(dl), n))
        print("  габариты заголовка: %s" % " ".join("%.5g" % v for v in box))
        if sane:
            print("  float32 с |v| в (1e-9, 1000): штук %d, мин %.5g, макс %.5g, нулевых float %d (%d%%)" % (
                len(sane), min(sane), max(sane), zero_f, 100 * zero_f // n))
            spans = [(min(box[0], box[3]), max(box[0], box[3])), (min(box[1], box[4]), max(box[1], box[4])),
                     (min(box[2], box[5]), max(box[2], box[5]))]
            for ax, (lo, hi) in zip("xyz", spans):
                inside = sum(1 for v in sane if lo - 1e-9 <= v <= hi + 1e-9)
                print("    ось %s (%.5g..%.5g): внутри габаритов %d из %d (%d%%)" % (
                    ax, lo, hi, inside, len(sane), 100 * inside // max(1, len(sane))))
            hist = histogram(sane, min(sane), max(sane))
            print("    гистограмма float32: %s" % hist)
        else:
            print("  float32 с |v| в (1e-9, 1000): НЕТ; нулевых float %d (%d%%)" % (zero_f, 100 * zero_f // n))
        small = [v for v in u32 if v <= 200000]
        print("  u32 <= 200000: штук %d (%d%%), из них нулевых %d" % (
            len(small), 100 * len(small) // n, sum(1 for v in small if v == 0)))
        vals = Counter(i16)
        top = vals.most_common(8)
        print("  int16: различных %d, самые частые %s" % (len(vals), top))
        span_i = [min(i16), max(i16)]
        print("  int16 диапазон %d..%d; |v|<30000 штук %d (%d%%)" % (
            span_i[0], span_i[1], sum(1 for v in i16 if abs(v) < 30000),
            100 * sum(1 for v in i16 if abs(v) < 30000) // len(i16)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
