#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Package the completed Rev4 firmware and gateware in the ARM64 build image."""

import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import urllib.request
from pathlib import Path

from pyfatfs.PyFatFS import PyFatFS

from check_uf2 import read_rev4
from generate_firmware_uf2 import (
    PartitionTable,
    UF2_EXT_COMMIT,
    UF2_EXT_DEVICE_TYPE,
    UF2_FAMILY_ESP32S3,
    Uf2Builder,
)


OUTPUT = Path("/out")
STOCK_NAME = "gamebub-rev4_v1.0.3.uf2"
STOCK_URL = f"https://github.com/elipsitz/gamebub/releases/download/v1.0.3/{STOCK_NAME}"
STOCK_ASSETS = ("fw_cart_backup.bin", "gameboy.bios-cgb.bin", "gameboy.bios-dmg.bin", "gba.bios.bin")
GATEWARE = ("boot.bit.hs", "gameboy.bit.hs", "gba.bit.hs")


def main() -> None:
    stock_path = OUTPUT / STOCK_NAME
    if stock_path.exists():
        stock = stock_path.read_bytes()
    else:
        with urllib.request.urlopen(STOCK_URL, timeout=60) as response:
            stock = response.read()
    if hashlib.sha256(stock).hexdigest() != os.environ["GAMEBUB_STOCK_SHA256"]:
        raise SystemExit("Stock v1.0.3 UF2 checksum mismatch")
    _, stock_system, _ = read_rev4(stock)
    if not stock_path.exists():
        stock_path.write_bytes(stock)

    fat_generator = Path("/cache/.espressif/esp-idf/v5.4.3/components/fatfs/fatfsgen.py")
    if not fat_generator.is_file():
        raise SystemExit(f"ESP-IDF v5.4.3 FAT generator missing: {fat_generator}")
    with Path("partitions.csv").open() as partitions:
        layout = PartitionTable(partitions)
    app_partition = layout.find("factory")
    system_partition = layout.find("system_data")
    if app_partition is None or system_partition is None:
        raise SystemExit("Expected factory and system_data partitions in partitions.csv")

    revision = os.environ["GAMEBUB_SOURCE_REVISION"]
    with Path("Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    image_name = f"gamebub-rev4-{version}-{revision[:8]}.uf2"
    with tempfile.TemporaryDirectory(dir=OUTPUT) as temporary:
        work = Path(temporary)
        stock_image = work / "stock.fat"
        stock_image.write_bytes(stock_system)
        system_dir = work / "system-data"
        system_dir.mkdir()
        with PyFatFS(str(stock_image), read_only=True) as fat:
            for name in STOCK_ASSETS:
                (system_dir / name).write_bytes(fat.readbytes(name))
        for name in GATEWARE:
            shutil.copyfile(OUTPUT / "gateware" / name, system_dir / name)

        app_image = work / "app.bin"
        subprocess.run(
            ["espflash", "save-image", "--skip-update-check", "--chip", "esp32s3",
             str(OUTPUT / "handheld.elf"), str(app_image)],
            check=True,
        )
        application = app_image.read_bytes()
        if len(application) > app_partition.size:
            raise SystemExit("Firmware exceeds the factory partition")
        if f"FW: {version}\n".encode("ascii") not in application:
            raise SystemExit(f"The firmware application does not report {version}")

        packed_system = work / "packed.fat"
        subprocess.run(
            [sys.executable, str(fat_generator), "--output", str(packed_system),
             "--partition_size", str(system_partition.size), "--fat_count", "1",
             "--long_name_support", "--use_default_datetime", str(system_dir)],
            check=True,
        )
        system = bytearray(packed_system.read_bytes())
        # ESP-IDF assigns a random FAT12/16 volume serial. Derive it from the image instead.
        if (
            len(system) != system_partition.size
            or system[38] != 0x29
            or system[22:24] == b"\0\0"
            or system[54:57] != b"FAT"
        ):
            raise SystemExit("Unexpected FAT boot sector in system_data")
        system[39:43] = hashlib.sha256(system[43:]).digest()[:4]
        packed_system.write_bytes(system)
        with PyFatFS(str(packed_system), read_only=True) as fat:
            if set(fat.listdir("/")) != set(STOCK_ASSETS + GATEWARE):
                raise SystemExit("Unexpected file list in the packaged system_data partition")
            for file in sorted(system_dir.iterdir()):
                expected = file.read_bytes()
                if not expected or fat.readbytes(file.name) != expected:
                    raise SystemExit(f"Packaged system file differs from input: {file.name}")
                print(f"{hashlib.sha256(expected).hexdigest()}  system_data/{file.name}")
        bundle = Uf2Builder()
        bundle.family_id = UF2_FAMILY_ESP32S3
        bundle.add_extension_tag(UF2_EXT_DEVICE_TYPE, b"bub!\x00\x00\x04\x01")
        bundle.add_extension_tag(UF2_EXT_COMMIT, revision.encode("ascii"))
        bundle.add_flash_segment(app_partition.offset, application)
        bundle.add_flash_segment(system_partition.offset, system)
        image = bundle.build()
        application, _, commit = read_rev4(image)
        if commit != revision:
            raise SystemExit(f"Packaged source commit {commit} did not match {revision}")
        new_image = work / image_name
        new_image.write_bytes(image)
        new_image.replace(OUTPUT / image_name)

    digest = hashlib.sha256(image).hexdigest()
    (OUTPUT / "SHA256SUMS").write_text(f"{digest}  {image_name}\n", encoding="ascii")
    print(f"{image_name}: Rev4, {len(application)} app bytes, {len(system)} system bytes")
    print(f"Commit {revision}\nSHA-256 {digest}")


if __name__ == "__main__":
    main()
