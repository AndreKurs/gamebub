// SPDX-License-Identifier: GPL-2.0-or-later
package platform.handheld

import chisel3._
import chisel3.util._
import lib.video.ColorRGB

/** Core-side presentation control. The mode and filter originate in the system clock domain. */
class VideoPresentation(val aspectWidth: Int, val aspectHeight: Int, val captureDivisor: Int = 1,
    val extendedCapture: Boolean = false) extends Bundle {
  val mode = Output(UInt(3.W))
  val soft = Output(Bool())
  val large = Option.when(extendedCapture)(Output(Bool()))
}

object GameBubScaler {
  val Latency = 2
  private val Fraction = 16

  private case class Axis(origin: Int, size: Int, step: Int, first: Int = 0)

  private def fit(width: Int, height: Int, aspect: Double): (Int, Int) = {
    if (aspect * height <= width) (math.round(aspect * height).toInt, height)
    else (width, math.round(width / aspect).toInt)
  }

  private def axis(source: Int, area: Int, size: Int, bias: Int): Axis = {
    val margin = area - size
    val origin = (margin / 2 + bias).max(0).min(margin)
    Axis(origin, size, math.round((source.toLong << Fraction).toDouble / size).toInt)
  }

  private def cropAxis(source: Int, area: Int, scale: Int, bias: Int): Axis = {
    val visible = source.min(area / scale)
    val size = visible * scale
    axis(visible, area, size, bias).copy(first = (source - visible) / 2)
  }
}

/** Scales from a single fixed-latency framebuffer read port. Scan order is
  * column-major on the LCD and row-major on HDMI. Two complete source lines
  * supply the filter and a third slot is available for prefetch.
  */
