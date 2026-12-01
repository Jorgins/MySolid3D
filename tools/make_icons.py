"""Готовит иконки приложения: assets/icons/*.png (64x64, прозрачный фон) и assets/app_icon.png.
Запуск из корня проекта: python tools/make_icons.py [папка_для_контрольного_листа]"""
import math
import os
import sys
from PIL import Image, ImageDraw

OUT = 'assets/icons'
os.makedirs(OUT, exist_ok=True)
for f in os.listdir(OUT):
    os.remove(os.path.join(OUT, f))
SIZE = 64
K = 8  # рисуем в 8x масштабе и сглаживаем LANCZOS


def keyed(im, bg, lo=10, hi=70):
    """Фон -> прозрачность: чем дальше цвет пикселя от фона, тем он плотнее."""
    im = im.convert('RGB')
    out = Image.new('RGBA', im.size)
    px = []
    for (r, g, b) in im.getdata():
        d = max(abs(r - bg[0]), abs(g - bg[1]), abs(b - bg[2]))
        px.append((r, g, b, max(0, min(255, int((d - lo) * 255 / (hi - lo))))))
    out.putdata(px)
    return out


# 1. Набор in/2/icons: оставляем только чёткие растровые иконки (3D/видовые и др. перерисуем векторно ниже).
SET2 = {
    'new_file': 'new_file',
    'open_file': 'open_file',
    'save_file': 'save_file',
    'undo': 'undo',
    'redo': 'redo',
    'sketch': 'sketch',
    'fit_view': 'fit_view',
    'zoom_in': 'zoom_in',
    'zoom_out': 'zoom_out',
    'select': 'select',
    'dimension': 'dimension',
    'delete': 'delete',
    'copy': 'copy',
    'scale': 'scale',
    'materials': 'materials',
}
for src, name in SET2.items():
    im = Image.open('in/2/icons/%s.png' % src).convert('RGB')
    bg = im.getpixel((2, 2))
    keyed(im, bg).resize((SIZE, SIZE), Image.LANCZOS).save('%s/%s.png' % (OUT, name))

# 2. Лист icons.jfif (4 ряда по 7): (ряд, столбец) -> имя
sheet = Image.open('icons.jfif').convert('RGB')
bg = sheet.getpixel((20, 20))
cx = [280, 520, 760, 1000, 1240, 1478, 1716]
cy = [150, 388, 628, 870]
SHEET = {
    'mirror': (0, 3),
    'offset': (0, 4),
    'pattern_grid': (3, 0),
    'pattern_circle': (3, 2),
}
for name, (row, col) in SHEET.items():
    x, y, h = cx[col] * 1.92, cy[row] * 1.92, 104 * 1.92
    tile = sheet.crop((int(x - h), int(y - h), int(x + h), int(y + h))).resize((SIZE, SIZE), Image.LANCZOS)
    keyed(tile, bg, 6, 76).save('%s/%s.png' % (OUT, name))


# 3. Векторные иконки (сглаженные, контрастные на тёмной теме, единый стиль).
LINE = (206, 226, 252, 255)
LINE_SOFT = (130, 158, 194, 215)
DOT = (72, 195, 252, 255)
CYAN = (64, 205, 255, 255)
CYAN_FILL = (56, 175, 235, 195)
GOLD = (255, 190, 58, 255)
GOLD_FILL = (242, 162, 46, 220)
MINT = (62, 216, 158, 255)
MINT_FILL = (48, 185, 132, 220)
RED = (245, 102, 92, 255)

FACE_TOP = (96, 152, 218, 165)
FACE_LEFT = (62, 114, 176, 165)
FACE_RIGHT = (42, 82, 134, 175)


def s(v):
    return int(round(v * K))


def sp(pts):
    return [(s(x), s(y)) for (x, y) in pts]


