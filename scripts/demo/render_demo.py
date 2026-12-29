#!/usr/bin/env python3
"""Render crisp, mobile-readable Ghostty (Vesper Obsidian) demo assets for memflush (mfl).

Produces:
  - assets/demo/mfl-demo.mp4         (1280x800, 30 FPS, H.264 yuv420p, +faststart, < 1 MB)
  - assets/demo/mfl-demo.gif         (1280x800, 15 FPS, two-pass ffmpeg palette, loop=0, < 1.5 MB)
  - assets/demo/mfl-demo-poster.png  (1280x800 lossless PNG of the final completed screen)

Requires Pillow and ffmpeg on PATH.
"""

from __future__ import annotations

import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
OUT_DIR = ROOT / "assets" / "demo"
OUT_GIF = OUT_DIR / "mfl-demo.gif"
OUT_MP4 = OUT_DIR / "mfl-demo.mp4"
OUT_POSTER = OUT_DIR / "mfl-demo-poster.png"

FONT_DIR = Path("/home/dev/.local/share/fonts/jetbrains-mono")
FONT_SIZE = 21
TITLE_SIZE = 16
F_REG = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Regular.ttf"), FONT_SIZE)
F_MED = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Medium.ttf"), FONT_SIZE)
F_BOLD = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), FONT_SIZE)
F_TITLE = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Medium.ttf"), TITLE_SIZE)

# Exact Ghostty Vesper Obsidian palette (~/.config/ghostty/config)
BG = (12, 12, 14)            # #0c0c0e
BG_BAR = (20, 20, 24)        # #141418
BORDER = (46, 46, 56)        # subtle window frame
FG = (230, 230, 235)         # #e6e6eb
WHITE = (255, 255, 255)      # #ffffff
DIM = (138, 138, 152)
MUTED = (82, 82, 94)         # #52525e
RED = (255, 107, 139)        # #ff6b8b
GREEN = (166, 226, 46)       # #a6e22e
GREEN_B = (184, 242, 77)     # #b8f24d
AMBER = (255, 203, 107)      # #ffcb6b
PEACH = (255, 199, 153)      # #ffc799
BLUE = (112, 176, 255)       # #70b0ff
CYAN = (86, 226, 198)        # #56e2c6

# 16:10 canvas with generous padding and large readable typography
W, H = 1280, 800
BAR_H = 52
PAD_X = 44
PAD_TOP = 30
LINE_H = 33
FPS = 30

Span = tuple[str, tuple[int, int, int], str]
Line = list[Span]


def font_for(weight: str) -> ImageFont.FreeTypeFont:
    if weight == "bold":
        return F_BOLD
    if weight == "med":
        return F_MED
    return F_REG


def build_base() -> Image.Image:
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    d.rectangle((0, 0, W, BAR_H), fill=BG_BAR)
    d.line((0, BAR_H, W, BAR_H), fill=BORDER, width=1)
    d.rectangle((0, 0, W - 1, H - 1), outline=BORDER, width=2)

    cy = BAR_H // 2
    for i, col in enumerate((RED, AMBER, GREEN)):
        cx = 28 + i * 24
        d.ellipse((cx - 7, cy - 7, cx + 7, cy + 7), fill=col)

    title = "ghostty | memflush v0.3.0"
    tw = d.textlength(title, font=F_TITLE)
    d.text(((W - tw) / 2, cy - TITLE_SIZE * 0.62), title, font=F_TITLE, fill=DIM)

    right = "~/projects/memflush"
    rw = d.textlength(right, font=F_TITLE)
    d.text((W - 28 - rw, cy - TITLE_SIZE * 0.62), right, font=F_TITLE, fill=MUTED)
    return img


BASE_IMG = build_base()


def render_lines(lines: list[Line], cursor: tuple[int, float] | None = None) -> Image.Image:
    img = BASE_IMG.copy()
    d = ImageDraw.Draw(img)
    y = BAR_H + PAD_TOP
    for r_idx, spans in enumerate(lines):
        x = PAD_X
        for text, col, weight in spans:
            f = font_for(weight)
            d.text((x, y), text, font=f, fill=col)
            x += d.textlength(text, font=f)
        if cursor is not None and r_idx == cursor[0]:
            cx = cursor[1]
            d.rectangle((cx + 3, y + 2, cx + 15, y + FONT_SIZE + 4), fill=WHITE)
        y += LINE_H
    return img


