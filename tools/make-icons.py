#!/usr/bin/env python3
"""Raster icons for the packages, made from app/ui/kcalendar.svg (needs inkscape and Pillow).

Writes packaging/windows/kcalendar.ico (embedded in the .exe by app/build.rs),
packaging/macos/kcalendar.icns (the .app's icon) and packaging/linux/kcalendar.png (the AppImage's
thumbnail, .DirIcon). Run again after changing the SVG.
"""
import pathlib
import subprocess
import tempfile

from PIL import Image

ROOT = pathlib.Path(__file__).resolve().parent.parent
SVG = ROOT / "app/ui/kcalendar.svg"

with tempfile.TemporaryDirectory() as tmp:
    png = pathlib.Path(tmp) / "icon.png"
    subprocess.run(
        ["inkscape", str(SVG), "--export-type=png", f"--export-filename={png}", "-w", "1024", "-h", "1024"],
        check=True,
        capture_output=True,
    )
    big = Image.open(png).convert("RGBA")
    (ROOT / "packaging/windows").mkdir(parents=True, exist_ok=True)
    (ROOT / "packaging/macos").mkdir(parents=True, exist_ok=True)
    big.save(ROOT / "packaging/windows/kcalendar.ico",
             sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    big.save(ROOT / "packaging/macos/kcalendar.icns")
    big.resize((256, 256), Image.LANCZOS).save(ROOT / "packaging/linux/kcalendar.png", optimize=True)
print("packaging/windows/kcalendar.ico, packaging/macos/kcalendar.icns, packaging/linux/kcalendar.png")
