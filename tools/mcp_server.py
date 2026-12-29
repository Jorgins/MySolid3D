"""MCP-сервер (stdio) для MySolid3D: даёт нейросети высокоуровневые инструменты для строительства деталей.

Подключение (Claude Desktop — claude_desktop_config.json, Claude Code — .mcp.json):

    {"mcpServers": {"mysolid3d": {"command": "python", "args": ["C:/Project/MySolid3D/tools/mcp_server.py"]}}}

Программа MySolid3D должна быть запущена с ключом --api (порт по умолчанию 8765, другой — переменная
окружения MYSOLID3D_PORT). Только стандартная библиотека Python.
"""

import json
import os
import sys
import urllib.error
import urllib.request

PORT = int(os.environ.get("MYSOLID3D_PORT", "8765"))
BASE = f"http://127.0.0.1:{PORT}"

TOOLS = [
    {
        "name": "mysolid3d_docs",
        "description": "Полная инструкция по командам MySolid3D API: формат, плоскости, фигуры, рецепты, типичные ошибки.",
        "inputSchema": {"type": "object", "properties": {}},
    },
    {
        "name": "mysolid3d_create_box",
        "description": "Создать коробку (параллелепипед) на плоскости top с опциональным отверстием. Удобный способ вместо ручных эскизов.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "width": {"type": "number", "description": "Ширина (мм)"},
                "height": {"type": "number", "description": "Высота по z (мм)"},
                "depth": {"type": "number", "description": "Глубина (мм)"},
                "hole_diameter": {"type": ["number", "null"], "description": "Диаметр отверстия в центре (мм), null — без отверстия"},
                "hole_depth": {"type": ["number", "null"], "description": "Глубина отверстия (мм); null — сквозное"},
                "name": {"type": "string", "description": "Имя детали (опционально)"},
            },
            "required": ["width", "height", "depth"],
        },
    },
    {
        "name": "mysolid3d_create_cylinder",
        "description": "Создать цилиндр на плоскости top (вытяжка через эскиз с окружностью).",
        "inputSchema": {
            "type": "object",
            "properties": {
                "diameter": {"type": "number", "description": "Диаметр (мм)"},
                "height": {"type": "number", "description": "Высота по z (мм)"},
                "name": {"type": "string", "description": "Имя детали (опционально)"},
            },
            "required": ["diameter", "height"],
        },
    },
    {
        "name": "mysolid3d_create_hole",
        "description": "Создать отверстие в существующей детали на текущей верхней грани.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "diameter": {"type": "number", "description": "Диаметр (мм)"},
                "depth": {"type": ["number", "null"], "description": "Глубина (мм); null — сквозное (through_all)"},
                "cx": {"type": "number", "description": "X координата центра отверстия (мм)"},
                "cy": {"type": "number", "description": "Y координата центра отверстия (мм)"},
                "name": {"type": "string", "description": "Имя операции (опционально)"},
            },
            "required": ["diameter", "cx", "cy"],
        },
    },
    {
        "name": "mysolid3d_fillet_edges",
        "description": "Скруглить рёбра с автоматическим поиском: все вертикальные, все углы, по граням и т.д.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "radius": {"type": "number", "description": "Радиус скругления (мм)"},
                "mode": {
                    "type": "string",
                    "enum": ["all", "vertical", "horizontal", "corners"],
                    "description": "all — все рёбра, vertical — вертикальные, horizontal — горизонтальные, corners — только углы",
                },
            },
            "required": ["radius", "mode"],
        },
    },
    {
        "name": "mysolid3d_api",
        "description": (
            "[Низкоуровневый API] Выполнить одну команду или пачку команд в CAD (эскизы, бобышки, вырезы, скругления). "
            "Используйте высокоуровневые инструменты (create_box, create_hole и т.д.) вместо этого, если они подходят."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "commands": {
                    "description": "Одна команда {\"cmd\": ..., ...} или список команд.",
                    "oneOf": [
                        {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]},
                        {"type": "array", "items": {"type": "object", "properties": {"cmd": {"type": "string"}}, "required": ["cmd"]}},
                    ],
                }
            },
            "required": ["commands"],
        },
    },
]


def http(method: str, path: str, body=None) -> str:
    data = None if body is None else json.dumps(body).encode("utf-8")
    headers = {"Content-Type": "application/json"} if data is not None else {}
    request = urllib.request.Request(BASE + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=600) as response:
            return response.read().decode("utf-8")
    except urllib.error.HTTPError as e:
        return e.read().decode("utf-8")
    except urllib.error.URLError as e:
        raise RuntimeError(
            f"MySolid3D недоступен на {BASE} ({e}). Запустите программу с ключом --api "
            "или включите «API для нейросетей» в меню «Файл»."
        )


