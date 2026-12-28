#!/usr/bin/env python3
"""Writes src/fields.rs: the fields of Nomad's JSON job specification.

    python3 plugins/nomad/tools/fields.py <nomad's api/ directory> <version> > plugins/nomad/src/fields.rs
    cargo fmt -p meridian-target-nomad

The input is the `api` package of a Nomad release (github.com/hashicorp/nomad,
tag vX.Y.Z, directory api/). Every struct reachable from `Job` is written with
its fields as the JSON names Nomad decodes, and each field's shape: a nested
struct, a list or a map of one, or a value the plugin passes through unchecked.
"""
import glob
import re
import sys

SOURCES = sys.argv[1]
VERSION = sys.argv[2] if len(sys.argv) > 2 else "unknown"

structs = {}
for path in sorted(glob.glob(SOURCES + "/*.go")):
    text = open(path).read()
    for m in re.finditer(r"^type (\w+) struct \{\n(.*?)^\}", text, re.S | re.M):
        structs[m.group(1)] = m.group(2)


def fields(name):
    out = []
    for line in structs[name].splitlines():
        line = line.strip()
        if "`" not in line:
            line = line.split("//")[0].strip()
        if not line or line.startswith(("/*", "*", "//")):
            continue
        m = re.match(r"^(\w+)\s+([^\s`]+)\s*(`.*`)?", line)
        if not m:
            embedded = re.match(r"^\*?(\w+)$", line)
            if embedded and embedded.group(1) in structs:
                out += fields(embedded.group(1))
            continue
        field, typ, tag = m.group(1), m.group(2), m.group(3) or ""
        if not field[0].isupper():
            continue
        json = re.search(r'json:"([^"]*)"', tag)
        if json:
            named = json.group(1).split(",")[0]
            if named == "-":
                continue
            field = named or field
        out.append((field, typ))
    return out


def shape(typ):
    t = typ.lstrip("*")
    for pattern, kind in ((r"^\[\]\*?(\w+)$", "List"), (r"^map\[string\]\*?(\w+)$", "Map")):
        m = re.match(pattern, t)
        if m and m.group(1) in structs:
            return kind, m.group(1)
    if t in structs:
        return "Struct", t
    return "Free", None


table = {}


def walk(name):
    if name in table:
        return
    table[name] = sorted((f,) + shape(t) for f, t in fields(name))
    for _, kind, inner in table[name]:
        if kind != "Free":
            walk(inner)


walk("Job")

print("//! The fields of Nomad's JSON job specification, by struct.")
print("//!")
print(f"//! Generated from Nomad {VERSION}'s `api` package by `tools/fields.py`; do not")
print("//! edit by hand. A field is `Free` when the plugin passes its value through")
print("//! unchecked: a scalar, a list of scalars, or a driver's own `Config`.")
print()
print("use crate::transform::Shape::{self, Free, List, Map, Struct};")
print()
print("/// Every struct reachable from `Job`, sorted, with its fields sorted.")
print("pub(crate) const STRUCTS: &[(&str, &[(&str, Shape)])] = &[")
for name in sorted(table):
    print(f"    (\n        {name!r},\n        &[".replace("'", '"'))
    for field, kind, inner in table[name]:
        value = "Free" if kind == "Free" else f'{kind}("{inner}")'
        print(f'            ("{field}", {value}),')
    print("        ],\n    ),")
print("];")
