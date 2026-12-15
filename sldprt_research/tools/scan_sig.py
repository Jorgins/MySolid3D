"""Поиск известных сигнатур и читаемых строк в файле SolidWorks.

    python -I scan_sig.py <файл> [<файл> ...]

Считает и печатает смещения: zlib-блоки, PNG/JPEG, текст Parasolid («**PART1», «XmtKernel»),
строки UTF-16LE и ASCII длиной от 6 символов.
"""
import re
import struct
import sys
import zlib

ASCII = re.compile(rb"[\x20-\x7e]{6,}")
UTF16 = re.compile(rb"(?:[\x20-\x7e]\x00){6,}")
ZHEAD = re.compile(rb"\x78[\x01\x5e\x9c\xda]")


def looks_text(b: bytes) -> bool:
    letters = sum(1 for c in b if 65 <= c <= 122)
    digits = sum(1 for c in b if 48 <= c <= 57)
    return letters >= digits


def scan(path: str, verbose: bool):
    with open(path, "rb") as fh:
        data = fh.read()
    print("=" * 100)
    print(path, "размер", len(data))
    for name, sig in (
        ("Parasolid text '**PART'", b"**PART"),
        ("Parasolid text '**PARAMETER'", b"**PARAMETER"),
        ("XmtKernel", b"XmtKernel"),
        ("PK kernel string", b"PARASOLID"),
        ("zlib (any 0x78)", None),
        ("PNG", b"\x89PNG\r\n\x1a\n"),
        ("JPEG", b"\xff\xd8\xff"),
        ("OLE2 embedded", b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1"),
        ("gzip", b"\x1f\x8b\x08"),
        ("MATE/assembly", b"MATE"),
        ("Preview", b"Preview"),
        ("PNG stream 'PNG'", b"PNG"),
        ("Image Bitmap", b"Image"),
        ("Attributes", b"Attributes"),
        ("SummaryInformation", b"\x05SummaryInformation"),
        ("CompObj", b"\x01CompObj"),
        ("Contents", b"Contents"),
    ):
        if sig is None:
            offs = [m.start() for m in ZHEAD.finditer(data)]
            print(f"  {name:<28} {len(offs):>6}")
            continue
        offs = []
        p = 0
        while True:
            p = data.find(sig, p)
            if p < 0:
                break
            offs.append(p)
            p += 1
        if offs:
            sample = offs[:8]
            print(f"  {name:<28} {len(offs):>6}  first: {sample}")
    # Заголовок
    print("  header hex:", data[:64].hex(" "))
    # Строки
    if verbose:
        seen = set()
        shown = 0
        for m in ASCII.finditer(data):
            s = m.group()
            if not looks_text(s):
                continue
            if s in seen:
                continue
            seen.add(s)
            if shown < 60:
                print(f"    ascii @{m.start():>8} {s[:90]!r}")
            shown += 1
        print(f"    ascii unique strings: {len(seen)}")
        shown = 0
        seen = set()
        for m in UTF16.finditer(data):
            s = m.group().decode("utf-16-le", "replace")
            if not looks_text(s.encode()):
                continue
            if s in seen:
                mate = False
            seen.add(s)
            if shown < 40:
                print(f"    utf16 @{m.start():>8} {s[:90]!r}")
            shown += 1
        print(f"    utf16 unique strings: {len(seen)}")


def main():
    args = sys.argv[1:]
    verbose = "-v" in args
    args = [a for a in args if a != "-v"]
    for p in args:
        scan(p, verbose)
    return 0


if __name__ == "__main__":
    sys.exit(main())