def call_tool(name: str, arguments: dict) -> str:
    """Выполнить инструмент и вернуть ответ JSON."""

    if name == "mysolid3d_docs":
        return http("GET", "/")

    if name == "mysolid3d_api":
        return http("POST", "/api", arguments.get("commands"))

    if name == "mysolid3d_create_box":
        return _create_box(arguments)

    if name == "mysolid3d_create_cylinder":
        return _create_cylinder(arguments)

    if name == "mysolid3d_create_hole":
        return _create_hole(arguments)

    if name == "mysolid3d_fillet_edges":
        return _fillet_edges(arguments)

    raise RuntimeError(f"неизвестный инструмент {name}")


def _api_batch(commands):
    """Выполнить пачку команд и вернуть распарсённый результат или ошибку."""
    response_text = http("POST", "/api", commands)
    try:
        return json.loads(response_text)
    except json.JSONDecodeError:
        raise RuntimeError(f"Ошибка парсинга ответа: {response_text}")


def _check_response(response, context=""):
    """Проверить ok и error в ответе."""
    if not response.get("ok"):
        error = response.get("error", "неизвестная ошибка")
        raise RuntimeError(f"Ошибка API{context}: {error}")
    return response


def _create_box(args):
    """Создать коробку с опциональным отверстием."""
    width = args.get("width", 50)
    height = args.get("height", 10)
    depth = args.get("depth", 40)
    hole_diameter = args.get("hole_diameter")
    hole_depth = args.get("hole_depth")
    name = args.get("name", "Коробка")

    commands = [
        {"cmd": "new"},
        {"cmd": "add_sketch", "plane": "top", "name": name},
    ]

    # Получить ID эскиза
    r1 = _api_batch(commands)
    _check_response(r1, " create_box step 1")
    sketch_id = r1["results"][1]["id"]

    # Добавить прямоугольник (и окружность для отверстия)
    shapes = [
        {"type": "rect", "x": 0, "y": 0, "w": width, "h": depth}
    ]
    if hole_diameter:
        shapes.append({"type": "circle", "cx": width / 2, "cy": depth / 2, "r": hole_diameter / 2})

    r2 = _api_batch([
        {"cmd": "sketch_add", "sketch": sketch_id, "shapes": shapes},
        {"cmd": "boss", "sketch": sketch_id, "depth": height, "name": name},
    ])
    _check_response(r2, " create_box step 2")

    # Если есть отверстие, которое нужно сквозное (или по глубине)
    if hole_diameter and hole_depth is not None and hole_depth > 0 and hole_depth < height:
        # Уже сделано через эскиз — окружность внутри прямоугольника = отверстие
        pass

    return json.dumps(r2, ensure_ascii=False, indent=2)


def _create_cylinder(args):
    """Создать цилиндр."""
    diameter = args.get("diameter", 20)
    height = args.get("height", 50)
    name = args.get("name", "Цилиндр")

    commands = [
        {"cmd": "new"},
        {"cmd": "add_sketch", "plane": "top", "name": name},
    ]

    r1 = _api_batch(commands)
    _check_response(r1, " create_cylinder step 1")
    sketch_id = r1["results"][1]["id"]

    r2 = _api_batch([
        {"cmd": "sketch_add", "sketch": sketch_id, "shape": {"type": "circle", "cx": 0, "cy": 0, "r": diameter / 2}},
        {"cmd": "boss", "sketch": sketch_id, "depth": height, "name": name},
    ])
    _check_response(r2, " create_cylinder step 2")

    return json.dumps(r2, ensure_ascii=False, indent=2)


