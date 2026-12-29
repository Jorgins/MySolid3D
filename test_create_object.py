#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""Create beautiful object with detailed logging"""
import sys
import os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

print("=" * 60)
print("DIAGNOSTICS AND OBJECT CREATION")
print("=" * 60)

print("\n[1] Importing client...")
try:
    from tools.mysolid_client import CAD, CADError
    print("    OK - Client imported")
except Exception as e:
    print(f"    ERROR: {e}")
    sys.exit(1)

print("\n[2] Connecting to API (127.0.0.1:8765)...")
try:
    cad = CAD()
    print("    OK - CAD object created")
except Exception as e:
    print(f"    ERROR: {e}")
    sys.exit(1)

print("\n[3] Checking API availability...")
try:
    state = cad.state()
    if state.get("ok"):
        print("    OK - API responded!")
        print(f"    Current file: {state.get('file', 'not opened')}")
    else:
        print(f"    ERROR: {state.get('error')}")
        sys.exit(1)
except CADError as e:
    print(f"    ERROR: {e}")
    print(f"\n    SOLUTION:")
    print(f"    1. Make sure MySolid3D is running")
    print(f"    2. Enable API: File -> CHECK 'API for neural networks'")
    print(f"    3. Check status bar shows API is running")
    sys.exit(1)
except Exception as e:
    print(f"    ERROR: {e}")
    sys.exit(1)

print("\n[4] Creating beautiful mounting chassis...")

try:
    print("    - New project...")
    cad.new()
    print("      OK")

    print("    - Creating base (box 120x80x15)...")
    sk1 = cad.add_sketch("top", name="Base")
    print(f"      Sketch 1 ID={sk1}")

    cad.sketch_add(sk1, {"type": "rect", "x": 0, "y": 0, "w": 120, "h": 80})
    print("      Rectangle added")

    cad.boss(sk1, depth=15, name="Chassis")
    print("      Boss created")

    print("    - Creating mounting holes...")
    sk2 = cad.add_sketch("top", offset=15, name="Holes")
    print(f"      Sketch 2 ID={sk2}")

    holes = [
        {"type": "circle", "cx": 15, "cy": 15, "r": 3},
        {"type": "circle", "cx": 105, "cy": 15, "r": 3},
        {"type": "circle", "cx": 15, "cy": 65, "r": 3},
        {"type": "circle", "cx": 105, "cy": 65, "r": 3},
        {"type": "circle", "cx": 60, "cy": 40, "r": 6},
    ]
    cad.sketch_add(sk2, *holes)
    print(f"      {len(holes)} holes added")

    cad.cut(sk2, through_all=True, name="Cut holes")
    print("      Holes cut")

    print("    - Filleting edges (radius 3mm)...")
    cad.fillet(radius=3, all=True)
    print("      Edges filleted")

    print("    - Coloring...")
    cad.color(color="#1E90FF")
    cad.material(material="plastic")
    print("      Blue #1E90FF, plastic")

    print("    - Setting view...")
    cad.call("view", name="iso")
    print("      Isometric view set")

except CADError as e:
    print(f"    ERROR: {e}")
    sys.exit(1)
except Exception as e:
    print(f"    ERROR: {e}")
    import traceback
    traceback.print_exc()
    sys.exit(1)

print("\n[5] Model information:")
try:
    state = cad.state()
    body = state.get("body", {})
    print(f"    Size: {body.get('size')} mm")
    print(f"    Volume: {body.get('volume', 0):.0f} mm3")
    print(f"    Faces: {body.get('faces', 0)}")
    print(f"    Edges: {body.get('edges', 0)}")
    print(f"    Features: {len(state.get('features', []))}")
except Exception as e:
    print(f"    ERROR: {e}")

print("\n" + "=" * 60)
print("SUCCESS! Beautiful chassis created in window!")
print("=" * 60)
