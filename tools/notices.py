"""Write THIRD-PARTY-NOTICES.txt from the exact library versions in Cargo.lock.

Run from the repository root, in PowerShell, after changing dependencies:
    python tools/notices.py
Stops with an error if a library has a licence that has not been reviewed.
"""
import html
import json
import re
import subprocess
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
# Licences that allow use in a paid, closed product.
ALLOWED = {"MIT", "MIT-0", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "0BSD",
           "CC0-1.0", "Unlicense", "Unicode-3.0", "BSL-1.0", "MPL-2.0"}
FILES = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright)", re.I)
# Words that show the standard text of a licence is present.
PROOF = {"MIT": "Permission is hereby granted, free of charge", "BSD-3-Clause": "Neither the name", "MPL-2.0": "Mozilla Public License Version 2.0"}
WEBVIEW2 = """Copyright (C) Microsoft Corporation. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

   * Redistributions of source code must retain the above copyright notice, this
     list of conditions and the following disclaimer.
   * Redistributions in binary form must reproduce the above copyright notice,
     this list of conditions and the following disclaimer in the documentation
     and/or other materials provided with the distribution.
   * The name of Microsoft Corporation, or the names of its contributors may not
     be used to endorse or promote products derived from this software without
     specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON
ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE."""


def run(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, encoding="utf-8").stdout


def acceptable(expression):
    """True if every AND part offers at least one allowed licence."""
    parts = re.split(r"\s+AND\s+", expression.replace("/", " OR ").replace("(", "").replace(")", ""))
    return all(any(alt.strip() in ALLOWED for alt in re.split(r"\s+OR\s+", part)) for part in parts)


texts = {}


def add(label, body):
    """Keep each different text once, with every library it applies to."""
    body = body.replace("\ufeff", "").replace("\r\n", "\n").strip()
    entry = texts.setdefault(" ".join(body.split()), (body, []))
    if body and label not in entry[1]:
        entry[1].append(label)


# ---------- the Rust standard library, which is part of every Rust program ----------
sysroot = Path(run("rustc", "--print", "sysroot").strip())
docs = sysroot / "share/doc/rust"
page = (docs / "COPYRIGHT-library.html").read_text(encoding="utf-8")
intree, outside = page.split('<h2 id="out-of-tree-dependencies">')
owners = sorted({html.unescape(c).strip() for c in re.findall(r"<b>Copyright:</b>(.*?)</p>", intree)})
for name in ("MIT", "Apache-2.0", "LLVM-exception", "Unicode-3.0"):
    add("Rust standard library", (docs / f"licenses/{name}.txt").read_text(encoding="utf-8"))
# Its page lists libraries for every system; keep those compiled for Windows.
compiled = {m[1] for f in (sysroot / f"lib/rustlib/{TARGET}/lib").glob("*.rlib") if (m := re.match(r"lib(.+)-[0-9a-f]+$", f.stem))}
inside = []
for part in outside.split("<h3>")[1:]:
    label = re.sub(r"[^\w.+-]", "", part.split("</h3>")[0])
    name, version = label.rsplit("-", 1) if "-" in label else (label, "")
    licence = html.unescape(re.search(r"<b>License:</b>(.*?)</p>", part)[1]).strip()
    if name.replace("-", "_") in compiled:
        inside.append((name, version, licence))
        for body in re.findall(r"<pre>(.*?)</pre>", part, re.S):
            add(f"{name} {version}", html.unescape(body))

# ---------- libraries from Cargo.lock ----------
meta = json.loads(run("cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET))
packages = {p["id"]: p for p in meta["packages"]}
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
# Everything the program is built from: normal dependencies, not test or build tools.
todo, used = [p["id"] for p in packages.values() if p["name"] == "erp-app"], set()
while todo:
    pid = todo.pop()
    if pid not in used:
        used.add(pid)
        todo += [d["pkg"] for d in nodes[pid]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
crates = sorted((packages[i] for i in used if packages[i]["source"]), key=lambda p: (p["name"], p["version"]))
bare = []
for p in crates:
    root = Path(p["manifest_path"]).parent
    found = [f for f in sorted(root.iterdir()) if f.is_file() and FILES.match(f.name)]
    found += [f for d in root.iterdir() if d.is_dir() and re.match(r"^licen[cs]es?$", d.name, re.I) for f in sorted(d.iterdir()) if f.is_file()]
    for f in found:
        add(f"{p['name']} {p['version']}", f.read_text(encoding="utf-8", errors="replace"))
    if not found:
        bare.append(p)
add("Microsoft Edge WebView2 loader", WEBVIEW2)

refused = [f"{p['name']} {p['version']}: {p['license']}" for p in crates if not p["license"] or not acceptable(p["license"])]
refused += [f"{n} {v}: {x}" for n, v, x in inside if not acceptable(x)]
refused += [f"{p['name']} {p['version']}: no copy of {p['license']} found" for p in bare if not any(PROOF.get(p["license"], "\0") in t for t in texts)]
if refused:
    raise SystemExit("Licences to review before release:\n  " + "\n  ".join(refused))

rule = "=" * 78
out = ["THIRD-PARTY NOTICES FOR MINI ERP", "",
       "Mini ERP contains the parts listed here, made by others. Each stays under its",
       "own licence. Where a choice of licences is offered, any of them may be used.", "",
       "SQLite: in the public domain. https://www.sqlite.org/copyright.html",
       "Rust standard library: MIT or Apache-2.0, and Unicode-3.0 for its Unicode",
       "  tables. https://github.com/rust-lang/rust", *(f"    Copyright {c}" for c in owners),
       "Microsoft Edge WebView2 loader: licence text below.",
       "Microsoft Visual C++ runtime: copyright Microsoft Corporation, used under the",
       "  Microsoft Visual Studio licence terms.",
       "Installer: made with NSIS, copyright 1999-2026 Contributors, under the",
       "  zlib/libpng licence; its LZMA module is under the Common Public License 1.0",
       "  with an exception for the programs it installs. https://nsis.sourceforge.io", "",
       "Source code for the libraries marked MPL-2.0 is available at the address shown",
       "beside each one. They are used without changes.", "", rule, "LIBRARIES", rule, ""]
for p in crates:
    out.append(f"{p['name']} {p['version']}  ({p['license'].replace('/', ' OR ')})")
    if "MPL" in p["license"]:
        out.append(f"    https://crates.io/crates/{p['name']}/{p['version']}")
out += ["", "Inside the Rust standard library:", *(f"{n} {v}  ({x})" for n, v, x in inside)]
out += ["", rule, "These libraries come without a separate licence file. Their authors state the", "licence shown, and its standard text appears further below.", rule, ""]
for p in bare:
    who = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"]) or "its authors"
    out.append(f"{p['name']} {p['version']}: {p['license']}, copyright {who}. {p['repository'] or ''}".rstrip())
for body, labels in sorted((t for t in texts.values() if t[0]), key=lambda t: t[1][0].lower()):
    out += ["", rule, *re.findall(r".{1,78}(?:\s|$)", "For: " + ", ".join(labels)), rule, "", body]
text = "\n".join(line.rstrip() for line in "\n".join(out).split("\n")) + "\n"
Path("THIRD-PARTY-NOTICES.txt").write_text(text, encoding="utf-8", newline="\n")
print(f"{len(crates)} libraries, {len(inside)} inside the Rust standard library, {len(texts)} different licence texts, {len(text) // 1024} KB")
print("inside:", inside)
print("no licence file:", [f"{p['name']} {p['license']} {p['authors']}" for p in bare])