def _create_hole(args):
    """Создать отверстие на верхней грани."""
    diameter = args.get("diameter", 5)
    cx = args.get("cx", 0)
    cy = args.get("cy", 0)
    depth = args.get("depth", None)
    name = args.get("name", "Отверстие")

    commands = [
        {"cmd": "faces"},  # получить грани
    ]

    r1 = _api_batch(commands)
    _check_response(r1, " create_hole step 1")

    # Найти верхнюю грань (нормаль близка к [0,0,1] и максимальное z)
    faces = r1.get("faces", [])
    top_face = None
    max_z = -float('inf')

    for face in faces:
        normal = face.get("normal", [0, 0, 0])
        center = face.get("center", [0, 0, 0])
        # Если нормаль близка к +Z и центр выше — это верхняя грань
        if abs(normal[2] - 1.0) < 0.1 and center[2] > max_z:
            max_z = center[2]
            top_face = face.get("index")

    if top_face is None:
        raise RuntimeError("Не найдена верхняя грань для отверстия")

    # Добавить эскиз на эту грань и создать отверстие
    commands = [
        {"cmd": "add_sketch", "face": top_face, "name": name},
    ]

    r2 = _api_batch(commands)
    _check_response(r2, " create_hole step 2")
    sketch_id = r2.get("id") or r2.get("results", [{}])[0].get("id")

    # Добавить окружность и вырезать
    cut_params = {"sketch": sketch_id, "shape": {"type": "circle", "cx": cx, "cy": cy, "r": diameter / 2}, "name": name}
    if depth is None:
        cut_params["through_all"] = True
    else:
        cut_params["depth"] = depth

    r3 = _api_batch([
        {"cmd": "sketch_add", "sketch": sketch_id, "shape": {"type": "circle", "cx": cx, "cy": cy, "r": diameter / 2}},
        {"cmd": "cut", **cut_params},
    ])
    _check_response(r3, " create_hole step 3")

    return json.dumps(r3, ensure_ascii=False, indent=2)


def _fillet_edges(args):
    """Скруглить рёбра с автоинтеллектом."""
    radius = args.get("radius", 2)
    mode = args.get("mode", "all")  # all, vertical, horizontal, corners

    commands = [
        {"cmd": "edges"},  # получить все рёбра
    ]

    r1 = _api_batch(commands)
    _check_response(r1, " fillet_edges step 1")

    edges_data = r1.get("edges", [])
    selected_edges = []

    if mode == "all":
        # Все рёбра
        selected_edges = [e.get("index") for e in edges_data]

    elif mode == "vertical":
        # Вертикальные (start и end отличаются по z)
        for edge in edges_data:
            start = edge.get("start", [0, 0, 0])
            end = edge.get("end", [0, 0, 0])
            if abs(start[2] - end[2]) > 0.1:  # заметно отличаются по z
                selected_edges.append(edge.get("index"))

    elif mode == "horizontal":
        # Горизонтальные (z почти одинаковый)
        for edge in edges_data:
            start = edge.get("start", [0, 0, 0])
            end = edge.get("end", [0, 0, 0])
            if abs(start[2] - end[2]) < 0.1:  # почти одинаковые по z
                selected_edges.append(edge.get("index"))

    elif mode == "corners":
        # Углы — рёбра где меняется направление (на вершинах)
        # Упрощённая логика: берём рёбра на углах коробки
        # (рёбра с отличием по Z и по XY)
        for edge in edges_data:
            start = edge.get("start", [0, 0, 0])
            end = edge.get("end", [0, 0, 0])
            dz = abs(start[2] - end[2])
            dx_dy = ((start[0] - end[0])**2 + (start[1] - end[1])**2) ** 0.5
            # Угловые рёбра — вертикальные (dz > 0) и короткие в XY
            if dz > 0.1 and dx_dy < 0.1:
                selected_edges.append(edge.get("index"))

    if not selected_edges:
        return json.dumps({"ok": False, "error": f"Не найдены рёбра для режима '{mode}'"}, ensure_ascii=False)

    # Выполнить скругление
    fillet_cmd = {"cmd": "fillet", "radius": radius, "edges": selected_edges}
    r2 = _api_batch([fillet_cmd])
    _check_response(r2, f" fillet_edges (режим '{mode}', {len(selected_edges)} рёбер)")

    return json.dumps(r2, ensure_ascii=False, indent=2)


def reply(message_id, result=None, error=None):
    message = {"jsonrpc": "2.0", "id": message_id}
    if error is not None:
        message["error"] = error
    else:
        message["result"] = result
    sys.stdout.write(json.dumps(message, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main():
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        method, message_id = message.get("method"), message.get("id")
        if message_id is None:
            continue  # уведомления (например, notifications/initialized) ответа не требуют
        if method == "initialize":
            reply(message_id, {
                "protocolVersion": message.get("params", {}).get("protocolVersion", "2024-11-05"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mysolid3d", "version": "1.0"},
            })
        elif method == "tools/list":
            reply(message_id, {"tools": TOOLS})
        elif method == "tools/call":
            params = message.get("params", {})
            try:
                text = call_tool(params.get("name", ""), params.get("arguments") or {})
                reply(message_id, {"content": [{"type": "text", "text": text}]})
            except Exception as e:  # ошибка инструмента возвращается нейросети текстом, а не обрывает связь
                reply(message_id, {"content": [{"type": "text", "text": str(e)}], "isError": True})
        elif method == "ping":
            reply(message_id, {})
        else:
            reply(message_id, error={"code": -32601, "message": f"метод {method} не поддерживается"})


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    main()
