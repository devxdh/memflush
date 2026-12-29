#!/usr/bin/env python3
"""Render a distinct split-pane proxy demo GIF for memflush (mfl).

Shows a left terminal pane running `mfl init`, `mfl smoke`, and `mfl stats`
alongside a right live Context & Cache Meter illustrating the 55K cliff flush,
sticky stub map, 30-turn cooldown, and warm cache recovery.

Produces:
  - assets/demo/mfl-demo.gif (1020x580, optimized variable-delay palette GIF)
"""

from __future__ import annotations

from pathlib import Path
from typing import Iterable

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parents[2]
OUT_GIF = ROOT / "assets" / "demo" / "mfl-demo.gif"

FONT_DIR = Path("/home/dev/.local/share/fonts/jetbrains-mono")
F_REG = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Regular.ttf"), 14)
F_MED = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Medium.ttf"), 14)
F_BOLD = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), 14)
F_SM = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Regular.ttf"), 12)
F_SM_B = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), 12)
F_BIG = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), 28)
F_TITLE = ImageFont.truetype(str(FONT_DIR / "JetBrainsMono-Bold.ttf"), 13)

# Distinct dark-navy + cyan/emerald palette for memflush (mfl)
BG = (8, 13, 20)           # #080d14
PANEL = (12, 19, 30)       # #0c131e
HEADER = (15, 24, 38)      # #0f1826
CARD = (17, 26, 40)        # #111a28
BORDER = (34, 49, 71)      # #223147
FG = (224, 232, 242)       # #e0e8f2
WHITE = (248, 250, 252)
DIM = (118, 136, 160)
MUTED = (72, 88, 112)
CYAN = (34, 211, 238)      # #22d3ee
EMERALD = (16, 216, 139)   # #10d88b
AMBER = (245, 190, 79)     # #f5be4f
ROSE = (248, 113, 113)     # #f87171

W, H = 1020, 580
HDR_H = 44
PAD = 20
LEFT_W = 636
GAP = 16
RIGHT_X = PAD + LEFT_W + GAP
RIGHT_W = W - RIGHT_X - PAD
BODY_Y = HDR_H + 16
BODY_H = H - BODY_Y - 18
LINE_H = 22

Span = tuple[str, tuple[int, int, int], str]
Line = list[Span]


def font_for(weight: str) -> ImageFont.FreeTypeFont:
    if weight == "bold":
        return F_BOLD
    if weight == "med":
        return F_MED
    return F_REG