def drawn(name, paint):
    im = Image.new('RGBA', (SIZE * K, SIZE * K), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    paint(d)
    im.resize((SIZE, SIZE), Image.LANCZOS).save('%s/%s.png' % (OUT, name))


def dot(d, x, y, r=4.6, color=DOT, ring=None):
    d.ellipse((s(x - r), s(y - r), s(x + r), s(y + r)), fill=color, outline=ring, width=s(1.4) if ring else 0)


def dashed_line(d, p0, p1, color=LINE_SOFT, width=2.4, dash=4.2, gap=3.2):
    dx, dy = p1[0] - p0[0], p1[1] - p0[1]
    dist = math.hypot(dx, dy)
    if dist < 1e-6:
        return
    ux, uy = dx / dist, dy / dist
    t = 0.0
    while t < dist:
        t2 = min(dist, t + dash)
        d.line((s(p0[0] + ux * t), s(p0[1] + uy * t), s(p0[0] + ux * t2), s(p0[1] + uy * t2)), fill=color, width=s(width))
        t += dash + gap


def poly_line(d, pts, color=LINE, width=3.2, closed=False):
    arr = sp(pts + ([pts[0]] if closed else []))
    d.line(arr, fill=color, width=s(width), joint='curve')


def arrow(d, p0, p1, color=CYAN, width=4.2, head=9.5):
    dx, dy = p1[0] - p0[0], p1[1] - p0[1]
    dist = math.hypot(dx, dy)
    if dist < 1e-6:
        return
    ux, uy = dx / dist, dy / dist
    nx, ny = -uy, ux
    base = (p1[0] - ux * head * 0.72, p1[1] - uy * head * 0.72)
    d.line((s(p0[0]), s(p0[1]), s(base[0]), s(base[1])), fill=color, width=s(width))
    tip = p1
    left = (p1[0] - ux * head + nx * head * 0.62, p1[1] - uy * head + ny * head * 0.62)
    right = (p1[0] - ux * head - nx * head * 0.62, p1[1] - uy * head - ny * head * 0.62)
    d.polygon(sp([tip, left, right]), fill=color)


# --- 3.1. Базовые инструменты рисования (линия, прямоугольник, окружность, дуга по центру) ---
def line_icon(d):
    d.line((s(13), s(50), s(51), s(14)), fill=LINE, width=s(4))
    dot(d, 13, 50, 5.0)
    dot(d, 51, 14, 5.0)


def rect_icon(d):
    d.rounded_rectangle((s(10), s(17), s(54), s(47)), radius=s(3), outline=LINE, width=s(4))
    dot(d, 10, 47, 5.0)
    dot(d, 54, 17, 5.0)


def circle_icon(d):
    d.ellipse((s(11), s(11), s(53), s(53)), outline=LINE, width=s(4))
    dot(d, 32, 32, 4.2)


def arc_icon(d):
    # Дуга по 3 точкам: пунктирная хорда, чистая дуга, 2 конечные точки и точка прогиба на дуге
    cx, cy, r = 32.0, 44.0, 24.0
    a0, a1 = -168.0, -12.0
    p0 = (cx + r * math.cos(math.radians(a0)), cy + r * math.sin(math.radians(a0)))
    p1 = (cx + r * math.cos(math.radians(a1)), cy + r * math.sin(math.radians(a1)))
    pm = (cx, cy - r)
    dashed_line(d, p0, p1, color=LINE_SOFT, width=2.2, dash=3.8, gap=3.0)
    d.arc((s(cx - r), s(cy - r), s(cx + r), s(cy + r)), start=a0, end=a1, fill=LINE, width=s(4.2))
    dot(d, p0[0], p0[1], 4.8, color=DOT)
    dot(d, p1[0], p1[1], 4.8, color=DOT)
    dot(d, pm[0], pm[1], 4.8, color=GOLD)


def arc_center_icon(d):
    cx, cy = 19.0, 45.0
    r = 32.0
    a0, a1 = -78.0, 8.0  # в экранных координатах (вверх-вправо)
    p0 = (cx + r * math.cos(math.radians(a0)), cy + r * math.sin(math.radians(a0)))
    p1 = (cx + r * math.cos(math.radians(a1)), cy + r * math.sin(math.radians(a1)))
    dashed_line(d, (cx, cy), p0, color=LINE_SOFT, width=2.4)
    dashed_line(d, (cx, cy), p1, color=LINE_SOFT, width=2.4)
    # Маленькая дужка угла у центра
    d.arc((s(cx - 12), s(cy - 12), s(cx + 12), s(cy + 12)), start=a0, end=a1, fill=GOLD, width=s(2.8))
    # Основная дуга
    d.arc((s(cx - r), s(cy - r), s(cx + r), s(cy + r)), start=a0, end=a1, fill=LINE, width=s(4.2))
    dot(d, cx, cy, 4.4, color=GOLD)
    dot(d, p0[0], p0[1], 4.6, color=DOT)
    dot(d, p1[0], p1[1], 4.6, color=DOT)


# --- 3.2. Инструменты эскиза без иконок: Обрезать, Области, Картинка, SVG ---
def trim_icon(d):
    # Пересекающая линия (опора) и обрезаемая линия (живая слева + красная пунктирная справа)
    d.line((s(32), s(10), s(32), s(54)), fill=LINE_SOFT, width=s(3.2))
    d.line((s(9), s(34), s(32), s(34)), fill=LINE, width=s(4.0))
    dashed_line(d, (34, 34), (55, 34), color=RED, width=3.4, dash=4.0, gap=3.2)
    # Символ ножниц над точкой реза
    d.line((s(24), s(13), s(40), s(30)), fill=CYAN, width=s(3.2))
    d.line((s(40), s(13), s(24), s(30)), fill=CYAN, width=s(3.2))
    d.ellipse((s(19), s(8), s(28), s(17)), outline=GOLD, width=s(2.6))
    d.ellipse((s(36), s(8), s(45), s(17)), outline=GOLD, width=s(2.6))


def regions_icon(d):
    # Прямоугольник и пересекающий круг; область пересечения ярко залита
    # Нарисуем маску пересечения круга и прямоугольника для аккуратной заливки
    rect_box = (11, 18, 43, 50)
    circ_box = (21, 10, 55, 44)
    rm = Image.new('L', (SIZE * K, SIZE * K), 0)
    cm = Image.new('L', (SIZE * K, SIZE * K), 0)
    ImageDraw.Draw(rm).rectangle(sp([(rect_box[0], rect_box[1]), (rect_box[2], rect_box[3])]), fill=255)
    ImageDraw.Draw(cm).ellipse((s(circ_box[0]), s(circ_box[1]), s(circ_box[2]), s(circ_box[3])), fill=255)
    inter = Image.eval(Image.composite(rm, Image.new('L', rm.size, 0), cm), lambda v: v)
    fill_layer = Image.new('RGBA', (SIZE * K, SIZE * K), (0, 0, 0, 0))
    fill_layer.paste(CYAN_FILL, (0, 0), inter)
    # Вклеим заливку пересечения в текущий Draw невозможно напрямую без base, поэтому зальём полигоном? Нет, проще через getimage?
    # Сделаем вручную полигон пересечения или композит в drawn_custom!
    # Нарисуем прямоугольник и круг контуром, а область внутри заполним приблизительным пересечением полигоном для чистоты в PIL Draw:
    pts = []
    # Пересечение x<=43, y>=18 с кругом center(38, 27), r=17:
    # От (21.3, 30.2) через верх до (43, 10.7).. проще по сетке точек внутри прямоугольника и круга построить выпуклую оболочку? Нет, дуга + угол!
    cx, cy, r = 38.0, 27.0, 17.0
    for deg in range(110, 270, 5):
        px = max(11.0, min(43.0, cx + r * math.cos(math.radians(deg))))
        py = max(18.0, min(50.0, cy + r * math.sin(math.radians(deg))))
        pts.append((px, py))
    # Точный срез прямоугольника по кругу: переберём 72 точки по кругу, зажатые в [11..43] x [18..50]
    poly = []
    for i in range(96):
        ang = i * math.tau / 96.0
        px = cx + r * math.cos(ang)
        py = cy + r * math.sin(ang)
        px = min(max(px, 11.0), 43.0)
        py = min(max(py, 18.0), 50.0)
        poly.append((px, py))
    d.polygon(sp(poly), fill=CYAN_FILL)
    d.rectangle((s(11), s(18), s(43), s(50)), outline=LINE, width=s(3.2))
    d.ellipse((s(21), s(10), s(55), s(44)), outline=LINE, width=s(3.2))
    dot(d, 31, 31, 3.6, color=GOLD)


def image_bg_icon(d):
    d.rounded_rectangle((s(9), s(13), s(55), s(51)), radius=s(5), fill=(44, 68, 104, 150), outline=LINE, width=s(3.2))
    # Солнце
    d.ellipse((s(37), s(19), s(47), s(29)), fill=GOLD)
    # Горы
    d.polygon(sp([(12, 48), (25, 28), (37, 48)]), fill=CYAN_FILL)
    d.polygon(sp([(28, 48), (39, 33), (52, 48)]), fill=FACE_TOP)
    poly_line(d, [(12, 48), (25, 28), (36, 46), (40, 34), (52, 48)], color=LINE, width=2.4)


def import_svg_icon(d):
    # Кривая Безье с касательными ручками и узлами
    p0, p1, p2, p3 = (12.0, 48.0), (14.0, 14.0), (50.0, 50.0), (52.0, 16.0)
    pts = []
    for i in range(41):
        t = i / 40.0
        mt = 1.0 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    # Касательные рычаги
    d.line((s(p0[0]), s(p0[1]), s(p1[0]), s(p1[1])), fill=GOLD, width=s(2.4))
    d.line((s(p2[0]), s(p2[1]), s(p3[0]), s(p3[1])), fill=GOLD, width=s(2.4))
    poly_line(d, pts, color=CYAN, width=4.2)
    dot(d, p1[0], p1[1], 3.8, color=GOLD)
    dot(d, p2[0], p2[1], 3.8, color=GOLD)
    for (qx, qy) in [p0, p3]:
        d.rectangle((s(qx - 4.2), s(qy - 4.2), s(qx + 4.2), s(qy + 4.2)), fill=LINE, outline=(28, 42, 64, 255), width=s(1.5))


def bezier_icon(d):
    # Полилиния с коллинеарными и угловыми векторами кривизны в вершинах
    def cubic(a, c1, c2, b, steps=20):
        out = []
        for i in range(steps + 1):
            t = i / steps
            mt = 1.0 - t
            out.append((
                mt**3 * a[0] + 3 * mt**2 * t * c1[0] + 3 * mt * t**2 * c2[0] + t**3 * b[0],
                mt**3 * a[1] + 3 * mt**2 * t * c1[1] + 3 * mt * t**2 * c2[1] + t**3 * b[1],
            ))
        return out

    p0, p1, p2 = (11.0, 47.0), (32.0, 22.0), (53.0, 42.0)
    h0_out = (12.0, 29.0)
    h1_in = (15.0, 22.0)
    h1_out = (49.0, 22.0)
    h2_in = (43.0, 49.0)
    pts = cubic(p0, h0_out, h1_in, p1) + cubic(p1, h1_out, h2_in, p2)[1:]
    # Векторы-ручки: коллинеарные у p1 (золотые) и под углом у p0/p2 (бирюзовые)
    d.line((s(h1_in[0]), s(h1_in[1]), s(h1_out[0]), s(h1_out[1])), fill=GOLD, width=s(2.6))
    d.line((s(p0[0]), s(p0[1]), s(h0_out[0]), s(h0_out[1])), fill=MINT, width=s(2.4))
    d.line((s(p2[0]), s(p2[1]), s(h2_in[0]), s(h2_in[1])), fill=MINT, width=s(2.4))
    poly_line(d, pts, color=LINE, width=3.8)
    dot(d, h1_in[0], h1_in[1], 3.8, color=GOLD)
    dot(d, h1_out[0], h1_out[1], 3.8, color=GOLD)
    dot(d, h0_out[0], h0_out[1], 3.4, color=MINT)
    dot(d, h2_in[0], h2_in[1], 3.4, color=MINT)
    for (qx, qy) in [p0, p1, p2]:
        dot(d, qx, qy, 4.4, color=DOT)


# --- 3.3. Инструменты 2D-скругления/фаски и поворота ---
def corner_fillet_icon(d):
    # Светлый угол, пунктирная вершина и чёткая золотая дуга скругления
    dashed_line(d, (31, 14), (49, 14), color=LINE_SOFT, width=2.4)
    dashed_line(d, (49, 14), (49, 32), color=LINE_SOFT, width=2.4)
    d.line((s(11), s(14), s(30), s(14)), fill=LINE, width=s(3.8))
    d.line((s(49), s(33), s(49), s(53)), fill=LINE, width=s(3.8))
    d.arc((s(11), s(14), s(49), s(52)), start=270, end=360, fill=GOLD, width=s(4.6))
    dot(d, 30, 14, 3.8, color=DOT)
    dot(d, 49, 33, 3.8, color=DOT)


def corner_chamfer_icon(d):
    # Светлый угол, пунктирная вершина и чёткий прямой бирюзовый скос под 45°
    dashed_line(d, (29, 14), (49, 14), color=LINE_SOFT, width=2.4)
    dashed_line(d, (49, 14), (49, 34), color=LINE_SOFT, width=2.4)
    d.line((s(11), s(14), s(28), s(14)), fill=LINE, width=s(3.8))
    d.line((s(49), s(35), s(49), s(53)), fill=LINE, width=s(3.8))
    d.line((s(28), s(14), s(49), s(35)), fill=MINT, width=s(4.8))
    dot(d, 28, 14, 3.8, color=DOT)
    dot(d, 49, 35, 3.8, color=DOT)


def rotate_icon(d):
    # Две чистые дуговые стрелки вокруг точки
    d.arc((s(12), s(12), s(52), s(52)), start=205, end=340, fill=LINE, width=s(4.0))
    d.arc((s(12), s(12), s(52), s(52)), start=25, end=160, fill=CYAN, width=s(4.0))
    # Наконечники стрелок
    d.polygon(sp([(53, 28), (43, 21), (54, 16)]), fill=LINE)
    d.polygon(sp([(11, 36), (21, 43), (10, 48)]), fill=CYAN)
    dot(d, 32, 32, 3.8, color=GOLD)


# --- 3.4. Плоскость, Вращать, Вытянуть, Вырезать ---
def datum_plane_icon(d):
    quad = [(10, 42), (24, 16), (55, 22), (41, 48)]
    d.polygon(sp(quad), fill=(62, 170, 240, 105), outline=None)
    poly_line(d, quad, color=CYAN, width=3.2, closed=True)
    dashed_line(d, (20, 39), (45, 24), color=LINE_SOFT, width=2.0, dash=3.2, gap=2.5)
    dot(d, 18, 36, 4.0, color=GOLD)
    dot(d, 31, 22, 4.0, color=GOLD)
    dot(d, 46, 36, 4.0, color=GOLD)


def revolve_boss_icon(d):
    # Ось вращения посередине
    dashed_line(d, (32, 7), (32, 57), color=GOLD, width=2.8, dash=5.0, gap=3.0)
    # Тело вращения (усечённый конус/ваза)
    body = [(21, 17), (43, 17), (48, 43), (16, 43)]
    d.polygon(sp(body), fill=FACE_LEFT)
    d.ellipse((s(21), s(13), s(43), s(21)), fill=FACE_TOP, outline=LINE, width=s(2.8))
    d.arc((s(16), s(38), s(48), s(48)), start=0, end=180, fill=LINE, width=s(2.8))
    d.line((s(21), s(17), s(16), s(43)), fill=LINE, width=s(2.8))
    d.line((s(43), s(17), s(48), s(43)), fill=LINE, width=s(2.8))
    # Круговая стрелка вращения внизу
    d.arc((s(13), s(44), s(51), s(57)), start=10, end=170, fill=CYAN, width=s(3.2))
    d.polygon(sp([(53, 50), (44, 46), (45, 55)]), fill=CYAN)


def extrude_boss_icon(d):
    # Нижний изометрический параллелепипед, стрелка вверх
    top = [(32, 23), (53, 33), (32, 43), (11, 33)]
    left = [(11, 33), (32, 43), (32, 56), (11, 46)]
    right = [(32, 43), (53, 33), (53, 46), (32, 56)]
    d.polygon(sp(left), fill=FACE_LEFT)
    d.polygon(sp(right), fill=FACE_RIGHT)
    d.polygon(sp(top), fill=FACE_TOP)
    poly_line(d, top, color=LINE, width=2.8, closed=True)
    poly_line(d, left, color=LINE, width=2.8, closed=True)
    poly_line(d, right, color=LINE, width=2.8, closed=True)
    arrow(d, (32, 31), (32, 8), color=CYAN, width=4.6, head=11.0)


def extrude_cut_icon(d):
    # Изометрический блок с вырезом (прямоугольный карман сверху) и стрелка вниз
    top = [(32, 16), (54, 27), (32, 38), (10, 27)]
    left = [(10, 27), (32, 38), (32, 55), (10, 44)]
    right = [(32, 38), (54, 27), (54, 44), (32, 55)]
    hole = [(32, 21), (44, 27), (32, 33), (20, 27)]
    d.polygon(sp(left), fill=FACE_LEFT)
    d.polygon(sp(right), fill=FACE_RIGHT)
    d.polygon(sp(top), fill=FACE_TOP)
    d.polygon(sp(hole), fill=(24, 34, 52, 235))
    poly_line(d, top, color=LINE, width=2.8, closed=True)
    poly_line(d, left, color=LINE, width=2.8, closed=True)
    poly_line(d, right, color=LINE, width=2.8, closed=True)
    poly_line(d, hole, color=GOLD, width=2.4, closed=True)
    arrow(d, (32, 7), (32, 29), color=RED, width=4.6, head=10.5)


# --- 3.5. 3D Скругление и 3D Фаска (максимально различимы по форме и акценту!) ---
def fillet_icon(d):
    # Крупный 3D-угол в изометрии с ОГРОМНЫМ радиусом скругления и пунктирным исходным ребром —
    # кривизна занимает почти всю переднюю часть детали и сразу бросается в глаза.
    def qbez(p0, pc, p2, steps=18):
        res = []
        for i in range(steps + 1):
            t = i / steps
            mt = 1.0 - t
            res.append((mt * mt * p0[0] + 2 * mt * t * pc[0] + t * t * p2[0],
                        mt * mt * p0[1] + 2 * mt * t * pc[1] + t * t * p2[1]))
        return res

    # Большая дуга радиуса R: от верхней полки (26, 12) к нижней части (8, 42) с сильным изгибом наружу
    l_arc = qbez((26, 12), (9, 15), (8, 40))
    r_arc = qbez((52, 20), (35, 23), (34, 48))

    top_flat = [(35, 9), (56, 16), (52, 20), (26, 12)]
    front_low = [(8, 40), (34, 48), (34, 58), (8, 50)]
    right_side = r_arc + [(34, 58), (56, 46), (56, 16), (52, 20)]
    fillet_band = l_arc + list(reversed(r_arc))

    d.polygon(sp(front_low), fill=FACE_LEFT)
    d.polygon(sp(right_side), fill=FACE_RIGHT)
    d.polygon(sp(top_flat), fill=FACE_TOP)
    d.polygon(sp(fillet_band), fill=GOLD_FILL)

    # Дуговые блики по радиусной ленте для объёмного ощущения кривизны
    for frac, alpha in [(0.33, 175), (0.66, 225)]:
        idx = int(round(frac * (len(l_arc) - 1)))
        d.line((s(l_arc[idx][0]), s(l_arc[idx][1]), s(r_arc[idx][0]), s(r_arc[idx][1])),
               fill=(255, 238, 175, alpha), width=s(1.9))

    # Пунктирный исходный острый угол снаружи радиуса (как в 2D скруглении, чтобы была видна величина скругления)
    dashed_line(d, (26, 12), (8, 18), color=LINE_SOFT, width=2.0, dash=3.2, gap=2.4)
    dashed_line(d, (8, 18), (8, 40), color=LINE_SOFT, width=2.0, dash=3.2, gap=2.4)
    dashed_line(d, (8, 18), (34, 26), color=LINE_SOFT, width=1.8, dash=3.0, gap=2.5)

    poly_line(d, top_flat, color=LINE, width=2.5, closed=True)
    poly_line(d, front_low, color=LINE, width=2.5, closed=True)
    poly_line(d, right_side, color=LINE, width=2.5, closed=True)
    poly_line(d, l_arc, color=GOLD, width=4.2)
    poly_line(d, r_arc, color=GOLD, width=4.2)


def chamfer_icon(d):
    # Точно такой же ракурс, но с ЧЁТКИМ ПЛОСКИМ ПРЯМЫМ СРЕЗОМ 45° и пунктирным исходным углом.
    top_flat = [(35, 9), (56, 16), (50, 21), (24, 13)]
    chamfer_band = [(24, 13), (50, 21), (34, 45), (8, 37)]
    front_low = [(8, 37), (34, 45), (34, 58), (8, 50)]
    right_side = [(50, 21), (56, 16), (56, 46), (34, 58), (34, 45)]

    d.polygon(sp(front_low), fill=FACE_LEFT)
    d.polygon(sp(right_side), fill=FACE_RIGHT)
    d.polygon(sp(top_flat), fill=FACE_TOP)
    d.polygon(sp(chamfer_band), fill=MINT_FILL)

    dashed_line(d, (24, 13), (8, 18), color=LINE_SOFT, width=2.0, dash=3.2, gap=2.4)
    dashed_line(d, (8, 18), (8, 37), color=LINE_SOFT, width=2.0, dash=3.2, gap=2.4)

    poly_line(d, top_flat, color=LINE, width=2.5, closed=True)
    poly_line(d, front_low, color=LINE, width=2.5, closed=True)
    poly_line(d, right_side, color=LINE, width=2.5, closed=True)
    poly_line(d, chamfer_band, color=MINT, width=3.6, closed=True)


def bool_union_icon(d):
    # Сложение двух объектов в единый голубой силуэт (квадрат + пересекающийся круг)
    d.rectangle((s(10), s(20), s(40), s(50)), fill=CYAN_FILL)
    d.ellipse((s(24), s(10), s(54), s(40)), fill=CYAN_FILL)
    # Внешний контур без внутренних разделительных линий
    d.arc((s(24), s(10), s(54), s(40)), start=180, end=90, fill=CYAN, width=s(3.4))
    d.line((s(10), s(20), s(25), s(20)), fill=CYAN, width=s(3.4))
    d.line((s(10), s(20), s(10), s(50)), fill=CYAN, width=s(3.4))
    d.line((s(10), s(50), s(40), s(50)), fill=CYAN, width=s(3.4))
    d.line((s(40), s(50), s(40), s(40)), fill=CYAN, width=s(3.4))


def bool_subtract_icon(d):
    # Вычитание: основной квадрат с вырезанной круглой выемкой и пунктир вычитаемого круга
    # Рисуем квадрат, затем «вырезаем» круг фоновым цветом
    d.rectangle((s(10), s(20), s(42), s(52)), fill=CYAN_FILL)
    d.ellipse((s(24), s(10), s(54), s(40)), fill=(0, 0, 0, 0))
    # Пунктирный круг инструмента
    pts = []
    for k in range(25):
        ang = k / 24.0 * 2.0 * math.pi
        pts.append((39 + 15 * math.cos(ang), 25 + 15 * math.sin(ang)))
    for k in range(0, len(pts) - 1, 2):
        d.line((s(pts[k][0]), s(pts[k][1]), s(pts[k + 1][0]), s(pts[k + 1][1])), fill=GOLD, width=s(2.4))
    # Контур оставшейся части
    d.line((s(10), s(20), s(25), s(20)), fill=LINE, width=s(3.2))
    d.line((s(10), s(20), s(10), s(52)), fill=LINE, width=s(3.2))
    d.line((s(10), s(52), s(42), s(52)), fill=LINE, width=s(3.2))
    d.line((s(42), s(52), s(42), s(40)), fill=LINE, width=s(3.2))
    d.arc((s(24), s(10), s(54), s(40)), start=90, end=200, fill=GOLD, width=s(3.2))


def bool_intersect_icon(d):
    # Пересечение: пунктирные квадрат и круг, ярко закрашена только их общая область
    img_sq = Image.new('L', (SIZE * K, SIZE * K), 0)
    ds = ImageDraw.Draw(img_sq)
    ds.rectangle((s(10), s(20), s(42), s(52)), fill=255)
    img_ci = Image.new('L', (SIZE * K, SIZE * K), 0)
    dc = ImageDraw.Draw(img_ci)
    dc.ellipse((s(24), s(10), s(54), s(40)), fill=255)
    from PIL import ImageChops
    inter_mask = ImageChops.darker(img_sq, img_ci)
    fill_layer = Image.new('RGBA', (SIZE * K, SIZE * K), MINT_FILL)
    d._image.paste(fill_layer, (0, 0), inter_mask)

    sq = [(10, 20), (42, 20), (42, 52), (10, 52)]
    for i in range(4):
        dashed_line(d, sq[i], sq[(i + 1) % 4], color=LINE_SOFT, width=2.2, dash=3.5, gap=2.8)
    pts = []
    for k in range(25):
        ang = k / 24.0 * 2.0 * math.pi
        pts.append((39 + 15 * math.cos(ang), 25 + 15 * math.sin(ang)))
    for k in range(0, len(pts) - 1, 2):
        d.line((s(pts[k][0]), s(pts[k][1]), s(pts[k + 1][0]), s(pts[k + 1][1])), fill=LINE_SOFT, width=s(2.2))
    # Яркая обводка пересечения
    d.line((s(25), s(20), s(42), s(20)), fill=MINT, width=s(3.4))
    d.line((s(42), s(20), s(42), s(39)), fill=MINT, width=s(3.4))
    d.arc((s(24), s(10), s(54), s(40)), start=90, end=200, fill=MINT, width=s(3.4))


def helix_icon(d):
    # Осевая линия в центре + базовая окружность снизу + 3D витки спирали
    dashed_line(d, (32, 7), (32, 57), color=GOLD, width=2.2, dash=4.2, gap=3.2)
    # Базовая окружность внизу (пунктирный эллипс)
    d.arc((s(15), s(44), s(49), s(56)), start=0, end=360, fill=LINE_SOFT, width=s(2.0))
    # 2.5 витка спирали (задние полудуги — приглушённые, передние — яркие)
    turns = 2.5
    steps = 120
    back_runs = []
    front_runs = []
    cur_pts = []
    cur_front = None
    for i in range(steps + 1):
        t = i / steps
        ang = t * turns * 2.0 * math.pi
        x = 32.0 + 16.0 * math.cos(ang)
        y = 50.0 - t * 38.0 + 5.5 * math.sin(ang)
        is_front = math.sin(ang) >= 0.0
        if cur_front is None or is_front == cur_front:
            cur_pts.append((x, y))
            cur_front = is_front
        else:
            cur_pts.append((x, y))
            (front_runs if cur_front else back_runs).append(cur_pts)
            cur_pts = [(x, y)]
            cur_front = is_front
    if len(cur_pts) > 1:
        (front_runs if cur_front else back_runs).append(cur_pts)
    for run in back_runs:
        poly_line(d, run, color=(105, 165, 225, 190), width=4.4)
    for run in front_runs:
        poly_line(d, run, color=(30, 50, 80, 235), width=6.2)
        poly_line(d, run, color=CYAN, width=4.2)


def sweep_icon(d):
    # Изогнутая объёмная трубка/профиль вдоль пунктирной S-образной траектории
    spine = []
    steps = 40
    for i in range(steps + 1):
        t = i / steps
        x = 16.0 + 32.0 * (3 * t * t - 2 * t * t * t)
        y = 48.0 - 34.0 * t - 4.0 * math.sin(math.pi * t)
        spine.append((x, y))
    # Объёмная форма вдоль траектории
    poly_line(d, spine, color=(35, 85, 145, 220), width=14.0)
    poly_line(d, spine, color=CYAN_FILL, width=10.5)
    # Боковые контуры тела
    left_edge, right_edge = [], []
    for i, (px, py) in enumerate(spine):
        nx, ny = (spine[min(i + 1, steps)][0] - spine[max(i - 1, 0)][0],
                  spine[min(i + 1, steps)][1] - spine[max(i - 1, 0)][1])
        ln = math.hypot(nx, ny) or 1.0
        ox, oy = -ny / ln * 6.5, nx / ln * 6.5
        left_edge.append((px + ox, py + oy))
        right_edge.append((px - ox, py - oy))
    poly_line(d, left_edge, color=LINE, width=2.4)
    poly_line(d, right_edge, color=LINE, width=2.4)
    # Направляющая траектория пунктиром поверх
    for k in range(0, len(spine) - 2, 4):
        d.line((s(spine[k][0]), s(spine[k][1]), s(spine[k + 2][0]), s(spine[k + 2][1])), fill=GOLD, width=s(2.4))
    # Стартовый и конечный эллипсы сечения
    d.ellipse((s(9.5), s(43.5), s(22.5), s(52.5)), fill=FACE_TOP, outline=CYAN, width=s(2.6))
    d.ellipse((s(41.5), s(9.5), s(54.5), s(18.5)), fill=FACE_TOP, outline=LINE, width=s(2.4))


# --- 3.6. Кубики видов и режимов отображения ---
CUBE_T = (32, 10)
CUBE_TL = (12, 21)
CUBE_TR = (52, 21)
CUBE_C = (32, 32)
CUBE_BL = (12, 43)
CUBE_BR = (52, 43)
CUBE_B = (32, 54)
CUBE_BACK = (32, 32)  # задний нижний угол за центром совпадает в изометрии, чуть сдвинем для каркаса


def draw_cube(d, top=None, left=None, right=None, edge=LINE):
    if top:
        d.polygon(sp([CUBE_T, CUBE_TR, CUBE_C, CUBE_TL]), fill=top)
    if left:
        d.polygon(sp([CUBE_TL, CUBE_C, CUBE_B, CUBE_BL]), fill=left)
    if right:
        d.polygon(sp([CUBE_C, CUBE_TR, CUBE_BR, CUBE_B]), fill=right)
    # Внешний шестиугольник
    poly_line(d, [CUBE_T, CUBE_TR, CUBE_BR, CUBE_B, CUBE_BL, CUBE_TL], color=edge, width=2.8, closed=True)
    # Три передних внутренних ребра
    for p in [CUBE_TL, CUBE_TR, CUBE_B]:
        d.line((s(CUBE_C[0]), s(CUBE_C[1]), s(p[0]), s(p[1])), fill=edge, width=s(2.6))


def view_iso_icon(d):
    draw_cube(d, top=FACE_TOP, left=FACE_LEFT, right=FACE_RIGHT)


def view_front_icon(d):
    draw_cube(d, top=(50, 75, 110, 45), left=CYAN_FILL, right=(40, 60, 90, 45))
    poly_line(d, [CUBE_TL, CUBE_C, CUBE_B, CUBE_BL], color=CYAN, width=3.4, closed=True)


def view_top_icon(d):
    draw_cube(d, top=CYAN_FILL, left=(40, 60, 90, 45), right=(40, 60, 90, 45))
    poly_line(d, [CUBE_T, CUBE_TR, CUBE_C, CUBE_TL], color=CYAN, width=3.4, closed=True)


def view_right_icon(d):
    draw_cube(d, top=(50, 75, 110, 45), left=(40, 60, 90, 45), right=CYAN_FILL)
    poly_line(d, [CUBE_C, CUBE_TR, CUBE_BR, CUBE_B], color=CYAN, width=3.4, closed=True)


def solid_view_icon(d):
    draw_cube(d, top=(120, 185, 245, 225), left=(75, 138, 208, 225), right=(48, 96, 160, 225), edge=(225, 240, 255, 255))


def wireframe_icon(d):
    # Слегка повернутый каркасный куб, чтобы переднее и заднее ребра не сливались
    f = [(15, 22), (41, 22), (41, 48), (15, 48)]
    b = [(25, 13), (51, 13), (51, 39), (25, 39)]
    # Задние скрытые рёбра
    dashed_line(d, b[0], b[3], color=LINE_SOFT, width=2.2, dash=3.5, gap=2.5)
    dashed_line(d, b[3], b[2], color=LINE_SOFT, width=2.2, dash=3.5, gap=2.5)
    dashed_line(d, f[3], b[3], color=LINE_SOFT, width=2.2, dash=3.5, gap=2.5)
    # Видимые рёбра
    poly_line(d, f, color=LINE, width=2.8, closed=True)
    poly_line(d, [b[3], b[0], b[1], b[2]], color=LINE, width=2.6)
    for i in (0, 1, 2):
        d.line((s(f[i][0]), s(f[i][1]), s(b[i][0]), s(b[i][1])), fill=LINE, width=s(2.6))


for icon_name, fn in [
    ('line', line_icon),
    ('rect', rect_icon),
    ('circle', circle_icon),
    ('arc', arc_icon),
    ('arc_center', arc_center_icon),
    ('bezier', bezier_icon),
    ('trim', trim_icon),
    ('regions', regions_icon),
    ('image_bg', image_bg_icon),
    ('import_svg', import_svg_icon),
    ('corner_fillet', corner_fillet_icon),
    ('corner_chamfer', corner_chamfer_icon),
    ('rotate', rotate_icon),
    ('datum_plane', datum_plane_icon),
    ('revolve_boss', revolve_boss_icon),
    ('helix', helix_icon),
    ('sweep', sweep_icon),
    ('extrude_boss', extrude_boss_icon),
    ('extrude_cut', extrude_cut_icon),
    ('fillet', fillet_icon),
    ('chamfer', chamfer_icon),
    ('bool_union', bool_union_icon),
    ('bool_subtract', bool_subtract_icon),
    ('bool_intersect', bool_intersect_icon),
    ('view_iso', view_iso_icon),
    ('view_front', view_front_icon),
    ('view_top', view_top_icon),
    ('view_right', view_right_icon),
    ('solid_view', solid_view_icon),
    ('wireframe', wireframe_icon),
]:
    drawn(icon_name, fn)

# 3б. «Сохранить как»: значок «сохранить» с карандашом в правом нижнем углу.
save_as = Image.open('%s/save_file.png' % OUT).convert('RGBA')
badge = Image.new('RGBA', (SIZE * K, SIZE * K), (0, 0, 0, 0))
bd = ImageDraw.Draw(badge)
bd.ellipse((int(33 * K), int(33 * K), int(63 * K), int(63 * K)), fill=(18, 24, 36, 255), outline=DOT, width=int(2 * K))
bd.line((int(41 * K), int(55 * K), int(55 * K), int(41 * K)), fill=(255, 255, 255, 255), width=int(5 * K))
bd.polygon([(int(38 * K), int(58 * K)), (int(40 * K), int(52 * K)), (int(44 * K), int(56 * K))], fill=DOT)
save_as.alpha_composite(badge.resize((SIZE, SIZE), Image.LANCZOS))
save_as.save('%s/save_as.png' % OUT)

# 4. Иконка приложения.
Image.open('in/05_axis_cube.png').convert('RGBA').resize((256, 256), Image.LANCZOS).save('assets/app_icon.png')

# Контрольный лист.
names = sorted(f[:-4] for f in os.listdir(OUT))
print(len(names), ' '.join(names))
cols = 10
check = Image.new('RGBA', (cols * 72, ((len(names) + cols - 1) // cols) * 72), (40, 44, 52, 255))
for i, n in enumerate(names):
    check.alpha_composite(Image.open('%s/%s.png' % (OUT, n)), ((i % cols) * 72 + 4, (i // cols) * 72 + 4))
if len(sys.argv) > 1:
    os.makedirs(sys.argv[1], exist_ok=True)
    check.resize((check.width * 2, check.height * 2), Image.LANCZOS).save(os.path.join(sys.argv[1], 'check_icons.png'))
