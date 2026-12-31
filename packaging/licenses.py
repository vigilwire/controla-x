#!/usr/bin/env python3
"""Prints the license texts of all libraries built into the programs.

Reads them from the sources cargo has downloaded; same texts are printed once.
A library that ships no license file is listed with its license and authors.
"""
import json
import pathlib
import re
import subprocess

PROGRAMS = ("controla-app", "controla-helper")
NAME = re.compile(r"(licen[cs]e|copying|notice|copyright|unlicense|ofl)", re.I)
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


def main():
    command = ["cargo", "metadata", "--format-version", "1", "--locked",
               "--filter-platform", "x86_64-unknown-linux-gnu"]
    data = json.loads(subprocess.run(command, check=True, capture_output=True).stdout)
    packages = {p["id"]: p for p in data["packages"]}
    nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
    todo = [i for i, p in packages.items() if p["name"] in PROGRAMS]
    used = set()
    while todo:
        one = todo.pop()
        if one in used:
            continue
        used.add(one)
        for dep in nodes[one]["deps"]:
            # Not what only the tests use.
            if any(k["kind"] != "dev" for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])

    texts, without = {}, []
    libraries = sorted((p for i, p in packages.items() if i in used and p["source"]),
                       key=lambda p: (p["name"], p["version"]))
    for p in libraries:
        title = f'{p["name"]} {p["version"]}'
        folder = pathlib.Path(p["manifest_path"]).parent
        files = sorted(f for f in folder.rglob("*")
                       if f.is_file() and len(f.relative_to(folder).parts) <= 2
                       and NAME.match(f.name) and f.suffix not in (".rs", ".py", ".toml"))
        if not files:
            without.append((title, p))
        for f in files:
            names = texts.setdefault(f.read_text(errors="replace").strip(), [])
            if title not in names:
                names.append(title)

    line = "=" * 78
    print("Licenses of the libraries built into Controla-X.")
    print("Controla-X itself: GPL-3.0-or-later. Slint is used under GPL-3.0-only.\n")
    for p in libraries:
        print(f'{p["name"]} {p["version"]}: {p["license"] or "see its text"}')
    if without:
        print(f"\n{line}\nThese ship no license file. MIT where offered, otherwise Apache-2.0,")
        print("whose text is below with other libraries.\n")
        for title, p in without:
            if not re.search(r"MIT|Apache-2\.0", p["license"] or ""):
                raise SystemExit(f'{title}: no license file, and "{p["license"]}" needs a look')
            who = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p["authors"])
            print(f'{title}: {p["license"]}, Copyright (c) {who or "its authors"}, {p["repository"]}')
        print(f"\n{MIT}")
    for text, names in texts.items():
        print(f"\n{line}\n{', '.join(names)}\n{line}\n{text}")


main()
