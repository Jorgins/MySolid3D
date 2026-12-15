"""Сводка по всем файлам: сколько блоков Parasolid лежит в потоках *Partition*.

    python -I ps_summary.py <файл.sldprt>...
"""
import os
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402
from ps_chain import blocks  # noqa: E402


def main():
    print("%-34s %-28s %5s %8s %8s  %s" % ("файл", "поток", "блоков", "сжато", "распак.", "размеры блоков / версии моделера"))
    for path in sys.argv[1:]:
        for r in ssf.load(path):
            if r["name"] is None or "Partition" not in r["name"] or r["data"] is None:
                continue
            bs = blocks(r["data"])
            a, _, c, e = struct.unpack_from("<4I", r["data"], 0)
            sizes = []
            for _, x, _ in bs:
                ver = x[54:61].decode("ascii", "replace") if x[:2] == b"PS" else "?"
                sizes.append("%d/%s" % (len(x), ver))
            print("%-34s %-28s %5d %8d %8d  заголовок %d,%d,%d,%d  %s" % (
                os.path.basename(path)[:34], r["name"].replace("Contents/", ""), len(bs),
                sum(u for _, _, u in bs), sum(len(x) for _, x, _ in bs), a, c, e, len(r["data"]), " ".join(sizes)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
