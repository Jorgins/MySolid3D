"""Разбор OLE2 (Compound File Binary) без сторонних библиотек: список потоков и каталогов.

    python -I ole_list.py <файл.sldprt> [--dump КАТАЛОГ]

Сохраняет потоки в КАТАЛОГ/<играющее имя потока>.bin (имена потоков уникальны).
"""
import os
import struct
import sys

FREESECT = 0xFFFFFFFF
ENDOFCHAIN = 0xFFFFFFFE
FATSECT = 0xFFFFFFFD
DIFSECT = 0xFFFFFFFC


class Ole:
    def __init__(self, data: bytes):
        self.data = data
        if data[:8] != b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1":
            raise ValueError("не OLE2-контейнер")
        (self.sector_shift, self.mini_shift) = struct.unpack_from("<HH", data, 30)
        self.sector_size = 1 << self.sector_shift
        self.mini_size = 1 << self.mini_shift
        (self.num_fat, self.dir_start, self.mini_cutoff, self.mini_fat_start, self.num_mini_fat,
         self.difat_start, self.num_difat) = struct.unpack_from("<IIIIIII", data, 44)
        difat = list(struct.unpack_from("<109I", data, 76))
        sect = self.difat_start
        per = self.sector_size // 4 - 1
        while sect not in (ENDOFCHAIN, FREESECT) and len(difat) < 10_000_000:
            raw = self.sector(sect)
            vals = struct.unpack("<%dI" % (per + 1), raw)
            difat.extend(vals[:per])
            sect = vals[per]
        difat = [s for s in difat if s not in (FREESECT, ENDOFCHAIN)]
        self.fat = []
        for s in difat[: self.num_fat]:
            self.fat.extend(struct.unpack("<%dI" % (self.sector_size // 4), self.sector(s)))

        self.mini_fat = []
        s = self.mini_fat_start
        while s not in (ENDOFCHAIN, FREESECT):
            self.mini_fat.extend(struct.unpack("<%dI" % (self.sector_size // 4), self.sector(s)))
            s = self.fat[s]
        self.dirs = self._read_dir()
        root = self.dirs[0]
        self.mini_stream = self.chain(root.start, root.size) if root.size else b""

    def sector(self, n: int) -> bytes:
        off = 512 + n * self.sector_size
        return self.data[off : off + self.sector_size]

    def chain(self, start: int, size: int = None) -> bytes:
        out = bytearray()
        s = start
        seen = set()
        while s not in (ENDOFCHAIN, FREESECT) and s < len(self.fat) and s not in seen:
            seen.add(s)
            out += self.sector(s)
            s = self.fat[s]
        return bytes(out[:size] if size is not None else out)

    def _mini(self, start: int, size: int) -> bytes:
        out = bytearray()
        s = start
        seen = set()
        while s not in (ENDOFCHAIN, FREESECT) and s < len(self.mini_fat) and s not in seen:
            seen.add(s)
            off = s * self.mini_size
            out += self.mini_stream[off : off + self.mini_size]
            s = self.mini_fat[s]
        return bytes(out[:size])

    def _read_dir(self):
        raw = self.chain(self.dir_start)
        dirs = []
        for i in range(len(raw) // 128):
            e = raw[i * 128 : (i + 1) * 128]
            nlen = struct.unpack_from("<H", e, 64)[0]
            name = e[: max(0, nlen - 2)].decode("utf-16-le", "replace")
            typ = e[66]
            start = struct.unpack_from("<I", e, 116)[0]
            size = struct.unpack_from("<Q", e, 120)[0]
            left, right, child = struct.unpack_from("<iII", e, 68)
            dirs.append((name, typ, start, size, left, right, child))
        return dirs

    def read(self, i: int) -> bytes:
        name, typ, start, size, *_ = self.dirs[i]
        if typ == 5:
            return self.mini_stream
        if size < self.mini_cutoff and typ == 2:
            return self._mini(start, size)
        return self.chain(start, size)

    def tree(self):
        """Обход хранилища: (путь, тип, индекс, размер)."""
        out = []

        def walk(idx, prefix):
            if idx < 0 or idx >= len(self.dirs):
                return
            name, typ, start, size, left, right, child = self.dirs[idx]
            if typ != 0:
                path = prefix + name
                out.append((path, typ, idx, size))
                if typ == 1 and child >= 0:
                    walk(child, path + "/")
            walk(left, prefix)
            walk(right, prefix)

        walk(self.dirs[0][6], "")
        return out


def main():
    if len(sys.argv) < 2:
        print(__doc__)
        return 2
    dump = None
    args = sys.argv[1:]
    if "--dump" in args:
        k = args.index("--dump")
        dump = args[k + 1]
        del args[k : k + 2]
    for path in args:
        with open(path, "rb") as fh:
            data = fh.read()
        print("=" * 100)
        print(path, "размер", len(data))
        try:
            ole = Ole(data)
        except ValueError as ex:
            print("  НЕ OLE2:", ex, "сигнатура:", data[:8].hex())
            continue
        total = 0
        used = set()
        for p, typ, idx, size in ole.tree():
            total += size
            kind = "DIR " if typ == 1 else "STRM"
            print(f"  {kind} {size:>9}  {p}")
            if dump and typ == 2:
                safe = p.replace("/", "_")
                n = safe
                k = 2
                while n in used:
                    n = f"{safe}~{k}"
                    k += 1
                used.add(n)
                with open(os.path.join(dump, n + ".bin"), "wb") as out:
                    out.write(ole.read(idx))
        print(f"  суммарно в потоках: {total} из {len(data)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
