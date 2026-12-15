"""Разбор заголовка SSF-файла SolidWorks: байты 0..64 и попытка трактовки полей как u16/u32.

    python -I hdr.py <файл> [<файл> ...]
"""
import struct
import sys


def main():
    rows = []
    for path in sys.argv[1:]:
        with open(path, "rb") as fh:
            data = fh.read()
        head = data[:96]
        rows.append((path, len(data), head))
    print("смещение:  " + " ".join(f"{i:>8}" for i in range(0, 64, 4)))
    for path, size, head in rows:
        u32 = struct.unpack("<24I", head[:96])
        print("-" * 100)
        print(path, "размер", size)
        print("  u32:", " ".join(f"{v:>8}" for v in u32[:16]))
        print("  u16 @20..40:", struct.unpack("<10H", head[20:40]))
        # поля, совпадающие у всех файлов
    print("=" * 100)
    print("байты, одинаковые во всех файлах (позиция: значение):")
    same = []
    for i in range(96):
        vals = {head[i] for _, _, head in rows}
        if len(vals) == 1:
            same.append((i, head[i]))
    print(same)
    return 0


if __name__ == "__main__":
    sys.exit(main())