class GameBubScaler(
  sourceWidth: Int,
  sourceHeight: Int,
  aspectWidth: Int,
  aspectHeight: Int,
  depthR: Int,
  depthG: Int,
  depthB: Int,
  readLatency: Int,
  activeModes: Seq[(Int, Int, Int, Int)] = Seq.empty,
  fetchInterval: Int = 1,
  captureDivisor: Int = 1,
  waitForFetch: Boolean = false,
  lcdGrid: Boolean = false,
  clockwisePortrait: Boolean = false,
  lcdWidth: Int = 800,
  lcdHeight: Int = 480,
  lcdCenterBias: Int = -28,
  lcdRotated: Boolean = true,
) extends Module {
  import GameBubScaler._
  require(readLatency > 0 && fetchInterval > 0)
  private val modes = if (activeModes.nonEmpty) activeModes
    else Seq((sourceWidth, sourceHeight, aspectWidth, aspectHeight))
  require(modes.forall { case (width, height, _, _) => width <= sourceWidth && height <= sourceHeight })
  private val maxDimension = sourceWidth.max(sourceHeight)
  private val cacheSlots = if (clockwisePortrait) 4 else 3
  private val coordinateBits = log2Ceil(maxDimension + 1)
  private val color = ColorRGB(depthR, depthG, depthB)
  private val outputColor = ColorRGB(8)

  val io = IO(new Bundle {
    val x = Input(UInt(10.W))
    val y = Input(UInt(10.W))
    val hdmi = Input(Bool())
    val frameStart = Input(Bool())
    val nextMode = Input(UInt(5.W))
    val nextScanlines = Input(Bool())
    val nextSoft = Input(Bool())
    val pictureWidth = Input(UInt(coordinateBits.W))
    val pictureHeight = Input(UInt(coordinateBits.W))
    val fetchValid = Output(Bool())
    val fetchReady = Option.when(waitForFetch)(Input(Bool()))
    val fetchLine = Output(UInt(coordinateBits.W))
    val fetchX = Output(UInt(coordinateBits.W))
    val fetchY = Output(UInt(coordinateBits.W))
    val fetchAddress = Output(UInt(log2Ceil(sourceWidth * sourceHeight).W))
    val fetchData = Input(color)
    val active = Output(Bool())
    val visible = Output(Bool())
    val pixel = Output(outputColor)
    val underflow = Output(Bool())
  })

  // Apply the panel calibration where the image has room to shift.
  private val layouts = if (clockwisePortrait)
    modes ++ modes.map { case (w, h, arW, arH) => (h, w, arH, arW) }
    else modes
  private val profiles = for ((sourceW, sourceH, aspectW, aspectH) <- layouts;
    hdmi <- Seq(false, true); mode <- 0 until 8) yield {
    val screenW = if (hdmi) 720 else lcdWidth
    val screenH = if (hdmi) 480 else lcdHeight
    val xBias = if (hdmi) 0 else lcdCenterBias
    val outputPAR = if (hdmi) 8.0 / 9.0 else 1.0
    val integer = (screenW / sourceW).min(screenH / sourceH).max(1)
    val (wideW, wideH) = fit(screenW, screenH, (16.0 / 9.0) / outputPAR)
    mode match {
      case 0 | 4 =>
        val scale = if (mode == 0) integer + 1 else integer
        (cropAxis(sourceW, screenW, scale, xBias), cropAxis(sourceH, screenH, scale, 0))
      case 5 | 6 =>
        // Widescreen resamples with nearest-neighbor. Crop uses the same
        // centered source rectangle as the corresponding non-wide mode.
        val scale = if (mode == 5) integer else integer + 1
        val visibleW = sourceW.min(screenW / scale)
        val visibleH = sourceH.min(screenH / scale)
        (axis(visibleW, screenW, wideW, xBias).copy(first = (sourceW - visibleW) / 2),
          axis(visibleH, screenH, wideH, 0).copy(first = (sourceH - visibleH) / 2))
      case _ =>
        val (width, height) = mode match {
          case 1 => fit(screenW, screenH, aspectW.toDouble / aspectH / outputPAR)
          case 2 => fit(screenW, screenH, (16.0 / 9.0) / outputPAR)
          case 3 => fit(screenW, screenH, sourceW.toDouble / sourceH / outputPAR)
          case 7 => (screenW.min(720), screenH) // Legacy full-screen stretch.
        }
        (axis(sourceW, screenW, width, xBias), axis(sourceH, screenH, height, 0))
    }
  }

  val mode = RegInit(0.U(5.W))
  val scanlines = RegInit(false.B)
  val shapeMode = mode(3, 0)
  val nearest = shapeMode === 1.U || shapeMode === 8.U || shapeMode === 10.U || shapeMode === 11.U
  val rowMajor = io.hdmi || (!lcdRotated).B
  def rotated(candidate: UInt): Bool = clockwisePortrait.B && (candidate === 7.U || candidate(4))
  val useSoft = RegInit(false.B)
  when (io.frameStart) {
    mode := Mux(io.nextMode =/= 7.U || (lcdGrid || clockwisePortrait).B, io.nextMode, 0.U)
    useSoft := io.nextSoft
    scanlines := io.nextScanlines
  }

  private val matches = modes.map { case (width, height, _, _) =>
    io.pictureWidth === width.U && io.pictureHeight === height.U
  }
  private val modeIndex = if (modes.size == 1) 0.U else PriorityEncoder(VecInit(matches))
  private val nativeSize = if (modes.size == 1) (modes.head._1.U, modes.head._2.U)
    else (VecInit(modes.map(_._1.U))(modeIndex), VecInit(modes.map(_._2.U))(modeIndex))
  private val portrait = rotated(mode)
  private val sourceSize = (Mux(portrait, nativeSize._2, nativeSize._1),
    Mux(portrait, nativeSize._1, nativeSize._2))

  def profile[A <: Data](candidate: UInt, from: ((Axis, Axis)) => A): A = {
    val shape = MuxLookup(candidate(3, 0), 0.U)(Seq(
      2.U -> 1.U, 3.U -> 7.U, 4.U -> 3.U, 5.U -> 1.U, 6.U -> 7.U,
      7.U -> 1.U, 8.U -> 4.U, 10.U -> 5.U, 11.U -> 6.U,
      12.U -> 2.U, 13.U -> 2.U, 14.U -> 2.U))
    val geometry = Cat(io.hdmi, shape)
    val viewIndex = if (clockwisePortrait) Mux(rotated(candidate), modeIndex +& modes.size.U, modeIndex)
      else modeIndex
    val index = if (layouts.size == 1) geometry
      else Cat(viewIndex(log2Ceil(layouts.size) - 1, 0), geometry)
    VecInit(profiles.map(from))(index)
  }

  def sample(screen: UInt, from: ((Axis, Axis)) => Axis, extent: UInt): (UInt, UInt, Bool) = {
    val origin = profile(mode, p => from(p).origin.U)
    val size = profile(mode, p => from(p).size.U)
    val step = profile(mode, p => from(p).step.U)
    val first = profile(mode, p => from(p).first.U)
    val relative = screen - origin
    val visible = screen >= origin && relative < size
    val position = (relative * step) +& (step >> 1) +& (first << Fraction)
    // For interpolation, source pixels are centered at integer positions.
    // The crop path samples the cell containing the output pixel center.
    val half = (1 << (Fraction - 1)).U
    val adjusted = Mux(nearest, position, Mux(position < half, 0.U, position - half))
    val last = (extent - 1.U) << Fraction
    val clamped = Mux(adjusted >= last, last, adjusted)
    (clamped(Fraction + coordinateBits - 1, Fraction), clamped(Fraction - 1, Fraction - 7), visible)
  }

  // The pre-roll coordinates wrap immediately before the visible region.
  val x = Mux(rowMajor, io.x + Latency.U, io.x)
  val y = Mux(rowMajor, io.y, io.y + Latency.U)
  val (sx, wx, visibleX) = sample(x, _._1, sourceSize._1)
  val (sy, wy, visibleY) = sample(y, _._2, sourceSize._2)
  val slow = Mux(rowMajor, sy, sx)
  val fast = Mux(rowMajor, sx, sy)
  val slowSize = Mux(rowMajor, sourceSize._2, sourceSize._1)
  val fastSize = Mux(rowMajor, sourceSize._1, sourceSize._2)
  val slowNext = Mux(slow === slowSize - 1.U || nearest, slow, slow + 1.U)
  val fastNext = Mux(fast === fastSize - 1.U || nearest, fast, fast + 1.U)
  val pictureSupported = if (modes.size == 1 && activeModes.isEmpty) true.B else VecInit(matches).asUInt.orR
  io.active := mode =/= 0.U && pictureSupported
  val requested = io.active && pictureSupported && visibleX && visibleY

  val nextLine = RegInit(0.U(coordinateBits.W))
  val wantedLine = RegInit(0.U(coordinateBits.W))
  val fillPosition = RegInit(0.U(coordinateBits.W))
  val filling = RegInit(false.B)
  val draining = RegInit(false.B)
  val fetchGap = RegInit(0.U(log2Ceil(fetchInterval.max(2)).W))
  val request = filling && !io.frameStart && fetchGap === 0.U && io.fetchReady.getOrElse(true.B)
  io.fetchValid := request
  val lastRequest = request && fillPosition === fastSize - 1.U
  val (response, lastResponse) = withReset(reset.asBool || io.frameStart) {
    (ShiftRegister(request, readLatency, false.B, true.B),
      ShiftRegister(lastRequest, readLatency, false.B, true.B))
  }
  val writePosition = ShiftRegister(fillPosition, readLatency)

  val firstLine = profile(io.nextMode, p => Mux(rowMajor, p._2.first.U, p._1.first.U))
  when (io.frameStart) {
    nextLine := firstLine
    wantedLine := firstLine
    filling := false.B
    draining := false.B
    fillPosition := 0.U
    fetchGap := 0.U
  } .otherwise {
    when (fetchGap =/= 0.U) { fetchGap := fetchGap - 1.U }
    when (Mux(rowMajor, visibleY, visibleX) && slow > wantedLine) {
      wantedLine := slow
    }
    when (io.active && pictureSupported && !filling && !draining &&
      nextLine < slowSize && nextLine <= wantedLine +& (cacheSlots - 1).U) {
      fillPosition := 0.U
      filling := true.B
    }
    when (request) {
      fetchGap := (fetchInterval - 1).U
      fillPosition := fillPosition + 1.U
      when (lastRequest) {
        filling := false.B
        draining := true.B
      }
    }
    when (lastResponse && draining) {
      draining := false.B
      nextLine := nextLine + 1.U
    }
  }
  val pictureX = Mux(rowMajor, fillPosition, nextLine)
  val pictureY = Mux(rowMajor, nextLine, fillPosition)
  val readX = Mux(portrait, pictureY, pictureX)
  val readY = Mux(portrait, nativeSize._2 - 1.U - pictureX, pictureY)
  io.fetchAddress := readY * (sourceWidth * captureDivisor).U + readX * captureDivisor.U
  io.fetchLine := nextLine
  io.fetchX := Mux(rowMajor, fillPosition, nextLine)
  io.fetchY := Mux(rowMajor, nextLine, fillPosition)

  // Split by parity so two adjacent taps come from two independent RAMs.
  val writeSlot = nextLine % cacheSlots.U
  val slot0 = slow % cacheSlots.U
  val slot1 = slowNext % cacheSlots.U
  val tapRows = VecInit((0 until cacheSlots).map { slot =>
    VecInit((0 until 2).map { parity =>
      val depth = (maxDimension + 1) / 2
      val write = response && !io.frameStart && (filling || draining) &&
        writeSlot === slot.U && writePosition(0) === parity.U(1.W).asBool
      val readPosition = Mux(fast(0) === parity.U(1.W).asBool, fast, fastNext) >> 1
      if (waitForFetch) {
        val bank = Module(new GameBubDistributedLineRam(depth, color.getWidth))
        bank.io.clk := clock
        bank.io.write_enable := write
        bank.io.write_address := writePosition >> 1
        bank.io.write_data := io.fetchData.asUInt
        bank.io.read_enable := requested
        bank.io.read_address := readPosition
        bank.io.read_data
      } else {
        val bank = SyncReadMem(depth, UInt(color.getWidth.W))
        when (write) { bank.write(writePosition >> 1, io.fetchData.asUInt) }
        bank.read(readPosition, requested)
      }
    })
  })

  val parity0 = RegNext(fast(0))
  val parity1 = RegNext(fastNext(0))
  val row0 = tapRows(RegNext(slot0))
  val row1 = tapRows(RegNext(slot1))
  val p00 = row0(parity0).asTypeOf(color).convertTo(outputColor)
  val p01 = row0(parity1).asTypeOf(color).convertTo(outputColor)
  val p10 = row1(parity0).asTypeOf(color).convertTo(outputColor)
  val p11 = row1(parity1).asTypeOf(color).convertTo(outputColor)

  def weight(fraction: UInt): UInt = {
    val doubled = fraction << 1
    val sharp = Mux(doubled < 64.U, 0.U, Mux(doubled > 192.U, 128.U, doubled - 64.U))
    RegNext(Mux(nearest, 0.U, Mux(useSoft, fraction, sharp)))
  }

  val fastWeight = weight(Mux(rowMajor, wx, wy))
  val slowWeight = weight(Mux(rowMajor, wy, wx))
  def edge(phase: UInt): Bool = phase >= 50.U && phase <= 78.U
  val shadeEdge = RegNext(
    (scanlines && y(0)) ||
      ((shapeMode === 5.U || shapeMode === 6.U || shapeMode === 13.U) &&
        (edge(wy) || (if (lcdGrid) edge(wx) else false.B))))
  val warm = RegNext(shapeMode === 7.U || shapeMode === 14.U)

  def channel(a: UInt, b: UInt, c: UInt, d: UInt, blue: Boolean = false): UInt = {
    val upper = (a * (128.U - fastWeight)) +& (b * fastWeight)
    val lower = (c * (128.U - fastWeight)) +& (d * fastWeight)
    val mixed = (upper * (128.U - slowWeight)) +& (lower * slowWeight)
    val rounded = ((mixed + 8192.U) >> 14)(a.getWidth - 1, 0)
    val dim = rounded - (rounded >> (if (lcdGrid) 3 else 2))
    RegNext(Mux(shadeEdge || (if (blue && lcdGrid) warm else false.B), dim, rounded))
  }

  io.pixel.r := channel(p00.r, p01.r, p10.r, p11.r)
  io.pixel.g := channel(p00.g, p01.g, p10.g, p11.g)
  io.pixel.b := channel(p00.b, p01.b, p10.b, p11.b, blue = true)
  io.visible := ShiftRegister(requested && slowNext < nextLine, Latency, false.B, true.B)
  io.underflow := requested && slowNext >= nextLine
}