def measure(spans: Line) -> float:
    tmp = ImageDraw.Draw(BASE_IMG)
    return sum(tmp.textlength(t, font=font_for(w)) for t, _, w in spans)


def build_frames() -> list[Image.Image]:
    """Build exact 30 FPS timeline (~6.6s total, zero blank first frame)."""
    frames: list[Image.Image] = []
    lines: list[Line] = []
    prompt: Line = [("memflush ", BLUE, "bold"), ("git:(main) ", PEACH, "reg"), ("$ ", GREEN, "bold")]

    def hold(img: Image.Image, n_frames: int) -> None:
        for _ in range(n_frames):
            frames.append(img)

    # Frame 1 MUST already show the terminal prompt and command (never blank).
    cmd1 = 'opencode --standalone -p "explain src/proxy.rs in 2 lines"'
    start_shown = "opencode "
    cur0 = prompt + [(start_shown, WHITE, "med")]
    hold(render_lines([cur0], cursor=(0, PAD_X + measure(cur0))), 6)  # 0.20s

    # Fast snappy chunked reveal for the rest of cmd1 (~0.70s total, ~17ms/char feel).
    rest1 = cmd1[len(start_shown):]
    step = 3
    for end in range(step, len(rest1) + step, step):
        shown = start_shown + rest1[:end]
        cur = prompt + [(shown, WHITE, "med")]
        hold(render_lines([cur], cursor=(0, PAD_X + measure(cur))), 1)

    lines.append(prompt + [(cmd1, WHITE, "med")])
    hold(render_lines(lines), 10)  # 0.33s after pressing Enter

    # OpenCode output appears quickly (~0.57s total).
    model_line: Line = [
        ("  model  ", DIM, "reg"),
        ("memflush/openai/gpt-oss-20b ", CYAN, "reg"),
        ("(groq via :8787)", DIM, "reg"),
    ]
    lines.append(model_line)
    hold(render_lines(lines), 7)  # 0.23s
    lines.append([])
    lines.append([("  Loopback HTTP/1.1 proxy with route, method, and 32 MiB guards.", FG, "reg")])
    hold(render_lines(lines), 5)  # 0.17s
    lines.append([("  Streams SSE live, reads head+tail usage, fail-opens on bad JSON.", FG, "reg")])
    lines.append([])
    hold(render_lines(lines), 24)  # 0.80s pause before stats command

    # Run `mfl stats --rate groq` snappily (~0.60s).
    cmd2 = "mfl stats --rate groq"
    row_idx = len(lines)
    for end in range(2, len(cmd2) + 2, 2):
        shown = cmd2[:end]
        cur = prompt + [(shown, WHITE, "med")]
        hold(render_lines(lines + [cur], cursor=(row_idx, PAD_X + measure(cur))), 1)
    cur_end = prompt + [(cmd2, WHITE, "med")]
    hold(render_lines(lines + [cur_end], cursor=(row_idx, PAD_X + measure(cur_end))), 6)

    lines.append(prompt + [(cmd2, WHITE, "med")])
    hold(render_lines(lines), 8)  # 0.27s before table snaps in

    # Render the full stats table immediately (no slow line-by-line crawl).
    rule = "-" * 68
    stats_lines: list[Line] = [
        [("memflush v0.3.0 | proxy summary", CYAN, "bold")],
        [(rule, MUTED, "reg")],
        [("  Requests   ", DIM, "reg"), ("        18", FG, "reg"), ("     Raw payload   ", DIM, "reg"), ("    1.4 MB", FG, "reg")],
        [("  Flushes    ", DIM, "reg"), ("1 (0 free)", FG, "reg"), ("     Sent payload  ", DIM, "reg"), ("  890.2 KB", FG, "reg")],
        [("  Sticky     ", DIM, "reg"), ("         9", GREEN_B, "reg"), ("     Trimmed       ", DIM, "reg"), ("  543.4 KB", FG, "reg")],
        [("  Evicted    ", DIM, "reg"), ("     23.8K", FG, "reg"), ("     Cache hit     ", DIM, "reg"), ("     88.4%", GREEN_B, "bold")],
        [("  Est. net   ", DIM, "reg"), ("     $0.03", GREEN_B, "bold"), ("     Payload cut   ", DIM, "reg"), ("####------", GREEN, "reg"), (" 37.9%", GREEN_B, "bold")],
        [("  Guards     ", DIM, "reg"), ("gate_skips=6  passthrough=2  fail_opens=0", FG, "reg")],
        [(rule, MUTED, "reg")],
        [("  Provider   Reqs Flush Sticky      Raw       Out  Cache%  Cut", DIM, "reg")],
        [("  groq       ", WHITE, "bold"), ("  18     1      9   1.4 MB  890.2 KB   88.4%  ", FG, "reg"), ("###---", GREEN, "reg"), ("  38%", GREEN_B, "bold")],
        [(rule, MUTED, "reg")],
        [("  Live proxy ", CYAN, "reg"), ("sessions=1  cliff=55000  cooldown=30t  fail_opens=0", FG, "reg")],
    ]
    lines.extend(stats_lines)
    final_img = render_lines(lines)
    # Hold the completed stats screen for 3.0s (90 frames @ 30 FPS).
    hold(final_img, 90)

    return frames


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    frames = build_frames()
    duration_s = len(frames) / FPS

    # Save lossless poster PNG from the final frame.
    frames[-1].save(OUT_POSTER, optimize=True)

    tmp_dir = Path(tempfile.mkdtemp(prefix="mfl-demo-frames-"))
    try:
        # Deduplicate saves by caching identical consecutive image objects.
        last_img = None
        last_path = None
        for idx, im in enumerate(frames):
            out = tmp_dir / f"frame_{idx:04d}.png"
            if im is last_img and last_path is not None:
                out.hardlink_to(last_path)
            else:
                im.save(out)
                last_img = im
                last_path = out

        pattern = str(tmp_dir / "frame_%04d.png")

        # 1. Crisp 30 FPS H.264 MP4 (< 1 MB)
        subprocess.run(
            [
                "ffmpeg",
                "-y",
                "-loglevel",
                "error",
                "-framerate",
                str(FPS),
                "-i",
                pattern,
                "-c:v",
                "libx264",
                "-preset",
                "slow",
                "-crf",
                "22",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                str(OUT_MP4),
            ],
            check=True,
        )

        # 2. Two-pass 15 FPS palette GIF (< 1.5 MB, loop=0)
        palette = str(tmp_dir / "palette.png")
        subprocess.run(
            [
                "ffmpeg",
                "-y",
                "-loglevel",
                "error",
                "-framerate",
                str(FPS),
                "-i",
                pattern,
                "-vf",
                "fps=15,palettegen=max_colors=64:stats_mode=diff",
                palette,
            ],
            check=True,
        )
        subprocess.run(
            [
                "ffmpeg",
                "-y",
                "-loglevel",
                "error",
                "-framerate",
                str(FPS),
                "-i",
                pattern,
                "-i",
                palette,
                "-lavfi",
                "fps=15 [x]; [x][1:v] paletteuse=dither=none:diff_mode=rectangle",
                "-loop",
                "0",
                str(OUT_GIF),
            ],
            check=True,
        )
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)

    print(
        f"Rendered {len(frames)} frames ({duration_s:.2f}s @ {FPS} FPS):\n"
        f"  {OUT_GIF.name}: {OUT_GIF.stat().st_size / 1024:.1f} KB\n"
        f"  {OUT_MP4.name}: {OUT_MP4.stat().st_size / 1024:.1f} KB\n"
        f"  {OUT_POSTER.name}: {OUT_POSTER.stat().st_size / 1024:.1f} KB"
    )


if __name__ == "__main__":
    main()
