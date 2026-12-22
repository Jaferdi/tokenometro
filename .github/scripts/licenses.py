"""Licence texts of the crates linked into the binary of one target: python3 licenses.py <target>."""
import json
import pathlib
import subprocess
import sys

meta = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", sys.argv[1]],
    cwd=pathlib.Path(__file__).resolve().parents[2] / "rust", encoding="utf-8"))
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
# dev and build dependencies do not end up in the executable
linked, todo = set(), [meta["resolve"]["root"]]
while todo:
    for dep in nodes[todo.pop()]["deps"]:
        if dep["pkg"] not in linked and any(k["kind"] is None for k in dep["dep_kinds"]):
            linked.add(dep["pkg"])
            todo.append(dep["pkg"])
sys.stdout.reconfigure(encoding="utf-8")
for p in sorted(meta["packages"], key=lambda p: p["name"]):
    if p["id"] not in linked:
        continue
    print("=" * 78)
    print(p["name"], p["version"], "-", p["license"] or "see the files below")
    for f in sorted(pathlib.Path(p["manifest_path"]).parent.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE")):
            print("-" * 78)
            print(f.read_text(encoding="utf-8", errors="replace"))