def draw_frame(
    lines: list[Line],
    cursor: tuple[int, float] | None,
    *,
    status_pill: tuple[str, tuple[int, int, int]],
    prompt_k: int,
    cache_pct: int,
    event_badge: tuple[str, tuple[int, int, int]],
    sticky_count: int,
    cooldown: int,
    routes_active: tuple[bool, bool, bool],
) -> Image.Image:
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)

    # Outer window border
    d.rounded_rectangle((0, 0, W - 1, H - 1), radius=14, fill=BG, outline=BORDER, width=1)

    # Header bar (clean proxy console style)
    d.rounded_rectangle((1, 1, W - 2, HDR_H), radius=13, fill=HEADER)
    d.rectangle((1, HDR_H - 12, W - 2, HDR_H), fill=HEADER)
    d.line((1, HDR_H, W - 2, HDR_H), fill=BORDER, width=1)

    # Badge icon `mf`
    d.rounded_rectangle((18, 9, 44, 35), radius=7, fill=(9, 36, 44), outline=CYAN, width=1)
    d.text((23, 14), "mf", font=F_SM_B, fill=CYAN)
    d.text((54, 14), "memflush  ", font=F_TITLE, fill=WHITE)
    d.text((132, 14), "127.0.0.1:8787  |  API-key local proxy", font=F_SM, fill=DIM)

    # Right status pill
    pill_txt, pill_col = status_pill
    pw = int(d.textlength(pill_txt, font=F_SM_B)) + 20
    px = W - 18 - pw
    d.rounded_rectangle((px, 11, px + pw, 33), radius=11, fill=CARD, outline=pill_col, width=1)
    d.text((px + 10, 15), pill_txt, font=F_SM_B, fill=pill_col)

    # Left terminal pane
    d.rounded_rectangle(
        (PAD, BODY_Y, PAD + LEFT_W, BODY_Y + BODY_H),
        radius=10,
        fill=PANEL,
        outline=BORDER,
        width=1,
    )
    max_rows = (BODY_H - 28) // LINE_H
    visible = lines[-max_rows:]
    ty = BODY_Y + 14
    for r_idx, spans in enumerate(visible):
        tx = PAD + 16
        for text, col, weight in spans:
            f = font_for(weight)
            d.text((tx, ty), text, font=f, fill=col)
            tx += d.textlength(text, font=f)
        if cursor is not None and r_idx == cursor[0]:
            cx = cursor[1]
            d.rectangle((cx + 2, ty + 2, cx + 10, ty + 16), fill=CYAN)
        ty += LINE_H

    # Right live meter sidebar
    d.rounded_rectangle(
        (RIGHT_X, BODY_Y, RIGHT_X + RIGHT_W, BODY_Y + BODY_H),
        radius=10,
        fill=PANEL,
        outline=BORDER,
        width=1,
    )

    sx = RIGHT_X + 18
    sw = RIGHT_W - 36
    sy = BODY_Y + 16

    d.text((sx, sy), "LIVE CONTEXT METER", font=F_SM_B, fill=DIM)
    sy += 24

    # Context token readout
    p_col = AMBER if prompt_k >= 55 else (EMERALD if event_badge[0] == "FLUSH" else WHITE)
    d.text((sx, sy), f"{prompt_k}K", font=F_BIG, fill=p_col)
    d.text((sx + 78, sy + 12), "/ 80K window", font=F_SM, fill=DIM)
    sy += 44

    # Bar with dashed 55K cliff line
    bar_h = 16
    d.rounded_rectangle((sx, sy, sx + sw, sy + bar_h), radius=6, fill=(26, 38, 56))
    fill_w = int(min(1.0, prompt_k / 80.0) * sw)
    if fill_w > 0:
        d.rounded_rectangle((sx, sy, sx + fill_w, sy + bar_h), radius=6, fill=p_col)
    cliff_x = sx + int((55.0 / 80.0) * sw)
    for dy in range(-5, bar_h + 6, 4):
        d.line((cliff_x, sy + dy, cliff_x, sy + dy + 2), fill=ROSE, width=2)
    d.text((cliff_x - 28, sy + bar_h + 6), "55K cliff", font=F_SM, fill=ROSE)
    sy += bar_h + 32

    # Event badge card
    d.rounded_rectangle((sx, sy, sx + sw, sy + 72), radius=8, fill=CARD, outline=BORDER, width=1)
    d.text((sx + 12, sy + 10), "PROXY EVENT", font=F_SM, fill=DIM)
    ev_txt, ev_col = event_badge
    d.text((sx + 12, sy + 30), ev_txt, font=F_BOLD, fill=ev_col)
    d.text((sx + 12, sy + 51), f"sticky: {sticky_count}  |  cooldown: {cooldown}t", font=F_SM, fill=DIM)
    sy += 88

    # Cache hit card
    d.rounded_rectangle((sx, sy, sx + sw, sy + 76), radius=8, fill=CARD, outline=BORDER, width=1)
    d.text((sx + 12, sy + 10), "PROMPT CACHE HIT", font=F_SM, fill=DIM)
    c_col = EMERALD if cache_pct >= 80 else AMBER
    d.text((sx + 12, sy + 28), f"{cache_pct}%", font=F_BIG, fill=c_col)
    mini_x = sx + 96
    mini_w = sw - 108
    d.rounded_rectangle((mini_x, sy + 42, mini_x + mini_w, sy + 52), radius=4, fill=(26, 38, 56))
    d.rounded_rectangle(
        (mini_x, sy + 42, mini_x + int(mini_w * cache_pct / 100), sy + 52),
        radius=4,
        fill=c_col,
    )
    sy += 92

    # Route status card
    d.text((sx, sy), "WIRE ROUTES", font=F_SM_B, fill=DIM)
    sy += 24
    routes = [
        ("/v1/messages", "mask+SSE", routes_active[0]),
        ("/v1/chat/completions", "mask+SSE", routes_active[1]),
        ("/v1/responses", "passthrough", routes_active[2]),
    ]
    for path, mode, active in routes:
        dot_col = EMERALD if active else MUTED
        d.ellipse((sx, sy + 5, sx + 8, sy + 13), fill=dot_col)
        d.text((sx + 16, sy), path, font=F_SM, fill=WHITE if active else DIM)
        mw = d.textlength(mode, font=F_SM)
        d.text((sx + sw - mw, sy), mode, font=F_SM, fill=CYAN if active else MUTED)
        sy += 24

    sy += 12
    d.line((sx, sy, sx + sw, sy), fill=BORDER, width=1)
    sy += 12
    d.text((sx, sy), "zero OAuth reads  |  zero telemetry", font=F_SM, fill=MUTED)
    d.text((sx, sy + 18), "MIT  |  3.1 MB static Rust", font=F_SM, fill=MUTED)

    return img


