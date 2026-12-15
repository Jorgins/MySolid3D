"""Энтропия и повторяемость байтов: отличить шифрование/сжатие от открытых структур.

    python -I entropy.py <файл> [<файл> ...]
"""
import math
import sys
from collections import Counter


def entropy(b: bytes) -> float:
    if not b:
        return 0.0
    n = len(b)
    return -sum((c / n) * math.log2(c / n) for c in Counter(b).values())


def main():
    for path in sys.argv[1:]:
        with open(path, "rb") as fh:
            data = fh.read()
        print("=" * 100)
        print(path, "размер", len(data))
        win = 4096
        row = []
        lo = []
        for off in range(0, len(data) - win, win):
            e = entropy(data[off : off + win])
            row.append(e)
            if e < 6.5:
                lo.append((off, round(e, 2)))
        print("  энтропия по окнам 4КБ: min %.2f  max %.2f  mean %.2f" % (min(row), max(row), sum(row) / len(row)))
        if lo:
            print("  окна с энтропией < 6.5 (структурированные участки):", lo[:30])
        else:
            print("  окон с низкой энтропией НЕТ — данные однородно высокоэнтропийны")
        print("  доля нулевых байтов: %.4f" % (data.count(0) / len(data)))
        print("  первых 64 байт:", data[:64].hex(" "))
    return 0


if __name__ == "__main__":
    sys.exit(main())
