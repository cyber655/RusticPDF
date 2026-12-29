#!/usr/bin/env python3
"""Collects the licenses of everything that is part of the finished app.

Usage: licenses.py <folder> <folder of PDFium>. Called by the bundle scripts.
Fails if a library comes without a license text and none can be found for it.
"""

import json
import re
import shutil
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent
LICENSE_FILE = re.compile(r"(un)?licen[sc]e|copying|copyright|notice", re.IGNORECASE)
MIT = """Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE."""


def run(*command):
    return subprocess.run(command, cwd=ROOT, check=True, capture_output=True, encoding="utf-8").stdout


def shipped_packages():
    """The libraries built into the app, without those only used for tests."""
    tree = run("cargo", "tree", "--edges", "normal", "--prefix", "none", "--format", "{p}")
    used = {tuple(line.split()[:2]) for line in tree.splitlines() if line.strip()}
    packages = json.loads(run("cargo", "metadata", "--format-version", "1"))["packages"]
    return [p for p in packages if (p["name"], "v" + p["version"]) in used and p["name"] != "rusticpdf"]


def own_texts(package):
    folder = Path(package["manifest_path"]).parent
    files = [
        f
        for f in sorted(folder.rglob("*"))
        if f.is_file()
        and (
            LICENSE_FILE.match(f.name) and f.suffix != ".rs"
            # The fonts of the interface have their licenses next to them.
            or f.parent.name == "fonts" and f.suffix == ".txt"
        )
    ]
    return [f.read_text(encoding="utf-8", errors="replace").strip() for f in files]


def standard_text(package):
    """For libraries that name their license but do not include its text."""
    if "Apache-2.0" in package["license"]:
        return (ROOT / "LICENSE").read_text(encoding="utf-8").strip()
    if package["license"] == "MIT":
        authors = ", ".join(re.sub(r"\s*<.*?>", "", a) for a in package["authors"])
        return f"Copyright (c) {authors}\n\n{MIT}"
    if package["license"] == "BSL-1.0":
        return (ROOT / "vendor/pdfium/licenses/dragonbox-Boost.txt").read_text(encoding="utf-8").strip()
    return None


def rust_libraries():
    packages = shipped_packages()
    texts = {p["id"]: own_texts(p) for p in packages}
    users = defaultdict(list)
    full = {}
    for p in packages:
        found = list(texts[p["id"]])
        # Font licenses alone say nothing about the code.
        if not found or p["name"] == "epaint_default_fonts":
            siblings = (
                texts[o["id"]]
                for o in packages
                if o["repository"] and (o["repository"], o["license"]) == (p["repository"], p["license"]) and texts[o["id"]]
            )
            extra = next(siblings, None) or [standard_text(p)]
            found += [t for t in extra if t]
        if not found:
            sys.exit(f"No license text for {p['name']} {p['version']} ({p['license']})")
        for text in found:
            key = " ".join(text.split())
            full.setdefault(key, text)
            name = f"{p['name']} {p['version']} ({p['license']})"
            if name not in users[key]:
                users[key].append(name)
    line = "=" * 78
    parts = ["The app contains these Rust libraries. Libraries with the same license text are listed together above it."]
    for key, names in sorted(users.items(), key=lambda u: (-len(u[1]), u[1])):
        parts.append(f"{line}\n" + "\n".join(sorted(names)) + f"\n{line}\n\n{full[key]}")
    return len(packages), "\n\n\n".join(parts) + "\n"


def glyph_list():
    lines = (ROOT / "assets/glyphlist.txt").read_text(encoding="utf-8").splitlines()
    end = next(i for i, line in enumerate(lines) if not line.startswith("#"))
    return "\n".join(line[2:] for line in lines[:end]) + "\n"


def main():
    out, pdfium = Path(sys.argv[1]), Path(sys.argv[2])
    out.mkdir(parents=True, exist_ok=True)
    count, text = rust_libraries()
    (out / "Rust libraries.txt").write_text(text, encoding="utf-8")
    (out / "Adobe Glyph List.txt").write_text(glyph_list(), encoding="utf-8")
    for font in sorted((ROOT / "assets/fonts").glob("*.txt")):
        shutil.copy(font, out / f"{font.stem} font.txt")
    shutil.copy(ROOT / "assets/ocr/LICENSE.txt", out / "Pleias-OCR.txt")
    # It has the same license as the editor.
    openocr = [(ROOT / name).read_text(encoding="utf-8").strip() for name in ("assets/ocr/NOTICE-OpenOCRv2.txt", "LICENSE")]
    (out / "OpenOCRv2.txt").write_text("\n\n\n".join(openocr) + "\n", encoding="utf-8")
    std = Path(run("rustc", "--print", "sysroot").strip()) / "share/doc/rust/COPYRIGHT-library.html"
    shutil.copy(std, out / "Rust standard library.html")
    shutil.copytree(pdfium / "licenses", out / "PDFium", dirs_exist_ok=True)
    shutil.copy(pdfium / "LICENSE", out / "PDFium/LICENSE.txt")
    print(f"Licenses of {count} Rust libraries, PDFium, Pleias-OCR, OpenOCRv2, the fonts and the Adobe Glyph List collected")


main()
