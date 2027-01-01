#!/usr/bin/env python3
"""Packs static Linux binaries into packages for Synology DSM 7, in target/dist.

Usage: dist/synology/build.py BINARY...
"""

import gzip
import io
import os
import re
import struct
import sys
import tarfile
import tomllib
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent

# The machine in the header of an ELF file: the name in ours, and `arch` for DSM. Only some of the
# ARMv7 models belong to the family "armv7", so all are listed.
ARCHES = {
    62: ("x86_64", "x86_64"),
    183: ("armv8", "armv8"),
    40: ("armv7", "alpine alpine4k armada370 armada375 armada38x armadaxp comcerto2k monaco"),
}

INFO = """\
package="tsr"
version="{version}-1"
os_min_ver="7.0-41890"
arch="{arch}"
maintainer="TSR"
displayname="TSR"
description="Streaming torrent server: watch films from torrents in Lampa, TorrServe, VLC and a browser without downloading them first."
description_rus="Потоковый торрент-сервер: фильмы и сериалы с торрентов сразу в Lampa, TorrServe, VLC и браузере, без ожидания загрузки."
dsmuidir="ui"
dsmappname="tsr.web"
adminprotocol="http"
adminport="8090"
adminurl="/"
"""


def icon(size: int) -> bytes:
    """A PNG of the sign: a white triangle on a blue square with round corners."""
    fine = 4
    points = [(at + 0.5) / (size * fine) for at in range(size * fine)]

    def square(x: float, y: float) -> bool:
        radius = 0.22
        aside = [max(radius - at, at - 1 + radius, 0) for at in (x, y)]
        return aside[0] ** 2 + aside[1] ** 2 <= radius**2

    def triangle(x: float, y: float) -> bool:
        return 0.35 <= x and abs(y - 0.5) <= (0.77 - x) * 0.6

    rows = bytearray()
    for top in range(0, size * fine, fine):
        rows.append(0)
        for left in range(0, size * fine, fine):
            dots = [(x, y) for y in points[top : top + fine] for x in points[left : left + fine]]
            inside = sum(square(*dot) for dot in dots)
            white = sum(triangle(*dot) for dot in dots)
            color = [(part * (inside - white) + 255 * white) // max(inside, 1) for part in (37, 99, 235)]
            rows += bytes([*color, 255 * inside // fine**2])

    def chunk(name: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def archive(files: dict[str, tuple[int, bytes]]) -> bytes:
    """A tar without times and owners, so that the same files give the same bytes."""
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w", format=tarfile.USTAR_FORMAT) as tar:
        folders = {str(folder) for name in files for folder in Path(name).parents} - {"."}
        for name in sorted({*folders, *files}):
            entry = tarfile.TarInfo(name)
            if name in folders:
                entry.type, entry.mode = tarfile.DIRTYPE, 0o755
                tar.addfile(entry)
            else:
                entry.mode, data = files[name]
                entry.size = len(data)
                tar.addfile(entry, io.BytesIO(data))
    return out.getvalue()


def package(binary: bytes, version: str) -> tuple[str, bytes]:
    """The architecture of the binary and the package with it."""
    if binary[:4] != b"\x7fELF" or (machine := int.from_bytes(binary[18:20], "little")) not in ARCHES:
        raise ValueError("not a Linux binary for x86_64, ARMv8 or ARMv7")
    if not re.fullmatch(r"\d+(\.\d+)*", version):
        raise ValueError(f"DSM takes only numbers in a version, not {version}")
    name, arch = ARCHES[machine]
    icons = {size: icon(size) for size in (16, 24, 32, 48, 64, 72, 256)}
    target = {
        "bin/tsr": (0o755, binary),
        "ui/config": (0o644, (HERE / "ui/config").read_bytes()),
        "ui/tsr.sc": (0o644, (HERE / "ui/tsr.sc").read_bytes()),
        "share/NOTICE": (0o644, (ROOT / "NOTICE").read_bytes()),
    }
    target |= {f"ui/images/tsr-{size}.png": (0o644, data) for size, data in icons.items()}
    target |= {f"share/LICENSES/{file.name}": (0o644, file.read_bytes()) for file in (ROOT / "LICENSES").iterdir()}
    files = {
        "INFO": (0o644, INFO.format(version=version, arch=arch).encode()),
        "LICENSE": (0o644, (ROOT / "LICENSE").read_bytes()),
        "PACKAGE_ICON.PNG": (0o644, icons[64]),
        "PACKAGE_ICON_256.PNG": (0o644, icons[256]),
        "package.tgz": (0o644, gzip.compress(archive(target), mtime=0)),
    }
    for folder, mode in (("conf", 0o644), ("scripts", 0o755), ("WIZARD_UIFILES", 0o644)):
        files |= {f"{folder}/{file.name}": (mode, file.read_bytes()) for file in (HERE / folder).iterdir()}
    return name, archive(files)


def main() -> None:
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
    out = ROOT / os.environ.get("CARGO_TARGET_DIR", "target") / "dist"
    out.mkdir(parents=True, exist_ok=True)
    for path in sys.argv[1:]:
        try:
            # DSM knows nothing of pre-releases.
            name, data = package(Path(path).read_bytes(), version.partition("-")[0])
        except (OSError, ValueError) as error:
            sys.exit(f"{path}: {error}")
        file = out / f"tsr-synology-{name}-{version}.spk"
        file.write_bytes(data)
        print(file)


if __name__ == "__main__":
    main()
