"""Проверка гипотез: в начале Contents/DisplayLists лежит габаритный прямоугольник (6 x float64).

Проверка независимая: по каждому файлу берём PreviewPNG и меряем в нём непрозрачные пиксели.
Если числа в заголовке — это габариты, то соотношения сторон габаритов должны совпадать
с соотношениями сторон непрозрачной области превью (с точностью до проекции и отступов).

    python -I dl_bbox.py <файл.sldprt>...
"""
import os
import struct
import sys
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import ssf  # noqa: E402


def png_alpha_bbox(png):
    """Габариты непрозрачных пикселей (alpha > 16) в RGBA PNG 8 бит без интерлейса."""
    if png[:8] != b"\x89PNG\r\n\x1a\n":
        return None
    pos, width, height, idat, kind = 8, 0, 0, b"", 0
    while pos + 8 <= len(png):
        length, ctag = struct.unpack_from(">I4s", png, pos)
        chunk = png[pos + 8 : pos + 8 + length]
        if ctag == b"IHDR":
            width, height, depth, kind, _, _, lace = struct.unpack(">IIBBBBB", chunk)
            if depth != 8 or kind not in (6, 2) or lace != 0:
                return None
        elif ctag == b"IDAT":
            idat += chunk
        elif ctag == b"IEND":
            break
        pos += 12 + length
    raw = zlib.decompress(idat)
    bpp = 4 if kind == 6 else 3
    stride = width * bpp
    x0, y0, x1, y1 = width, height, -1, -1
    prev = bytearray(stride)
    p = 0
    for y in range(height):
        f = raw[p]
        p += 1
        line = bytearray(raw[p : p + stride])
        p += stride
        for i in range(stride):
            a = line[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            if f == 1:
                line[i] = (line[i] + a) & 255
            elif f == 2:
                line[i] = (line[i] + b) & 255
            elif f == 3:
                line[i] = (line[i] + ((a + b) >> 1)) & 255
            elif f == 4:
                pa, pb, pc = abs(b - c), abs(a - c), abs(a + b - 2 * c)
                pr = a if (pa <= pb and pa <= pc) else (b if pb <= pc else c)
                line[i] = (line[i] + pr) & 255
        if bpp == 4:
            for x in range(width):
                if line[x * 4 + 3] > 16:
                    if x < x0:
                        x0 = x
                    if x > x1:
                        x1 = x
                    if y < y0:
                        y0 = y
                    if y > y1:
                        y1 = y
        else:
            x0, y0, x1, y1 = 0, 0, width - 1, height - 1
        prev = line
    if x1 < 0:
        return None
    return width, height, x0, y0, x1, y1


def main():
    print("%-30s %-34s %-22s %s" % ("файл", "6 float64 с DisplayLists+16", "по превью (ш:в)", "соотношение шир/выс"))
    for path in sys.argv[1:]:
        recs = ssf.load(path)
        dl = next((r["data"] for r in recs if r["name"] == "Contents/DisplayLists" and r["data"] is not None), None)
        png = next((r["data"] for r in recs if r["name"] == "PreviewPNG" and r["data"] is not None), None)
        if dl is None or len(dl) < 64:
            print("%-30s нет DisplayLists" % os.path.basename(path)[:30])
            continue
        vals = struct.unpack_from("<6d", dl, 16)
        note = ""
        box = png_alpha_bbox(png) if png else None
        ratio = ""
        if box:
            w, h, x0, y0, x1, y1 = box
            bw, bh = x1 - x0 + 1, y1 - y0 + 1
            ratio = "%.3f  (кадр %dx%d, тело %dx%d)" % (bw / bh, w, h, bw, bh)
            finite = [v for v in vals if abs(v) < 1e300]
            note = "  в кадре: %d%% по ширине, %d%% по высоте" % (100 * bw // w, 100 * bh // h)
        print("%-30s %-34s %-22s %s" % (
            os.path.basename(path)[:30],
            " ".join("%.4g" % v for v in vals),
            "%.3f" % ((vals[3] - vals[0]) / (vals[4] - vals[1])) if vals[4] != vals[1] and all(abs(v) < 1e300 for v in vals[:5]) else "-",
            ratio + note,
        ))
    return 0


if __name__ == "__main__":
    sys.exit(main())
