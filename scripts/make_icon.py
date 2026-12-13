#!/usr/bin/env python3
"""Generate an original, Apple HIG-compliant macOS AppIcon.icns and embedded PNGs for VeloCommand."""
import io
import os
import struct
import sys
from PIL import Image, ImageDraw, ImageFilter


def lerp_color(c1, c2, t: float):
    t = max(0.0, min(1.0, t))
    return (
        int(c1[0] + (c2[0] - c1[0]) * t),
        int(c1[1] + (c2[1] - c1[1]) * t),
        int(c1[2] + (c2[2] - c1[2]) * t),
        255,
    )


def make_master_1024() -> Image.Image:
    s = 2048
    img = Image.new("RGBA", (s, s), (0, 0, 0, 0))

    # 1. macOS squircle base with deep commander navy -> electric teal-blue gradient
    pad = int(s * 0.095)
    radius = int(s * 0.228)
    mask = Image.new("L", (s, s), 0)
    ImageDraw.Draw(mask).rounded_rectangle([pad, pad, s - pad, s - pad], radius=radius, fill=255)

    sh_mask = mask.filter(ImageFilter.GaussianBlur(radius=int(s * 0.022)))
    shadow = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    shadow.paste((0, 0, 0, 92), (0, int(s * 0.016)), sh_mask)
    img = Image.alpha_composite(img, shadow)

    grad = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    gpx = grad.load()
    c_tl = (14, 165, 233)   # sky blue
    c_mid = (29, 78, 216)   # commander cobalt
    c_br = (15, 23, 58)     # midnight slate
    span = float((s - 2 * pad) * 1.45)
    for y in range(pad, s - pad):
        dy = y - pad
        for x in range(pad, s - pad):
            t = (dy * 0.85 + (x - pad) * 0.60) / span
            if t < 0.50:
                gpx[x, y] = lerp_color(c_tl, c_mid, t / 0.50)
            else:
                gpx[x, y] = lerp_color(c_mid, c_br, (t - 0.50) / 0.50)

    bg = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    bg.paste(grad, (0, 0), mask)
    img = Image.alpha_composite(img, bg)

    # Top glass highlight
    glow = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(glow).ellipse(
        [int(s * 0.14), int(s * 0.03), int(s * 0.86), int(s * 0.50)],
        fill=(186, 235, 255, 48),
    )
    glow = glow.filter(ImageFilter.GaussianBlur(radius=95))
    glow_clipped = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    glow_clipped.paste(glow, (0, 0), mask)
    img = Image.alpha_composite(img, glow_clipped)

    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle(
        [pad, pad, s - pad, s - pad],
        radius=radius,
        outline=(200, 235, 255, 96),
        width=int(s * 0.006),
    )

    # 2. Classic Dual-Pane Commander Window Frame
    wl, wt, wr, wb = int(s * 0.18), int(s * 0.22), int(s * 0.82), int(s * 0.78)
    w_rad = int(s * 0.048)

    w_sh = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(w_sh).rounded_rectangle([wl, wt + 18, wr, wb + 18], radius=w_rad, fill=(6, 12, 32, 135))
    w_sh = w_sh.filter(ImageFilter.GaussianBlur(radius=28))
    img = Image.alpha_composite(img, w_sh)

    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle([wl, wt, wr, wb], radius=w_rad, fill=(244, 248, 255, 255))

    # Top title bar inside window
    bar_h = int(s * 0.078)
    draw.rounded_rectangle([wl, wt, wr, wt + bar_h + w_rad], radius=w_rad, fill=(30, 41, 68, 255))
    draw.rectangle([wl, wt + bar_h, wr, wt + bar_h + w_rad], fill=(244, 248, 255, 255))

    # Traffic lights
    dot_y = wt + bar_h // 2
    dot_r = int(s * 0.015)
    for i, col in enumerate([(248, 113, 113), (251, 191, 36), (52, 211, 153)]):
        cx = wl + int(s * 0.045) + i * int(s * 0.042)
        draw.ellipse([cx - dot_r, dot_y - dot_r, cx + dot_r, dot_y + dot_r], fill=col + (255,))

    # Dual pane divider
    mid_x = (wl + wr) // 2
    pane_top = wt + bar_h + int(s * 0.015)
    pane_bot = wb - int(s * 0.025)
    draw.line([(mid_x, pane_top), (mid_x, pane_bot)], fill=(196, 210, 232, 255), width=8)

    # Left & Right file rows (with amber folder icons and highlighted selection row)
    row_h = int(s * 0.056)
    row_gap = int(s * 0.018)
    for pane_idx, (px0, px1) in enumerate([(wl + int(s * 0.025), mid_x - int(s * 0.020)), (mid_x + int(s * 0.020), wr - int(s * 0.025))]):
        for r in range(6):
            ry = pane_top + int(s * 0.015) + r * (row_h + row_gap)
            if pane_idx == 0 and r == 2:
                # Active selection highlight
                draw.rounded_rectangle([px0, ry - 4, px1, ry + row_h + 4], radius=14, fill=(37, 99, 235, 230))
                bar_col = (240, 248, 255, 255)
                ico_col = (251, 191, 36, 255)
            elif pane_idx == 1 and r == 1:
                draw.rounded_rectangle([px0, ry - 4, px1, ry + row_h + 4], radius=14, fill=(219, 234, 254, 255))
                bar_col = (30, 58, 138, 220)
                ico_col = (245, 158, 11, 255)
            else:
                bar_col = (100, 116, 139, 175) if r >= 2 else (51, 65, 85, 215)
                ico_col = (245, 158, 11, 255) if r < 2 else (56, 189, 248, 220)

            # Mini folder / file icon
            ic_s = int(s * 0.030)
            ic_y = ry + (row_h - ic_s) // 2
            draw.rounded_rectangle([px0 + 10, ic_y, px0 + 10 + ic_s, ic_y + ic_s], radius=6, fill=ico_col)

            # Text bar
            bw = int((px1 - px0 - ic_s - 48) * (0.55 + ((r * 37 + pane_idx * 19) % 40) / 100.0))
            bx0 = px0 + 10 + ic_s + 18
            bh = int(s * 0.020)
            by0 = ry + (row_h - bh) // 2
            draw.rounded_rectangle([bx0, by0, bx0 + bw, by0 + bh], radius=bh // 2, fill=bar_col)

    # 2b. Integrated command line: a clear ">_" prompt beneath the dual panes.
    cmd_l = wl + int(s * 0.025)
    cmd_r = wr - int(s * 0.025)
    cmd_t = wb - int(s * 0.066)
    cmd_b = wb - int(s * 0.022)
    draw.rounded_rectangle(
        [cmd_l, cmd_t, cmd_r, cmd_b],
        radius=int(s * 0.012),
        fill=(15, 23, 42, 255),
        outline=(56, 189, 248, 255),
        width=max(3, int(s * 0.003)),
    )
    prompt_y = (cmd_t + cmd_b) // 2
    prompt_x = cmd_l + int(s * 0.025)
    prompt_w = int(s * 0.025)
    prompt_h = int(s * 0.018)
    prompt_stroke = max(5, int(s * 0.006))
    draw.line(
        [
            (prompt_x, prompt_y - prompt_h),
            (prompt_x + prompt_w, prompt_y),
            (prompt_x, prompt_y + prompt_h),
        ],
        fill=(103, 232, 249, 255),
        width=prompt_stroke,
        joint="curve",
    )
    draw.line(
        [
            (prompt_x + int(s * 0.037), prompt_y + prompt_h),
            (prompt_x + int(s * 0.058), prompt_y + prompt_h),
        ],
        fill=(251, 191, 36, 255),
        width=prompt_stroke,
    )
    cursor_x = prompt_x + int(s * 0.078)
    draw.rounded_rectangle(
        [cursor_x, prompt_y - int(s * 0.012), cursor_x + int(s * 0.012), prompt_y + int(s * 0.012)],
        radius=3,
        fill=(248, 250, 252, 255),
    )

    # 3. Signature obsidian + gold/cyan "VC" badge in bottom-right corner
    bx, by = int(s * 0.74), int(s * 0.74)
    br_badge = int(s * 0.165)

    bsh = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    ImageDraw.Draw(bsh).ellipse(
        [bx - br_badge, by - br_badge + 16, bx + br_badge, by + br_badge + 16],
        fill=(8, 14, 36, 170),
    )
    bsh = bsh.filter(ImageFilter.GaussianBlur(radius=24))
    img = Image.alpha_composite(img, bsh)

    draw = ImageDraw.Draw(img)
    draw.ellipse(
        [bx - br_badge, by - br_badge, bx + br_badge, by + br_badge],
        fill=(15, 23, 42, 255),
        outline=(248, 251, 255, 255),
        width=16,
    )
    draw.ellipse(
        [bx - br_badge + 18, by - br_badge + 18, bx + br_badge - 18, by + br_badge - 18],
        outline=(251, 191, 36, 225),
        width=8,
    )

    # Aerodynamic V emblem inside badge
    vx_l = bx - int(s * 0.078)
    vx_r = bx + int(s * 0.078)
    vy_top = by - int(s * 0.066)
    vy_bot = by + int(s * 0.078)
    thick = int(s * 0.035)

    draw.polygon(
        [(vx_l, vy_top), (vx_l + thick, vy_top), (bx + thick // 3, vy_bot), (bx - thick // 2, vy_bot)],
        fill=(255, 255, 255, 255),
    )
    draw.polygon(
        [(vx_r - thick, vy_top), (vx_r, vy_top), (bx + thick // 2, vy_bot), (bx - thick // 3, vy_bot)],
        fill=(251, 191, 36, 255),
    )

    return img.resize((1024, 1024), Image.Resampling.LANCZOS)


def build_icns(output_path: str, preview_png: str = None, embedded_png: str = None) -> None:
    master = make_master_1024()
    if preview_png:
        os.makedirs(os.path.dirname(preview_png), exist_ok=True)
        master.resize((256, 256), Image.Resampling.LANCZOS).save(preview_png, format="PNG")
    if embedded_png:
        os.makedirs(os.path.dirname(embedded_png), exist_ok=True)
        master.resize((128, 128), Image.Resampling.LANCZOS).save(embedded_png, format="PNG")

    specs = [
        (b"icp4", 16),
        (b"icp5", 32),
        (b"icp6", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic09", 512),
        (b"ic10", 1024),
        (b"ic11", 32),
        (b"ic12", 64),
        (b"ic13", 256),
        (b"ic14", 512),
    ]

    chunks = bytearray()
    for ostype, size in specs:
        resized = master.resize((size, size), Image.Resampling.LANCZOS)
        buf = io.BytesIO()
        resized.save(buf, format="PNG")
        data = buf.getvalue()
        chunks.extend(ostype)
        chunks.extend(struct.pack(">I", len(data) + 8))
        chunks.extend(data)

    total_len = len(chunks) + 8
    os.makedirs(os.path.dirname(output_path) or ".", exist_ok=True)
    tmp_path = output_path + ".tmp"
    with open(tmp_path, "wb") as f:
        f.write(b"icns")
        f.write(struct.pack(">I", total_len))
        f.write(chunks)
    os.replace(tmp_path, output_path)
    print(f"Generated {output_path}")


if __name__ == "__main__":
    out_icns = sys.argv[1] if len(sys.argv) > 1 else "dist/AppIcon.icns"
    out_prev = sys.argv[2] if len(sys.argv) > 2 else None
    out_emb = sys.argv[3] if len(sys.argv) > 3 else None
    build_icns(out_icns, out_prev, out_emb)
