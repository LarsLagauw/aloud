"""Writes THIRD-PARTY.md: everything inside the app, with its licence."""

import json
import pathlib
import subprocess

command = ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "aarch64-apple-darwin"]
data = json.loads(subprocess.run(command, capture_output=True, check=True, text=True).stdout)
packages = {p["id"]: p for p in data["packages"]}
nodes = {n["id"]: n for n in data["resolve"]["nodes"]}
used, todo = set(), [data["resolve"]["root"]]
while todo:
    current = todo.pop()
    if current in used:
        continue
    used.add(current)
    todo += [d["pkg"] for d in nodes[current]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
used.discard(data["resolve"]["root"])

texts = {}
rows = []
for package in sorted((packages[i] for i in used), key=lambda p: p["name"]):
    rows.append(f"- {package['name']} {package['version']}: {package['license']}")
    folder = pathlib.Path(package["manifest_path"]).parent
    files = sorted(f for f in folder.iterdir() if f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "UNLICENSE")) and f.is_file())
    # Where there is a choice, MIT.
    chosen = [f for f in files if "MIT" in f.name.upper()] or files[:1]
    for file in chosen:
        texts.setdefault(file.read_text(errors="replace").strip(), []).append(package["name"])

out = pathlib.Path("scripts/THIRD-PARTY.head.md").read_text() + "\n".join(rows) + "\n\n## Licence texts\n"
for text, names in texts.items():
    out += f"\n### {', '.join(names)}\n\n```text\n{text}\n```\n"
pathlib.Path("THIRD-PARTY.md").write_text(out)
print(len(rows), "crates;", sorted({r.split(': ')[1] for r in rows}))
