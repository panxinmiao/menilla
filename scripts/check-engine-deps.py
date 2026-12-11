#!/usr/bin/env python3
"""Reject Bevy and Avian packages in Menilla's lockfile and full Cargo graph."""

import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
ENGINE_PACKAGE = re.compile(r"^(?:bevy|avian(?:[23]d)?)(?:[-_]|$)")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lock-only", action="store_true",
                        help="check Cargo.lock without resolving or downloading dependencies")
    args = parser.parse_args()

    # Cargo emits a top-level name line for each [[package]], including packages
    # enabled only on other platforms or under non-default features.
    lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8")
    locked = re.findall(r'^name = "([^"]+)"$', lock, re.MULTILINE)
    if not locked:
        sys.exit("Cargo.lock contains no packages")
    forbidden = {name for name in locked if ENGINE_PACKAGE.match(name)}
    if forbidden:
        sys.exit("Cargo.lock includes: " + ", ".join(sorted(forbidden)))

    if not args.lock_only:
        # Do not filter by target or dependency kind. Dev and build dependencies
        # must satisfy the same boundary as the shipping binary.
        output = subprocess.check_output(
            ["cargo", "metadata", "--all-features", "--locked", "--format-version", "1"],
            cwd=ROOT,
        )
        metadata = json.loads(output)
        resolved = {node["id"] for node in metadata["resolve"]["nodes"]}
        forbidden = {p["name"] for p in metadata["packages"]
                     if p["id"] in resolved and ENGINE_PACKAGE.match(p["name"])}
        if forbidden:
            sys.exit("Cargo dependency graph includes: " + ", ".join(sorted(forbidden)))
    print("Menilla's dependency boundary passed.")


if __name__ == "__main__":
    main()
