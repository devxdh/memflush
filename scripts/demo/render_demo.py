#!/usr/bin/env python3
"""Render a clean, unhurried Ghostty (Vesper Obsidian) CLI demo GIF for memflush (mfl).

Matches the exact Vesper Obsidian palette from ~/.config/ghostty/config:
  1. mfl init opencode --upstream groq --env-key GROQ_API_KEY --model openai/gpt-oss-20b
  2. mfl smoke groq --env-file .env
  3. opencode --standalone -p "summarize src/proxy.rs in 2 lines"
  4. mfl stats --rate groq

Produces:
  - assets/demo/mfl-demo.gif         (960x560, shared palette, variable hold timings)
  - assets/demo/mfl-demo-poster.png  (960x560 still frame of the final stats screen)
"""

from __future__ import annotations

from pathlib import Path
from typing import Iterable

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
OUT_DIR = ROOT / "assets" / "demo"
OUT_GIF = OUT_DIR / "mfl-demo.gif"
OUT_POSTER = OUT_DIR / "mfl-demo-poster.png"

FONT_DIR = Path("/home/dev/.local/share/fonts/jetbrains-mono")
F_REG = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Regular.ttf"), 14)
F_MED = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Medium.ttf"), 14)
F_BOLD = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), 14)
F_TITLE = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Medium.ttf"), 13)

# Exact Ghostty Vesper Obsidian palette (~/.config/ghostty/config)
BG = (12, 12, 14)            # #0c0c0e
BG_BAR = (20, 20, 24)        # #141418
BORDER = (42, 42, 50)        # subtle frame border
FG = (230, 230, 235)         # #e6e6eb
WHITE = (255, 255, 255)      # #ffffff
DIM = (128, 128, 140)
MUTED = (82, 82, 94)         # #52525e (palette 8)
RED = (255, 107, 139)        # #ff6b8b (palette 1)
GREEN = (166, 226, 46)       # #a6e22e (palette 2)
GREEN_B = (184, 242, 77)     # #b8f24d (palette 10)
AMBER = (255, 203, 107)      # #ffcb6b (palette 3)
PEACH = (255, 199, 153)      # #ffc799 (palette 11)
BLUE = (112, 176, 255)       # #70b0ff (palette 4)
CYAN = (86, 226, 198)        # #56e2c6 (palette 6)
CYAN_B = (100, 216, 203)     # #64d8cb (palette 14)

W, H = 960, 608
BAR_H = 38
PAD_X = 24
PAD_TOP = 16
LINE_H = 23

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
    d.rectangle((0, 0, W - 1, H - 1), outline=BORDER, width=1)

    cy = BAR_H // 2
    for i, col in enumerate((RED, AMBER, GREEN)):
        cx = 20 + i * 18
        d.ellipse((cx - 5, cy - 5, cx + 5, cy + 5), fill=col)

    title = "ghostty  |  memflush v0.3.0"
    tw = d.textlength(title, font=F_TITLE)
    d.text(((W - tw) / 2, cy - F_TITLE.size * 0.56), title, font=F_TITLE, fill=DIM)

    right = "~/projects/memflush"
    rw = d.textlength(right, font=F_TITLE)
    d.text((W - 20 - rw, cy - F_TITLE.size * 0.56), right, font=F_TITLE, fill=MUTED)
    return img


BASE_IMG = build_base()
MAX_ROWS = (H - BAR_H - PAD_TOP - 16) // LINE_H


def render_lines(lines: list[Line], cursor: tuple[int, float] | None = None) -> Image.Image:
    img = BASE_IMG.copy()
    d = ImageDraw.Draw(img)
    visible = lines[-MAX_ROWS:]
    y = BAR_H + PAD_TOP
    for r_idx, spans in enumerate(visible):
        x = PAD_X
        for text, col, weight in spans:
            f = font_for(weight)
            d.text((x, y), text, font=f, fill=col)
            x += d.textlength(text, font=f)
        if cursor is not None and r_idx == cursor[0]:
            cx = cursor[1]
            d.rectangle((cx + 2, y + 2, cx + 10, y + 17), fill=WHITE)
        y += LINE_H
    return img