/** The SDRAM-based arcade ports already use almost every block RAM. */
class GameBubDistributedLineRam(depth: Int, bits: Int) extends ExtModule(
  Map("DEPTH" -> depth, "BITS" -> bits, "ADDRESS" -> log2Ceil(depth))) {
  val io = FlatIO(new Bundle {
    val clk = Input(Clock())
    val write_enable = Input(Bool())
    val write_address = Input(UInt(log2Ceil(depth).W))
    val write_data = Input(UInt(bits.W))
    val read_enable = Input(Bool())
    val read_address = Input(UInt(log2Ceil(depth).W))
    val read_data = Output(UInt(bits.W))
  })
  setInline("GameBubDistributedLineRam.sv",
    """module GameBubDistributedLineRam #(parameter DEPTH=248, BITS=24, ADDRESS=8) (
      |  input logic clk, write_enable,
      |  input logic [ADDRESS-1:0] write_address,
      |  input logic [BITS-1:0] write_data,
      |  input logic read_enable,
      |  input logic [ADDRESS-1:0] read_address,
      |  output logic [BITS-1:0] read_data
      |);
      |  (* ram_style = "distributed" *) logic [BITS-1:0] memory [0:DEPTH-1];
      |  always_ff @(posedge clk) begin
      |    if (write_enable) memory[write_address] <= write_data;
      |    if (read_enable) read_data <= memory[read_address];
      |  end
      |endmodule
      |""".stripMargin)
}

