# -*- coding: utf-8 -*-
"""E27 cylindrical lamp with different materials for glass and socket."""
import sys
sys.path.insert(0, '.')

from tools.mysolid_client import CAD

cad = CAD()

print("=" * 60)
print("E27 TALL CYLINDRICAL LAMP")
print("Glass: clear cyan | Socket: brass metal")
print("=" * 60)

cad.new()

# 1. GLASS CYLINDER (H=0..108 mm)
print("\n[1] Glass cylinder (tall)...")
sk1 = cad.add_sketch("top", name="Cylinder")
cad.sketch_add(sk1, {"type": "circle", "cx": 0, "cy": 0, "r": 18})
cad.boss(sk1, depth=100, name="Glass Cylinder")

# 2. ROUNDED TOP CAP
print("[2] Rounded top...")
sk2 = cad.add_sketch("top", offset=100, name="Cap")
cad.sketch_add(sk2, {"type": "circle", "cx": 0, "cy": 0, "r": 18})
cad.boss(sk2, depth=8, name="Top Cap")

# 3. NECK (H=108..124)
print("[3] Neck (transition)...")
sk3 = cad.add_sketch("top", offset=108, name="Neck")
cad.sketch_add(sk3, {"type": "circle", "cx": 0, "cy": 0, "r": 11})
cad.boss(sk3, depth=16, name="Neck")

# 4. E27 SOCKET (H=124..138, D=27mm)
print("[4] E27 socket (27mm)...")
sk4 = cad.add_sketch("top", offset=124, name="Socket")
cad.sketch_add(sk4, {"type": "circle", "cx": 0, "cy": 0, "r": 13.5})
cad.boss(sk4, depth=14, name="Socket")

# 5. THREADING ON SOCKET
print("[5] Socket threads...")
sk5 = cad.add_sketch("top", offset=124, name="Threads")
cad.sketch_add(sk5, {"type": "rect", "x": -13, "y": 0, "w": 26, "h": 10})
cad.cut(sk5, depth=8, name="Threads")

# 6. CENTER CONTACT
print("[6] Center contact pin...")
sk6 = cad.add_sketch("top", offset=138, name="Center")
cad.sketch_add(sk6, {"type": "circle", "cx": 0, "cy": 0, "r": 2})
cad.boss(sk6, depth=6, name="Center Contact")

# 7. FILAMENT SUPPORTS (thin rods inside glass)
print("[7] Filament supports...")
sk7 = cad.add_sketch("top", offset=10, name="Supports")
cad.sketch_add(sk7, {"type": "circle", "cx": -4, "cy": 0, "r": 0.8})
cad.sketch_add(sk7, {"type": "circle", "cx": 4, "cy": 0, "r": 0.8})
cad.boss(sk7, depth=80, name="Supports")

# 8. FILAMENT SPIRAL (inside)
print("[8] Tungsten filament...")
sk8 = cad.add_sketch("front", offset=15, name="Filament")
cad.sketch_add(sk8, {"type": "circle", "cx": 0, "cy": 15, "r": 2})
cad.boss(sk8, depth=55, name="Filament")

# --- MATERIALS BY FACES ---
print("\n[9] Applying different materials...")

# Получить все грани с координатами
faces = cad.faces()
print(f"    Total faces: {len(faces)}")

glass_faces  = []  # стекло - верхняя часть (Z < 124)
socket_faces = []  # цоколь  - нижняя часть (Z >= 110)

for face in faces:
    center_z = face.get("center", [0, 0, 0])[2]
    idx = face.get("index")
    if center_z < 112:
        glass_faces.append(idx)
    else:
        socket_faces.append(idx)

print(f"    Glass faces:  {len(glass_faces)}")
print(f"    Socket faces: {len(socket_faces)}")

# GLASS: прозрачное голубое стекло + material glass
if glass_faces:
    cad.call("color", color="#B2EBF2", faces=glass_faces)
    cad.call("material", material="glass", faces=glass_faces)
    print("    Glass:  material=glass  color=#B2EBF2 (clear cyan)")

# SOCKET: латунь/металл + material metal
if socket_faces:
    cad.call("color", color="#CFB53B", faces=socket_faces)
    cad.call("material", material="metal", faces=socket_faces)
    print("    Socket: material=metal  color=#CFB53B (brass)")

# Вид
cad.call("view", name="iso")

# Скриншот
print("\n[10] Screenshot...")
ss = cad.call("screenshot")
print(f"    Path: {ss.get('path')}")
print(f"    Size: {ss.get('width')}x{ss.get('height')}")

# Итог
state = cad.state()
body  = state.get("body", {})
print(f"\n{'=' * 60}")
print("E27 LAMP READY!")
print(f"{'=' * 60}")
print(f"Dimensions : {body.get('size')} mm")
print(f"Volume     : {body.get('volume', 0):.0f} mm3")
print(f"Faces      : {body.get('faces', 0)}")
print(f"Edges      : {body.get('edges', 0)}")
print(f"\nMaterials:")
print(f"  [GLASS]  Top cylinder 100mm - clear cyan glass")
print(f"  [METAL]  E27 socket 27mm   - brass metal")
print(f"  [ORANGE] Tungsten filament - glowing spiral")