def measure(spans: Line) -> float:
    tmp = ImageDraw.Draw(Image.new("RGB", (10, 10)))
    return sum(tmp.textlength(t, font=font_for(w)) for t, _, w in spans)


def main() -> None:
    OUT_GIF.parent.mkdir(parents=True, exist_ok=True)
    frames: list[tuple[Image.Image, int]] = []
    lines: list[Line] = []

    state = {
        "status_pill": ("STANDBY", MUTED),
        "prompt_k": 0,
        "cache_pct": 0,
        "event_badge": ("IDLE", DIM),
        "sticky_count": 0,
        "cooldown": 0,
        "routes_active": (False, False, False),
    }

    def snap(ms: int) -> None:
        frames.append((draw_frame(lines, None, **state), ms))

    def type_cmd(cmd: str, char_ms: int = 36, hold_ms: int = 300) -> None:
        prefix: Line = [("$ ", CYAN, "bold")]
        for i in range(1, len(cmd) + 1):
            cur = prefix + [(cmd[:i], WHITE, "med")]
            full = lines + [cur]
            row_idx = min(len(full), (BODY_H - 28) // LINE_H) - 1
            cx = PAD + 16 + measure(cur)
            frames.append((draw_frame(full, (row_idx, cx), **state), char_ms))
        lines.append(prefix + [(cmd, WHITE, "med")])
        snap(hold_ms)

    def emit(new_lines: Iterable[Line], step_ms: int = 110, pause_ms: int = 0) -> None:
        for ln in new_lines:
            lines.append(ln)
            snap(step_ms)
        if pause_ms:
            snap(pause_ms)

    # Scene 1: mfl init
    snap(400)
    type_cmd("mfl init --yes")
    emit(
        [
            [("Detected agents:", WHITE, "bold")],
            [("  claude    ", WHITE, "med"), ("existing  ", DIM, "reg"), ("ANTHROPIC_API_KEY: set", EMERALD, "reg")],
            [("  opencode  ", WHITE, "med"), ("new       ", DIM, "reg"), ("GROQ_API_KEY: set", EMERALD, "reg")],
        ],
        step_ms=110,
    )
    state["status_pill"] = ("RUNNING", EMERALD)
    state["routes_active"] = (True, True, True)
    emit(
        [
            [("  proxy     ", WHITE, "med"), ("started on http://127.0.0.1:8787 (systemd)", EMERALD, "reg")],
            [("  claude    ", WHITE, "med"), ("configured ", EMERALD, "reg"), ("(backup saved)", DIM, "reg")],
            [("  opencode  ", WHITE, "med"), ("configured ", EMERALD, "reg"), ("(backup saved)", DIM, "reg")],
            [],
            [("Done:", WHITE, "bold")],
            [("  agents    claude, opencode", FG, "reg")],
            [("  proxy     http://127.0.0.1:8787", CYAN, "reg")],
            [("  next      mfl smoke", EMERALD, "med")],
            [],
        ],
        step_ms=120,
        pause_ms=900,
    )

    # Scene 2: mfl smoke
    type_cmd("mfl smoke")
    emit(
        [
            [("  [PASS] ", EMERALD, "bold"), ("GET /__memflush/health -> HTTP 200", FG, "reg")],
            [("  [PASS] ", EMERALD, "bold"), ("POST /v1/not-a-route   -> HTTP 404", FG, "reg")],
            [("  [PASS] ", EMERALD, "bold"), ("TRACE /v1/messages     -> HTTP 405", FG, "reg")],
            [("  [PASS] ", EMERALD, "bold"), ("anthropic /v1/messages -> 200, 18 SSE", FG, "reg")],
            [("  [PASS] ", EMERALD, "bold"), ("groq /chat/completions -> 200, 16 SSE", FG, "reg")],
            [("  [PASS] ", EMERALD, "bold"), ("groq /responses pass   -> 200, 33 SSE", FG, "reg")],
            [],
        ],
        step_ms=115,
        pause_ms=800,
    )

    # Scene 3: Animate context climb -> 55K cliff flush -> sticky cache re-warm
    for pk, cp, ev, sc, cd, ms in [
        (22, 88, ("PASS (below cliff)", EMERALD), 0, 0, 360),
        (41, 91, ("PASS (below cliff)", EMERALD), 0, 0, 360),
        (64, 92, ("CLIFF CROSSED", AMBER), 0, 0, 620),
        (38, 86, ("FLUSH", CYAN), 6, 30, 820),
        (39, 94, ("STICKY_REAPPLY", EMERALD), 6, 29, 900),
    ]:
        state.update(
            prompt_k=pk,
            cache_pct=cp,
            event_badge=ev,
            sticky_count=sc,
            cooldown=cd,
        )
        snap(ms)

    # Scene 4: mfl stats
    type_cmd("mfl stats --rate sonnet")
    emit(
        [
            [("memflush v0.3.0 | proxy summary", CYAN, "bold")],
            [("  Requests     48    Raw payload   3.8 MB", FG, "reg")],
            [("  Flushes       1    Sent payload  2.1 MB", FG, "reg")],
            [("  Sticky       14    Cache hit      94.1%", EMERALD, "bold")],
            [("  Fail-opens    0    Payload cut    44.7%", EMERALD, "bold")],
        ],
        step_ms=130,
        pause_ms=1800,
    )

    # Build a single shared 128-color palette across representative frames so
    # Pillow can emit tiny delta rectangles instead of full-frame repaints.
    poster = frames[-1][0]
    poster_path = OUT_GIF.with_name("mfl-demo-poster.png")
    poster.save(poster_path, optimize=True)

    atlas = Image.new("RGB", (W, H), BG)
    atlas.paste(frames[-1][0], (0, 0))
    pal_img = atlas.quantize(colors=64, method=Image.Quantize.FASTOCTREE, dither=Image.Dither.NONE)
    # Use final frame palette + reserve colors from mid-scene cliff/amber frames.
    sample = Image.new("RGB", (W, H * 2), BG)
    sample.paste(frames[len(frames) // 2][0], (0, 0))
    sample.paste(frames[-1][0], (0, H))
    shared_pal = sample.quantize(colors=64, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    del pal_img

    pil_imgs = [
        im.quantize(palette=shared_pal, dither=Image.Dither.NONE)
        for im, _ in frames
    ]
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
    print(f"Wrote {OUT_GIF} ({OUT_GIF.stat().st_size / 1024:.1f} KB, {len(frames)} frames)")
    print(f"Wrote {poster_path} ({poster_path.stat().st_size / 1024:.1f} KB)")


if __name__ == "__main__":
    main()