/** Prefetch an entire source column strip, or an individual HDMI row. The
  * existing display store holds two groups, with the low index bit choosing
  * the slot. Moving the reader to the next group frees the preceding slot.
  */
class GameBubStripPrefetch(width: Int, height: Int, stripBits: Int, indexBits: Int,
    firstDirectRows: Int = 0, serial: Boolean = false) extends Module {
  val io = IO(new Bundle {
    val frameStart = Input(Bool())
    val enable = Input(Bool())
    val bank = Input(Bool())
    val rotated = Input(Bool())
    val line = Input(UInt(log2Ceil(width.max(height) + 1).W))
    val pictureWidth = Input(UInt(log2Ceil(width + 1).W))
    val cache0 = Input(UInt((indexBits + 3).W))
    val cache1 = Input(UInt((indexBits + 3).W))
    val ready = Output(Bool())
    val request = Output(Bool())
    val first = Output(Bool())
    val index = Output(UInt(indexBits.W))
  })
  require(width > 0 && height > 0 && stripBits > 0)

  val tailRow = Mux(io.line >= firstDirectRows.U, io.line - firstDirectRows.U, 0.U)
  val current = Mux(io.rotated, io.line >> stripBits, tailRow)(indexBits - 1, 0)
  val groups = Mux(io.rotated, (io.pictureWidth +& ((1 << stripBits) - 1).U) >> stripBits,
    (height - firstDirectRows).U)
  val tag = Cat(1.U(1.W), io.bank, io.rotated, current)
  io.ready := (!io.rotated && io.line < firstDirectRows.U) ||
    Mux(current(0), io.cache1, io.cache0) === tag

  val cursor = RegInit(0.U((indexBits + 1).W))
  val primed = RegInit(false.B)
  val first = RegInit(true.B)
  val pending = RegInit(false.B)
  val pendingIndex = Reg(UInt(indexBits.W))
  val pendingTag = Cat(1.U(1.W), io.bank, io.rotated, pendingIndex)
  val done = Mux(pendingIndex(0), io.cache1, io.cache0) === pendingTag
  when (pending && done) { pending := false.B }
  val request = io.enable && primed && !io.frameStart &&
    cursor < groups && cursor <= current +& 1.U && (if (serial) !pending else true.B)
  io.request := request
  io.first := first
  io.index := cursor(indexBits - 1, 0)
  when (io.frameStart || !io.enable) {
    primed := false.B
    first := true.B
    pending := false.B
  } .elsewhen (!primed) {
    cursor := current
    primed := true.B
  } .elsewhen (request) {
    cursor := cursor + 1.U
    first := false.B
    pending := true.B
    pendingIndex := io.index
  }
}

