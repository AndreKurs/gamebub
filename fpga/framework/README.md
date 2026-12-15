# Game Bub Framework

This repository contains the Game Bub Framework, which allows writing
custom cores for [Game Bub](https://gamebub.net/) devices.

The framework is written using the [Chisel](https://www.chisel-lang.org/)
HDL, but the framework supports cores that are written in Verilog or VHDL
as well.

For more information about writing and using custom cores, please see
the [Game Bub Documentation](https://docs.gamebub.net/).

Note that the framework is not developed in this repository, this is
a copy of selected files from the parent Game Bub repository. Do not
file issues or pull requests against this repository.

## License

See `LICENSE` for license information. If you are porting a core from
somewhere else, please make sure to follow the original code license.

## Core Settings video controls

A bitstream that reads as `0x42554201` at framework address `0xF100010C`
supports the shared video controls. The handheld firmware places these controls
before the core's settings. Packages can retain legacy scaling entries for use
with older bitstreams. The firmware uses them to restore old preferences on
the first run with a compatible bitstream.

The read/write word at `0xF1001020` has these fields.

| Bits | Values |
| --- | --- |
| 1:0 | 0 = integer fit, 1 = integer center crop, 2 = bilinear |
| 2 | 0 = Sharp, 1 = Soft |
| 3 | Widescreen |
| 4 | Scanlines |
| 5 | Show FPS |
| 7:6 | Bilinear style (original, square pixels, LCD grid, or LCD warm) |
| 8 | Apply shared scaling controls |

Integer crop advances to the next integer scale and centers the visible
source rectangle. Widescreen maps to a centered 16:9 rectangle and uses
nearest-neighbor sampling for either integer mode. Sharp and Soft affect
bilinear sampling. The FPS glyphs use output coordinates and the same pixel
size on LCD and HDMI. The overlay remains anchored as the game image changes
size, and its digits update once per output frame from the core's FPS reading.

Rebuild both the handheld firmware and core bitstreams to use the shared
menu. Independent core repositories stage their scaler and framework patch
alongside the rest of their normal Rev4 build inputs.
