"""Collect the licences of everything the Windows build ships.

Reads `cargo metadata` and copies each dependency's own licence files from the
Cargo registry, so the portable zip carries the notices those licences ask for.
Prints the distinct licence expressions, which makes an unexpected one obvious.

    python tools/third-party-notices.py dist/THIRD-PARTY-NOTICES.txt
"""

import collections
import json
import pathlib
import subprocess
import sys

TARGET = "x86_64-pc-windows-msvc"
RUNTIME = """sherpa-onnx (sherpa-onnx-c-api.dll)
https://github.com/k2-fsa/sherpa-onnx
Licensed under the Apache License, Version 2.0. See LICENSE-APACHE.

ONNX Runtime (onnxruntime.dll, onnxruntime_providers_shared.dll)
https://github.com/microsoft/onnxruntime
MIT License

Copyright (c) Microsoft Corporation

Permission is hereby granted, free of charge, to any person obtaining a copy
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
SOFTWARE.
"""


def shipped(meta):
    """Packages linked into the exe: normal dependencies only, no build or dev."""
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    root = meta["resolve"]["root"]
    seen, queue = set(), [root]
    while queue:
        node = queue.pop()
        if node in seen:
            continue
        seen.add(node)
        queue += [d["pkg"] for d in nodes[node]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return [p for p in meta["packages"] if p["id"] in seen - {root}]


def main():
    out = pathlib.Path(sys.argv[1])
    root = pathlib.Path(__file__).resolve().parent.parent
    cmd = ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET]
    meta = json.loads(subprocess.run(cmd, cwd=root, check=True, capture_output=True).stdout)
    # Many crates carry the same text; group them so the file stays readable.
    texts = collections.defaultdict(list)
    listed, licences = [], collections.Counter()
    for p in sorted(shipped(meta), key=lambda p: p["name"]):
        name = f"{p['name']} {p['version']}"
        licences[p["license"] or "see licence file"] += 1
        listed.append(f"{name}: {p['license'] or 'see licence file'} {p['repository'] or ''}".rstrip())
        folder = pathlib.Path(p["manifest_path"]).parent
        for f in sorted(folder.iterdir()):
            if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT")):
                texts[f.read_text(encoding="utf-8", errors="replace").strip()].append(name)
    rule = "\n\n" + "=" * 78 + "\n\n"
    body = [RUNTIME, "Rust crates in this build\n\n" + "\n".join(listed)]
    body += [", ".join(dict.fromkeys(names)) + "\n\n" + text for text, names in texts.items()]
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("Twinhaus includes the following third-party software." + rule + rule.join(body) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(listed)} crates, {len(texts)} licence texts -> {out}")
    for licence, n in licences.most_common():
        print(f"  {n:4} {licence}")


main()