/** Rev4 presentation register and screen-space FPS display. */
object GameBubPresentation {
  // Some frame stores already have an integer-fit scanout with fixed memory deadlines.
  def directIntegerFit(control: UInt): Bool =
    control(8) && control(1, 0) === 0.U && !control(3) && !control(4)

  def connect(scaler: GameBubScaler, control: UInt, legacyMode: UInt, legacySoft: Bool,
      rotated: Bool = false.B): Unit = {
    val scaling = control(1, 0)
    val wide = control(3)
    val style = control(7, 6)
    val bilinear = MuxLookup(style, Mux(wide, 12.U, 2.U))(Seq(
      1.U -> Mux(wide, 12.U, 4.U),
      2.U -> Mux(wide, 13.U, 5.U),
      3.U -> Mux(wide, 14.U, 7.U)))
    val mode = MuxLookup(scaling, bilinear)(Seq(
      0.U -> Mux(wide, 10.U, 8.U),
      1.U -> Mux(wide, 11.U, 1.U)))
    scaler.io.nextMode := Mux(control(8), Cat(rotated, mode), legacyMode)
    scaler.io.nextSoft := Mux(control(8), control(2), legacySoft)
    scaler.io.nextScanlines := control(8) && control(4)
  }
}

/** Counts source vblank edges in one-second windows, in the system clock domain. */
class GameBubFrameRate(clockHz: Int) extends Module {
  val io = IO(new Bundle {
    val vblank = Input(Bool())
    val digits = Output(UInt(8.W))
  })
  val count = RegInit(0.U(8.W))
  val digits = RegInit(0.U(8.W))
  val edge = io.vblank && !RegNext(io.vblank, false.B)
  val next = Mux(edge && count =/= "h99".U,
    count + Mux(count(3, 0) === 9.U, 7.U, 1.U), count)
  val timer = Counter(clockHz)
  when (timer.inc()) {
    digits := next
    count := 0.U
  } .otherwise {
    count := next
  }
  io.digits := digits
}

