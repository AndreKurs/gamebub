#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail

if [[ $# -lt 2 || $# -gt 3 || ($# == 3 && $1 != gateware) ]]; then
    echo "Usage: bash tools/rev4/build.sh firmware|gateware|package OUTPUT_DIRECTORY [boot|gameboy|gba]" >&2
    exit 2
fi

root=$(cd "$(dirname "$0")/../.." && pwd)
out=$(cd "$2" && pwd)
host=${GAMEBUB_DOCKER_HOST:-unix:///Users/andrekurs/.colima/quartus/docker.sock}
firmware_image=gamebub-firmware-rev4:esp-1.93
gateware_image=${GAMEBUB_GATEWARE_IMAGE:-gamebub-firmware-rev4:vivado-2025.2}
revision=$(git -C "$root" rev-parse HEAD)
stock_sha=8fa66ef43f990aaee0585c3825b5136bcaa268613a9fd5450ea59d86df04e2ac

d() { docker --host "$host" "$@"; }

check_rosetta() {
    [[ $(d info --format '{{.Architecture}}') == aarch64 ]]
    d run --rm --pull never --platform linux/arm64 \
        --mount type=bind,src=/proc/sys/fs/binfmt_misc,dst=/host-binfmt,readonly \
        busybox:1.37.0 sh -ec '
            grep -qx enabled /host-binfmt/status
            grep -qx enabled /host-binfmt/rosetta
            grep -Eq "^interpreter /.*rosetta" /host-binfmt/rosetta
            for handler in /host-binfmt/*; do
                case "$handler" in */register|*/status|*/rosetta) continue ;; esac
                if grep -qx enabled "$handler" &&
                    grep -Eq "interpreter .*(x86_64|amd64)|magic .*02003e00" "$handler"; then
                    echo "Competing amd64 binfmt handler: $handler" >&2
                    exit 1
                fi
            done'
}

if ! git -C "$root" diff --quiet HEAD -- firmware fpga; then
    echo "Commit firmware and gateware source changes before building a revision-tagged image." >&2
    exit 1
fi

mounts=(
    --mount "type=bind,source=$root,target=/source"
    --mount "type=bind,source=$out,target=/out"
    --env GIT_CONFIG_COUNT=1
    --env GIT_CONFIG_KEY_0=safe.directory
    --env GIT_CONFIG_VALUE_0=/source
    --env "GAMEBUB_SOURCE_REVISION=$revision"
)
esp_cache=(--mount type=volume,source=gamebub-rev4-esp-1.93-cache,target=/cache --env HOME=/cache)

case "$1" in
    firmware)
        d image inspect "$firmware_image" --format '{{.Id}}' > "$out/firmware-image.txt"
        d run --rm --pull never --platform linux/arm64 --cpus 4 --memory 8g \
            --oom-score-adj 750 "${mounts[@]}" "${esp_cache[@]}" \
            --env CARGO_TARGET_DIR=/cache/cargo-target --env CMAKE_BUILD_PARALLEL_LEVEL=4 \
            --workdir /source/firmware/handheld "$firmware_image" bash -ec '
                source /opt/esp-env.sh
                cargo build --locked --release --features rev4 --jobs 4
                cp "$CARGO_TARGET_DIR/xtensa-esp32s3-espidf/release/handheld" /out/handheld.elf
                printf "%s\n" "$GAMEBUB_SOURCE_REVISION" > /out/firmware.commit
            ' 2>&1 | tee "$out/firmware.log"
        ;;
    gateware)
        case "${3:-all}" in
            all|boot|gameboy|gba) ;;
            *) echo "Unknown built-in core: $3" >&2; exit 2 ;;
        esac
        check_rosetta
        d image inspect "$gateware_image" --format '{{.Id}}' > "$out/gateware-image.txt"
        d run --rm --pull never --platform linux/amd64 --cpus 4 \
            --memory "${GAMEBUB_GATEWARE_MEMORY:-16g}" \
            --oom-score-adj 750 "${mounts[@]}" --workdir /source/fpga \
            --mount type=volume,source=gamebub-rev4-coursier,target=/root/.cache/coursier \
            --mount type=volume,source=gamebub-rev4-mill,target=/root/.cache/mill \
            --env MILL_OUTPUT_DIR=/out/mill-amd64 \
            --env "GAMEBUB_BUILTIN_CORE=${3:-all}" \
            "$gateware_image" bash -ec '
                export PATH="/opt/gateware/bin:$PATH"
                export COURSIER_REPOSITORIES=https://repo.maven.apache.org/maven2
                mkdir -p /out/gateware
                for core in boot:net.gamebub.core.boot.HandheldBoot \
                            gameboy:net.gamebub.core.gameboy.HandheldGameboy \
                            gba:net.gamebub.core.gba.HandheldGba; do
                    name=${core%%:*}
                    if [[ "$GAMEBUB_BUILTIN_CORE" != all && "$GAMEBUB_BUILTIN_CORE" != "$name" ]]; then
                        continue
                    fi
                    implementation=$(mktemp -d "/out/gateware/$name.XXXXXX")
                    python scripts/build_core.py --target gamebub_rev4 --name "$name" \
                        --core-class "${core#*:}" --build-root "$implementation"
                    test -s "$implementation/$name.bit.hs"
                    cp "$implementation/$name.bit.hs" "/out/gateware/$name.bit.hs"
                    printf "%s\n" "$GAMEBUB_SOURCE_REVISION" > "/out/gateware/$name.commit"
                done
            ' 2>&1 | tee "$out/gateware.log"
        ;;
    package)
        [[ $(cat "$out/firmware.commit") == "$revision" ]]
        gateware_tree=$(git -C "$root" rev-parse 'HEAD:fpga')
        for core in boot gameboy gba; do
            built_from=$(cat "$out/gateware/$core.commit")
            built_tree=$(git -C "$root" rev-parse --verify --end-of-options "$built_from:fpga")
            if [[ "$built_tree" != "$gateware_tree" ]]; then
                echo "The $core bitstream was built from different FPGA sources at $built_from." >&2
                exit 1
            fi
        done
        d image inspect "$firmware_image" --format '{{.Id}}' > "$out/package-image.txt"
        d run --rm --pull never --platform linux/arm64 --cpus 2 --memory 2g \
            --oom-score-adj 750 "${mounts[@]}" "${esp_cache[@]}" \
            --env "GAMEBUB_STOCK_SHA256=$stock_sha" \
            --env PYTHONPATH=/source/firmware/handheld \
            --workdir /source/firmware/handheld "$firmware_image" \
            /opt/uf2/bin/python /source/tools/rev4/package.py 2>&1 | tee "$out/package.log"
        ;;
    *)
        echo "Unknown build step: $1" >&2
        exit 2
        ;;
esac
