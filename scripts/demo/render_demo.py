#!/usr/bin/env python3
"""Render silky-smooth, full-flow terminal demo assets for memflush (mfl).

Covers all 4 steps in a clean, unhurried 60 FPS timeline:
  1. Setup   : mfl init opencode --upstream groq --env-key GROQ_API_KEY --model openai/gpt-oss-20b
  2. Verify  : mfl smoke groq --env-file .env
  3. Prompt  : opencode --standalone -p "explain src/proxy.rs in 2 lines"
  4. Stats   : mfl stats --rate groq

Produces:
  - assets/demo/mfl-demo.mp4         (1280x800, 60 FPS, H.264 crf 16, yuv420p, +faststart)
  - assets/demo/mfl-demo.gif         (1280x800, 30 FPS, 256-color two-pass ffmpeg palette, loop=0)
  - assets/demo/mfl-demo-poster.png  (1280x800 lossless PNG of the final completed frame)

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

# Clean dark palette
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
PEACH = (255, 199, 153)      # #ffc799
BLUE = (112, 176, 255)       # #70b0ff
CYAN = (86, 226, 198)        # #56e2c6

W, H = 1280, 800
BAR_H = 52
PAD_X = 44
PAD_TOP = 30
LINE_H = 33
FPS = 60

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
    for i, col in enumerate((RED, (255, 203, 107), GREEN)):
        cx = 28 + i * 24
        d.ellipse((cx - 7, cy - 7, cx + 7, cy + 7), fill=col)

    title = "memflush v0.3.0"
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


def build_frames() -> tuple[list[Image.Image], Image.Image]:
    """Build smooth 60 FPS timeline covering setup -> verify -> prompt -> stats."""
    frames: list[Image.Image] = []
    lines: list[Line] = []
    prompt: Line = [("memflush ", BLUE, "bold"), ("git:(main) ", PEACH, "reg"), ("$ ", GREEN, "bold")]

    def hold(img: Image.Image, seconds: float) -> None:
        n = max(1, round(seconds * FPS))
        for _ in range(n):
            frames.append(img)

    def type_smooth(
        cmd: str,
        *,
        start_prefix: str = "",
        with_prompt: bool = True,
        frames_per_char: int = 2,
    ) -> None:
        """Reveal exactly 1 character per step for butter-smooth typing."""
        pfx: Line = prompt if with_prompt else [("  ", FG, "reg")]
        row_idx = len(lines)
        start_idx = len(start_prefix)
        for i in range(start_idx, len(cmd) + 1):
            shown = cmd[:i]
            cur = pfx + [(shown, WHITE, "med")]
            img = render_lines(lines + [cur], cursor=(row_idx, PAD_X + measure(cur)))
            for _ in range(frames_per_char):
                frames.append(img)
        lines.append(pfx + [(cmd, WHITE, "med")])

    # --- Scene 1: Setup (mfl init) ---
    # Frame 1 already shows prompt + command start (never a blank screen).
    cmd1_a = "mfl init opencode --upstream groq --env-key GROQ_API_KEY \\"
    cmd1_b = "--model openai/gpt-oss-20b"
    start1 = "mfl init "
    cur0 = prompt + [(start1, WHITE, "med")]
    hold(render_lines([cur0], cursor=(0, PAD_X + measure(cur0))), 0.25)

    type_smooth(cmd1_a, start_prefix=start1, frames_per_char=2)
    type_smooth(cmd1_b, with_prompt=False, frames_per_char=2)
    hold(render_lines(lines), 0.32)

    init_out: list[Line] = [
        [("  opencode ", WHITE, "med"), ("existing  ", DIM, "reg"), ("GROQ_API_KEY: set", GREEN, "reg")],
        [("  proxy    ", WHITE, "med"), ("started on http://127.0.0.1:8787 (systemd)", GREEN, "reg")],
        [("  opencode ", WHITE, "med"), ("configured -> ~/.config/opencode/opencode.json ", FG, "reg"), ("(backup saved)", DIM, "reg")],
        [("  Done:    ", WHITE, "bold"), ("agents=opencode  proxy=127.0.0.1:8787  next=mfl smoke", CYAN, "reg")],
        [],
    ]
    for ln in init_out:
        lines.append(ln)
        hold(render_lines(lines), 0.085)
    hold(render_lines(lines), 1.45)

    # --- Scene 2: Verify (mfl smoke) ---
    type_smooth("mfl smoke groq --env-file .env", frames_per_char=2)
    hold(render_lines(lines), 0.30)

    smoke_out: list[Line] = [
        [("  target: http://127.0.0.1:8787 (live daemon)", DIM, "reg")],
        [],
        [("  [PASS] ", GREEN_B, "bold"), ("GET /__memflush/health -> HTTP 200", FG, "reg")],
        [("  [PASS] ", GREEN_B, "bold"), ("GET /__memflush/stats  -> HTTP 200", FG, "reg")],
        [("  [PASS] ", GREEN_B, "bold"), ("POST /v1/not-a-route   -> HTTP 404 (fail-closed)", FG, "reg")],
        [("  [PASS] ", GREEN_B, "bold"), ("TRACE /v1/messages     -> HTTP 405 (method guard)", FG, "reg")],
        [("  [PASS] ", GREEN_B, "bold"), ("groq /chat/completions -> HTTP 200, 16 SSE (716 ms)", FG, "reg")],
        [("  [PASS] ", GREEN_B, "bold"), ("groq /responses pass   -> HTTP 200, 41 SSE (424 ms)", FG, "reg")],
        [],
        [("Summary: ", WHITE, "bold"), ("6 passed, 0 skipped, 0 failed", GREEN_B, "bold")],
    ]
    for ln in smoke_out:
        lines.append(ln)
        hold(render_lines(lines), 0.08)

    mid_snapshot = render_lines(lines)
    hold(mid_snapshot, 1.90)

    # --- Scene 3: OpenCode prompt through local proxy + Groq ---
    lines.clear()
    hold(render_lines(lines + [prompt], cursor=(0, PAD_X + measure(prompt))), 0.20)
    cmd3 = 'opencode --standalone -p "explain src/proxy.rs in 2 lines"'
    type_smooth(cmd3, frames_per_char=2)
    hold(render_lines(lines), 0.35)

    lines.append([
        ("  model  ", DIM, "reg"),
        ("memflush/openai/gpt-oss-20b ", CYAN, "reg"),
        ("(groq via :8787)", DIM, "reg"),
    ])
    hold(render_lines(lines), 0.24)
    lines.append([])
    lines.append([("  Loopback HTTP/1.1 proxy with route, method, and 32 MiB guards.", FG, "reg")])
    hold(render_lines(lines), 0.22)
    lines.append([("  Streams SSE live, reads head+tail usage, fail-opens on bad JSON.", FG, "reg")])
    lines.append([])
    hold(render_lines(lines), 1.35)

    # --- Scene 4: mfl stats ---
    type_smooth("mfl stats --rate groq", frames_per_char=2)
    hold(render_lines(lines), 0.32)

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
    for ln in stats_lines:
        lines.append(ln)
        hold(render_lines(lines), 0.065)

    hold(render_lines(lines), 3.80)
    return frames, mid_snapshot


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    frames, mid_snapshot = build_frames()
    duration_s = len(frames) / FPS

    frames[-1].save(OUT_POSTER, optimize=True)
    mid_snapshot.save("/tmp/mfl-demo-mid-setup-verify.png", optimize=True)

    tmp_dir = Path(tempfile.mkdtemp(prefix="mfl-demo-frames-"))
    try:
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

        # 1. High-quality 60 FPS H.264 MP4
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
                "16",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
                str(OUT_MP4),
            ],
            check=True,
        )

        # 2. Silky-smooth 30 FPS two-pass 256-color palette GIF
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
                "fps=30,palettegen=max_colors=256:stats_mode=diff",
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
                "fps=30 [x]; [x][1:v] paletteuse=dither=none:diff_mode=rectangle",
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