/** A 3×5 bitmap font drawn at 2×, with a fixed margin from the output origin. */
class GameBubFpsOverlay extends Module {
  val io = IO(new Bundle {
    val enabled = Input(Bool())
    val digits = Input(UInt(8.W))
    val x = Input(UInt(10.W))
    val y = Input(UInt(10.W))
    val box = Output(Bool())
    val ink = Output(Bool())
  })
  val font = VecInit(Seq(
    "111101101101111", "010110010010111", "111001111100111", "111001111001111",
    "101101111001001", "111100111001111", "111100111101111", "111001010010010",
    "111101111101111", "111101111001111", "111100110100100", "110101110100100",
    "111100111001111").map(bits => ("b" + bits).U(15.W)))
  val x = io.x - 6.U
  val y = io.y - 6.U
  val col = x(5, 1)
  val row = y(3, 1)
  val slot = col >> 2
  val glyph = MuxLookup(slot, 0.U)(Seq(
    0.U -> 10.U, 1.U -> 11.U, 2.U -> 12.U,
    4.U -> io.digits(7, 4), 5.U -> io.digits(3, 0)))
  val pixel = row * 3.U + col(1, 0)
  io.box := io.enabled && io.x >= 4.U && io.x < 54.U && io.y >= 4.U && io.y < 18.U
  io.ink := io.box && io.x >= 6.U && io.y >= 6.U && y < 10.U &&
    x < 46.U && col(1, 0) < 3.U && slot =/= 3.U &&
    (font(glyph) >> (14.U - pixel))(0)
}
