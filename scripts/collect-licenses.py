#!/usr/bin/env python3
"""Generate a reproducible notice file from the locked Cargo dependency graph."""
import argparse
import hashlib
import json
import pathlib
import re
import subprocess

ROOT = pathlib.Path(__file__).resolve().parents[1]
DEFAULT_TARGET = "aarch64-unknown-linux-musl"
NOTICE = re.compile(r"^(?:licen[cs]es?|notices?|copying|copyright|unlicense)(?:$|[-_. ])", re.I)


def cargo_metadata(target):
    return json.loads(subprocess.check_output([
        "cargo", "metadata", "--manifest-path", str(ROOT / "Cargo.toml"),
        "--locked", "--offline", "--format-version", "1", "--filter-platform", target,
    ]))


def render(metadata, target):
    graph = metadata["resolve"]
    root = graph["root"]
    ids = {node["id"] for node in graph["nodes"]} - {root}
    packages = sorted(
        (p for p in metadata["packages"] if p["id"] in ids),
        key=lambda p: (p["name"], p["version"]),
    )
    if not packages or len(packages) != len(ids):
        raise ValueError("Cargo metadata must contain the resolved dependency packages")

    texts = {}
    index = []
    for package in packages:
        crate = package["name"]
        version = package["version"]
        folder = pathlib.Path(package["manifest_path"]).parent.resolve()
        paths = {p for p in folder.rglob("*") if NOTICE.match(p.name) and p.is_file()}
        if package.get("license_file"):
            paths.add(folder / package["license_file"])
        if not paths:
            raise ValueError(f"No license or notice file in {crate} {version}")
        if not package.get("license") and not package.get("license_file"):
            raise ValueError(f"No license declaration in {crate} {version}")
        index.append(f"{crate} {version}: {package.get('license') or 'see declared license file'}")
        for path in sorted(paths, key=lambda p: p.relative_to(folder).as_posix()):
            if not path.resolve().is_relative_to(folder):
                raise ValueError(f"License file escapes the source directory of {crate} {version}")
            raw = path.read_bytes().replace(b"\r\n", b"\n").rstrip()
            if not raw:
                raise ValueError(f"Empty notice in {crate} {version}: {path.name}")
            try:
                contents = raw.decode("utf-8")
            except UnicodeDecodeError as exc:
                raise ValueError(f"Non-UTF-8 notice in {crate} {version}: {path.name}") from exc
            key = hashlib.sha256(raw).hexdigest()
            texts.setdefault(key, contents)
            index.append(f"  {path.relative_to(folder).as_posix()}  [{key}]")

    lock_digest = hashlib.sha256((ROOT / "Cargo.lock").read_bytes()).hexdigest()
    lines = [
        "StreamRelay third-party Cargo notices", "",
        f"Target: {target}",
        f"Cargo.lock SHA-256: {lock_digest}",
        "Includes packages in the locked, target-filtered graph, including build and",
        "native dependencies. Inclusion does not imply linkage into the final binary.",
        "Identical original notices are deduplicated by digest; use the index below",
        "to find every notice associated with each package. License expressions are",
        "reported as declared by their authors, not relicensed by StreamRelay.",
        "The matching Rust/sysroot licenses are shipped separately.", "",
        f"Index ({len(packages)} packages; {len(texts)} distinct notices)", "",
        *index, "",
    ]
    for key, contents in sorted(texts.items()):
        lines += ["=" * 72, f"Notice [{key}]", "", contents, ""]
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", default=DEFAULT_TARGET)
    parser.add_argument("--check", action="store_true", help="verify an existing file without writing")
    parser.add_argument(
        "output", nargs="?", type=pathlib.Path,
        default=ROOT / "docs/third-party/CARGO-DEPENDENCIES.txt",
    )
    args = parser.parse_args()
    try:
        body = render(cargo_metadata(args.target), args.target).encode("utf-8")
        if args.check:
            if args.output.read_bytes() != body:
                raise ValueError("bundled notices differ from the locked graph; regenerate them")
        else:
            args.output.write_bytes(body)
    except (OSError, subprocess.CalledProcessError, ValueError) as exc:
        parser.exit(1, f"Collecting Cargo notices failed: {exc}\n")


if __name__ == "__main__":
    main()
