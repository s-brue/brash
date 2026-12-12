#!/usr/bin/env python3
"""Writes THIRD_PARTY_LICENSES: the crates a build of brash links, with their licenses.

    python3 scripts/third-party-licenses.py [target-triple] > THIRD_PARTY_LICENSES

The licenses of the crates (MIT and Apache-2.0 ask for the notice to travel with binaries) are
read from the sources cargo already downloaded, so build first. Identical texts are written once.
"""
import glob, json, os, subprocess, sys

args = ["cargo", "metadata", "--locked", "--format-version", "1"]
if len(sys.argv) > 1:
    args += ["--filter-platform", sys.argv[1]]
meta = json.loads(subprocess.run(args, check=True, capture_output=True, text=True).stdout)

# what is linked into the binary is what `cargo tree` says (`cargo metadata` resolves more features
# than are built): the normal dependencies, not the dev or build-only tools
tree = ["cargo", "tree", "--locked", "-e", "normal", "--prefix", "none", "-f", "{p}"]
if len(sys.argv) > 1:
    tree += ["--target", sys.argv[1]]
linked = set()
for line in subprocess.run(tree, check=True, capture_output=True, text=True).stdout.splitlines():
    parts = line.split()
    if len(parts) >= 2 and parts[1].startswith("v"):
        linked.add((parts[0], parts[1][1:]))
root = meta["resolve"]["root"]
pkgs = sorted((p for p in meta["packages"] if (p["name"], p["version"]) in linked and p["id"] != root),
              key=lambda p: (p["name"], p["version"]))

texts = {}  # text -> list of "name version"
rows = []
for p in pkgs:
    d = os.path.dirname(p["manifest_path"])
    files = sorted({f for pat in ("LICEN[SC]E*", "COPYING*", "NOTICE*", "UNLICENSE*") for f in glob.glob(os.path.join(d, pat)) if os.path.isfile(f)})
    rows.append((p, files))
    for f in files:
        t = open(f, encoding="utf-8", errors="replace").read().strip()
        texts.setdefault(t, []).append(f'{p["name"]} {p["version"]}')

out = ["Third-party software in brash", "=" * 29, "",
       "brash itself is licensed under MIT OR Apache-2.0 (LICENSE-MIT, LICENSE-APACHE).",
       "It is built from the Rust crates below, each under its own license.", "",
       "Crates", "-" * 6, ""]
for p, files in rows:
    out.append(f'* {p["name"]} {p["version"]} - {p["license"] or "see its files"}' + (f' - {p["repository"]}' if p.get("repository") else ""))
    if not files:
        out.append("    (its sources carry no license file; the license is the one named above)")
out += ["", "License texts", "-" * 13, ""]
for n, (t, who) in enumerate(sorted(texts.items(), key=lambda kv: kv[1][0]), 1):
    out += [f"[{n}] used by: " + ", ".join(who), "", t, "", "-" * 72, ""]
print("\n".join(out))
