"""Чтение контейнера SolidWorks (.sldprt/.sldasm, формат SW2015+). Исследовательский инструмент.

Запись: 6-байтовый маркер, id типа, CRC-32 распакованных данных, сжатый размер, распакованный размер,
длина имени, имя (полубайты в каждом байте переставлены), тело в raw DEFLATE.
С того же маркера начинаются блоки-заполнители, поэтому запись считается настоящей, только если
имя состоит из печатных символов, а тело распаковывается с нужной длиной и CRC.

    python -I ssf.py --check <файл>...       сводка по файлам
    python -I ssf.py --list <файл>...        таблица записей файла
    python -I ssf.py --dump КАТАЛОГ <файл>   записать распакованные потоки в КАТАЛОГ
"""
import os
import struct
import sys
import zlib
from collections import Counter

SIG = b"\x14\x00\x06\x00\x08\x00"
HDR = 26
SWAP = bytes(((x >> 4) | ((x & 15) << 4)) & 0xFF for x in range(256))


def text(b):
    return "".join(chr(c) if 32 <= c < 127 else "." for c in b)


def read_record(raw, pos):
    """Описывает запись по маркеру; data заполнена только у полностью проверенной записи."""
    if pos + HDR > len(raw):
        return None
    type_id, crc, csize, usize, nlen = struct.unpack_from("<5I", raw, pos + 6)
    rec = {
        "pos": pos,
        "type_id": type_id,
        "csize": csize,
        "usize": usize,
        "end": pos + HDR + nlen + csize,
        "name": None,
        "data": None,
    }
    if not 0 < nlen < 256 or rec["end"] > len(raw):
        return rec
    name = raw[pos + HDR : pos + HDR + nlen].translate(SWAP)
    if not all(32 <= c < 127 for c in name):
        return rec
    rec["name"] = name.decode("ascii")
    try:
        out = zlib.decompressobj(-15).decompress(raw[rec["end"] - csize : rec["end"]], usize + 1)
    except zlib.error:
        return rec
    if len(out) == usize and zlib.crc32(out) == crc:
        rec["data"] = out
    return rec


def parse(raw):
    recs = []
    pos = raw.find(SIG)
    while pos >= 0:
        rec = read_record(raw, pos)
        if rec:
            recs.append(rec)
        pos = raw.find(SIG, pos + 1)
    return recs


def load(path):
    with open(path, "rb") as fh:
        return parse(fh.read())


def good(recs):
    return [r for r in recs if r["data"] is not None]


def check(paths):
    print(
        "%-30s %8s %7s %5s %5s %6s  %s"
        % ("файл", "байт", "маркеров", "ок", "сбой", "до 1-й", "зазоры между соседними записями")
    )
    total = ok_total = 0
    for path in paths:
        recs = load(path)
        ok = good(recs)
        failed = sum(1 for r in recs if r["data"] is None and r["name"] is not None)
        gaps = Counter(b["pos"] - a["end"] for a, b in zip(ok, ok[1:]))
        print(
            "%-30s %8d %7d %5d %5d %6d  %s"
            % (
                os.path.basename(path)[:30],
                os.path.getsize(path),
                len(recs),
                len(ok),
                failed,
                ok[0]["pos"] if ok else -1,
                dict(gaps.most_common(4)),
            )
        )
        total += len(recs)
        ok_total += len(ok)
    print("всего маркеров %d, проверенных записей %d" % (total, ok_total))


def show(path):
    recs = load(path)
    size = os.path.getsize(path)
    print("=" * 110)
    print("%s: %d байт, маркеров %d, проверенных записей %d" % (path, size, len(recs), len(good(recs))))
    print("%4s %8s %7s %10s %8s %9s %6s  %s" % ("N", "смещ", "в файле", "тип", "сжатый", "распак.", "зазор", "имя"))
    prev_end = None
    for n, r in enumerate(recs):
        if r["data"] is not None:
            label, gap = r["name"], "" if prev_end is None else str(r["pos"] - prev_end)
            prev_end = r["end"]
        else:
            label = "(заполнитель)" if r["name"] is None else "НЕ РАСПАКОВАЛОСЬ: " + r["name"]
            gap = ""
        print(
            "%4d %#8x %7d %#10x %8d %9d %6s  %s"
            % (n, r["pos"], r["end"] - r["pos"], r["type_id"], r["csize"], r["usize"], gap, label)
        )
    ok = good(recs)
    if ok:
        print("до первой записи %d байт, после последней %d байт" % (ok[0]["pos"], size - ok[-1]["end"]))
    return recs


def dump(folder, recs):
    os.makedirs(folder, exist_ok=True)
    written = 0
    for n, r in enumerate(recs):
        if r["data"] is None:
            continue
        safe = "".join(c if (c.isalnum() or c in ".-_") else "_" for c in r["name"])
        with open(os.path.join(folder, "%03d_%s.bin" % (n, safe)), "wb") as out:
            out.write(r["data"])
        written += 1
    print("записано %d потоков в %s" % (written, folder))


def main():
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 2
    mode, folder = "list", None
    if args[0] == "--check":
        mode, args = "check", args[1:]
    elif args[0] == "--list":
        args = args[1:]
    elif args[0] == "--dump":
        if len(args) < 3:
            print(__doc__)
            return 2
        mode, folder, args = "dump", args[1], args[2:]
    if not args:
        print(__doc__)
        return 2
    if mode == "check":
        check(args)
    else:
        for path in args:
            recs = show(path) if mode == "list" else load(path)
            if mode == "dump":
                dump(folder, recs)
    return 0


if __name__ == "__main__":
    sys.exit(main())