def measure(spans: Line) -> float:
    tmp = ImageDraw.Draw(BASE_IMG)
    return sum(tmp.textlength(t, font=font_for(w)) for t, _, w in spans)


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    frames: list[tuple[Image.Image, int]] = []
    lines: list[Line] = []

    def snap(ms: int) -> None:
        frames.append((render_lines(lines), ms))

    def clear() -> None:
        lines.clear()

    def type_cmd(cmd: str, char_ms: int = 44, hold_ms: int = 450) -> None:
        # Clean zsh-style prompt matching Vesper Obsidian colors
        prefix: Line = [("memflush ", BLUE, "bold"), ("git:(main) ", PEACH, "reg"), ("$ ", GREEN, "bold")]
        for i in range(1, len(cmd) + 1):
            cur: Line = prefix + [(cmd[:i], WHITE, "med")]
            full = lines + [cur]
            row_idx = min(len(full), MAX_ROWS) - 1
            cx = PAD_X + measure(cur)
            frames.append((render_lines(full, cursor=(row_idx, cx)), char_ms))
        lines.append(prefix + [(cmd, WHITE, "med")])
        snap(hold_ms)

    def emit(new_lines: Iterable[Line], step_ms: int = 135, pause_ms: int = 0) -> None:
        for ln in new_lines:
            lines.append(ln)
            snap(step_ms)
        if pause_ms:
            snap(pause_ms)

    # Scene 1: Set up OpenCode with Groq via mfl init
    snap(650)
    type_cmd("mfl init opencode --upstream groq --env-key GROQ_API_KEY \\", char_ms=34, hold_ms=160)
    lines.append([("  --model openai/gpt-oss-20b", WHITE, "med")])
    snap(480)
    emit(
        [
            [("  opencode ", WHITE, "med"), ("existing    ", DIM, "reg"), ("GROQ_API_KEY: set", GREEN, "reg")],
            [("  proxy    ", WHITE, "med"), ("started on http://127.0.0.1:8787 (systemd)", GREEN, "reg")],
            [("  opencode ", WHITE, "med"), ("configured -> ~/.config/opencode/opencode.json ", FG, "reg"), ("(backup saved)", DIM, "reg")],
            [],
            [("Done:", WHITE, "bold")],
            [("  agents   ", DIM, "reg"), ("opencode", FG, "reg")],
            [("  proxy    ", DIM, "reg"), ("http://127.0.0.1:8787", CYAN, "reg")],
            [("  next     ", DIM, "reg"), ("mfl smoke", GREEN_B, "med")],
            [],
        ],
        step_ms=150,
        pause_ms=1900,
    )

    # Scene 2: Verify live proxy and Groq TLS + SSE routes
    type_cmd("mfl smoke groq --env-file .env", char_ms=42, hold_ms=480)
    emit(
        [
            [("mfl smoke (v0.3.0)", CYAN, "bold")],
            [("  target: http://127.0.0.1:8787 (live daemon)", DIM, "reg")],
            [],
            [("Local proxy checks:", WHITE, "bold")],
            [("  [PASS] ", GREEN_B, "bold"), ("GET /__memflush/health -> HTTP 200", FG, "reg")],
            [("  [PASS] ", GREEN_B, "bold"), ("GET /__memflush/stats -> HTTP 200", FG, "reg")],
            [("  [PASS] ", GREEN_B, "bold"), ("POST /v1/not-a-route -> HTTP 404 (fail-closed)", FG, "reg")],
            [("  [PASS] ", GREEN_B, "bold"), ("TRACE /v1/messages -> HTTP 405 (method guard)", FG, "reg")],
            [],
            [("Live upstream TLS + SSE checks:", WHITE, "bold")],
            [("  [PASS] ", GREEN_B, "bold"), ("groq /chat/completions (openai/gpt-oss-20b) -> HTTP 200, 16 SSE (716 ms)", FG, "reg")],
            [("  [PASS] ", GREEN_B, "bold"), ("groq /responses passthrough -> HTTP 200, 41 SSE (424 ms)", FG, "reg")],
            [],
            [("Summary: ", WHITE, "bold"), ("6 passed, 0 skipped, 0 failed", GREEN_B, "bold")],
        ],
        step_ms=145,
        pause_ms=2300,
    )

    # Scene 3: Run a real OpenCode prompt through mfl + Groq, then check mfl stats
    clear()
    snap(450)
    type_cmd('opencode --standalone -p "explain src/proxy.rs in 2 lines"', char_ms=40, hold_ms=650)
    emit(
        [
            [("  model  ", DIM, "reg"), ("memflush/openai/gpt-oss-20b ", CYAN, "reg"), ("(via 127.0.0.1:8787/p/groq/openai/v1)", DIM, "reg")],
            [],
            [("  src/proxy.rs runs a loopback HTTP/1.1 reverse proxy with strict route,", FG, "reg")],
            [("  method, and 32 MiB size guards before forwarding to Anthropic or OpenAI.", FG, "reg")],
            [("  It streams SSE responses live, captures head+tail usage tokens, and", FG, "reg")],
            [("  fail-opens to raw bytes if JSON parsing ever fails.", FG, "reg")],
            [],
        ],
        step_ms=180,
        pause_ms=2100,
    )

    # Scene 4: Show mfl stats cleanly with generous hold so every number is readable
    type_cmd("mfl stats --rate groq", char_ms=48, hold_ms=520)
    rule = "--------------------------------------------------------------------"
    emit(
        [
            [("memflush v0.3.0 | proxy summary", CYAN, "bold")],
            [(rule, MUTED, "reg")],
            [("  Requests   ", DIM, "reg"), ("        18", FG, "reg"), ("      Raw payload   ", DIM, "reg"), ("    1.4 MB", FG, "reg")],
            [("  Flushes    ", DIM, "reg"), ("1 (0 free)", FG, "reg"), ("      Sent payload  ", DIM, "reg"), ("  890.2 KB", FG, "reg")],
            [("  Sticky     ", DIM, "reg"), ("         9", GREEN_B, "reg"), ("      Trimmed       ", DIM, "reg"), ("  543.4 KB", FG, "reg")],
            [("  Evicted    ", DIM, "reg"), ("     23.8K", FG, "reg"), ("      Cache hit     ", DIM, "reg"), ("     88.4%", GREEN_B, "bold")],
            [("  Est. net   ", DIM, "reg"), ("     $0.03", GREEN_B, "bold"), ("      Payload cut   ", DIM, "reg"), ("####------", GREEN, "reg"), (" 37.9%", GREEN_B, "bold")],
            [("  Guards     ", DIM, "reg"), ("gate_skips=6  passthrough=2  fail_opens=0", FG, "reg")],
            [(rule, MUTED, "reg")],
            [("  Provider     Reqs Flush Sticky       Raw       Out  Cache%  Cut", DIM, "reg")],
            [("  groq         ", WHITE, "bold"), ("  18     1      9    1.4 MB  890.2 KB   88.4%  ", FG, "reg"), ("###-----", GREEN, "reg"), ("  38%", GREEN_B, "bold")],
            [(rule, MUTED, "reg")],
            [("  Live proxy ", CYAN, "reg"), ("sessions=1  cliff=55000  cooldown=30t  fail_opens=0  bypass=false", FG, "reg")],
        ],
        step_ms=135,
        pause_ms=3600,
    )

    # Save poster frame of the final stats screen
    poster = frames[-1][0]
    poster.save(OUT_POSTER, optimize=True)

    # Shared global palette across all scenes for crisp, tiny GIF output
    sample = Image.new("RGB", (W, H * 2), BG)
    sample.paste(frames[len(frames) // 2][0], (0, 0))
    sample.paste(frames[-1][0], (0, H))
    shared_pal = sample.quantize(colors=64, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)

    pil_imgs = [im.quantize(palette=shared_pal, dither=Image.Dither.NONE) for im, _ in frames]
    durations = [dur for _, dur in frames]
    pil_imgs[0].save(
        OUT_GIF,
        save_all=True,
        append_images=pil_imgs[1:],
        duration=durations,
        loop=0,
        optimize=True,
        disposal=1,
    )
    total_s = sum(durations) / 1000.0
    print(f"Wrote {OUT_GIF} ({OUT_GIF.stat().st_size / 1024:.1f} KB, {len(frames)} frames, {total_s:.1f}s)")
    print(f"Wrote {OUT_POSTER} ({OUT_POSTER.stat().st_size / 1024:.1f} KB)")


if __name__ == "__main__":
    main()
