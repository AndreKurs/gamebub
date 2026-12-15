# Rev4 firmware builds

The `1.1.0-beta.5` candidate builds on upstream `v1.1-beta` at `5fea4639fc638c003d11af91559166e17140d01e` and HDMI submodule `380c974933ce0221aeed8bbf8f667d2dd0027961`. The loader accepts legacy metadata with no `min_firmware` field and fits overlong file labels into its existing 16-byte display field at a UTF-8 boundary. Explicit firmware requirements are checked against the version reported by the application.

For cores that declare `hardware.dip_switch_address`, this firmware looks for
`<image>.dips.json` beside the selected game image, then in the core directory's
`dips/` folder under the exact image filename. **Settings → DIP Switches**
shows that game's controls, including lists with up to 16 choices. Settings
marked `"dip_switch": true` appear in the same submenu and persist for the core.
Per-game overrides are stored by set and switch layout. An image that has no
matching descriptor uses its embedded DIP defaults.

Build in the ARM64/VZ Colima `quartus` profile. Verify the Rosetta binfmt handler with a native ARM64 helper before building or running the AMD64 Vivado image. This workspace already has `gamebub-vivado:2025.2-artix7`. The MCU build uses native Linux ARM64, Espressif Rust 1.93.0.0 and ESP-IDF v5.4.3.

```sh
git submodule update --init --recursive
export GAMEBUB_DOCKER_HOST=unix:///Users/andrekurs/.colima/quartus/docker.sock
docker --host "$GAMEBUB_DOCKER_HOST" build --platform linux/arm64 \
  -t gamebub-firmware-rev4:esp-1.93 -f tools/rev4/Dockerfile.firmware tools/rev4

# After verifying Rosetta with the workspace ARM64 helper
docker --host "$GAMEBUB_DOCKER_HOST" build --platform linux/amd64 \
  -t gamebub-firmware-rev4:vivado-2025.2 -f tools/rev4/Dockerfile.gateware tools/rev4

mkdir -p build
out=$(mktemp -d build/rev4.XXXXXX)
bash tools/rev4/build.sh firmware "$out"
bash tools/rev4/build.sh gateware "$out"
bash tools/rev4/build.sh package "$out"
```

For a single-core retry, pass its name after the output directory, for example `bash tools/rev4/build.sh gateware "$out" gba`. The 10 GiB container hit its memory limit during GBA synthesis. The gateware build defaults to 16 GiB and accepts `GAMEBUB_GATEWARE_MEMORY` for a VM with a different memory budget.

For firmware-only changes, the output directory can reuse the `gateware` directory from a verified build. Packaging compares the FPGA Git tree from each bitstream's `.commit` record against the current tree, including the HDMI submodule revision. The UF2 carries the application source commit.

Packaging combines the boot, Game Boy, and GBA bitstreams with the distributed BIOS replacements and cartridge-backup firmware from the SHA-256-pinned official `v1.0.3` UF2. It checks the hardware tag, source commit, version and flash ranges, and compares every file in the generated FAT image with its input. The output directory holds the UF2, checksum, build logs, tool image IDs, and the stock UF2 for recovery.

The FAT image uses fixed timestamps and a serial derived from the partition contents. Packaging the same ELF and bitstreams twice produced identical UF2s. Full builds from source were verified for timing and routing on the three bitstreams.

On a Rev4, use the [official USB update procedure](https://docs.gamebub.net/user-guide/firmware-updates/). The physical checks for this candidate include a cold boot, built-in GB/GBA operation, one local beta 5 core, one catalog core, save persistence, USB SD-card access, and recovery to the known-good image. Firmware-specific features such as CHD support depend on the individual core and firmware fork.
