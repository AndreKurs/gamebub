#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Inspect Game Bub Rev4 update files and optionally extract their FAT image."""

import argparse
import hashlib
import struct
from pathlib import Path


BLOCK_SIZE = 512
PAGE_SIZE = 256
APP_START = 0x100000
SYSTEM_START = 0x600000
FLASH_END = 0x800000
BOARD_TAG = b"bub!\x00\x00\x04\x01"
FAMILY = 0xC47E5767


def read_rev4(data: bytes) -> tuple[bytes, bytes, str]:
    if not data or len(data) % BLOCK_SIZE:
        raise ValueError("expected complete 512-byte UF2 blocks")

    application, system = bytearray(), bytearray()
    tags = data[32 + PAGE_SIZE : BLOCK_SIZE - 4]
    total = len(data) // BLOCK_SIZE
    for index in range(total):
        block = data[index * BLOCK_SIZE : (index + 1) * BLOCK_SIZE]
        start0, start1, flags, address, length, number, count, family = (
            struct.unpack_from("<8I", block)
        )
        end, = struct.unpack_from("<I", block, BLOCK_SIZE - 4)
        if (start0, start1, end) != (0x0A324655, 0x9E5D5157, 0x0AB16F30):
            raise ValueError(f"invalid UF2 magic in block {index}")
        if (flags, length, number, count, family) != (0xA000, PAGE_SIZE, index, total, FAMILY):
            raise ValueError(f"unexpected UF2 header in block {index}")

        if block[32 + PAGE_SIZE : -4] != tags:
            raise ValueError(f"inconsistent extensions in block {index}")

        page = block[32 : 32 + PAGE_SIZE]
        if not system and address == APP_START + len(application) and address < SYSTEM_START:
            application.extend(page)
        elif address == SYSTEM_START + len(system) and address < FLASH_END:
            system.extend(page)
        else:
            raise ValueError(f"unexpected flash address 0x{address:08x} in block {index}")

    if not application or application[0] != 0xE9 or len(system) != FLASH_END - SYSTEM_START:
        raise ValueError("missing ESP application or incomplete system_data partition")

    extensions = {}
    offset = 0
    while offset < len(tags) and tags[offset]:
        size = tags[offset]
        if size < 4 or offset + size > len(tags):
            raise ValueError("invalid UF2 extension length")
        tag = int.from_bytes(tags[offset + 1 : offset + 4], "little")
        if tag in extensions:
            raise ValueError(f"duplicate UF2 extension 0x{tag:06x}")
        extensions[tag] = tags[offset + 4 : offset + size]
        offset += (size + 3) & ~3
    if extensions.get(0xC8A729) != BOARD_TAG:
        raise ValueError("UF2 device tag does not target a Rev4 handheld")
    commit = extensions.get(0x8A4E54, b"").decode("ascii")
    if len(commit) != 40 or any(c not in "0123456789abcdef" for c in commit):
        raise ValueError("UF2 has no valid source commit")
    return bytes(application), bytes(system), commit


def main() -> None:
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("image", type=Path)
    cli.add_argument("--sha256", help="expected SHA-256 of the UF2")
    cli.add_argument("--commit", help="expected source commit in the UF2")
    cli.add_argument("--extract-system-data", type=Path)
    args = cli.parse_args()
    data = args.image.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    if args.sha256 and digest != args.sha256:
        cli.error(f"SHA-256 mismatch: {digest}")
    try:
        application, system, commit = read_rev4(data)
    except ValueError as error:
        cli.error(str(error))
    if args.commit and args.commit != commit:
        cli.error(f"source commit mismatch: {commit}")
    if args.extract_system_data:
        with args.extract_system_data.open("xb") as output:
            output.write(system)
    print(f"{args.image.name}: Rev4, {len(application)} app bytes, {len(system)} system bytes")
    print(f"Commit {commit}\nSHA-256 {digest}")


if __name__ == "__main__":
    main()
