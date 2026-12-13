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
    size = 2048
    scale = size // 1024

    def box(left, top, right, bottom):
        return tuple(round(value * scale) for value in (left, top, right, bottom))

    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))

    # Shared VeloPad background, including the gradient, glass rim and shadow.
    pad = int(size * 0.095)
    radius = int(size * 0.228)
    mask = Image.new("L", (size, size), 0)
    ImageDraw.Draw(mask).rounded_rectangle([pad, pad, size - pad, size - pad], radius=radius, fill=255)

    # Soft ambient drop shadow
    sh_mask = mask.filter(ImageFilter.GaussianBlur(radius=int(size * 0.022)))
    shadow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    shadow.paste((0, 0, 0, 88), (0, int(size * 0.016)), sh_mask)
    img = Image.alpha_composite(img, shadow)

    # Smooth diagonal gradient (vibrant sky-cyan -> royal sapphire -> deep midnight indigo)
    grad = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gpx = grad.load()
    c_tl = (56, 189, 248)   # electric sky cyan
    c_mid = (37, 99, 235)   # royal sapphire blue
    c_br = (22, 27, 74)     # deep midnight indigo
    span = float((size - 2 * pad) * 1.45)
    for y in range(pad, size - pad):
        dy = y - pad
        for x in range(pad, size - pad):
            t = (dy * 0.85 + (x - pad) * 0.60) / span
            if t < 0.50:
                gpx[x, y] = lerp_color(c_tl, c_mid, t / 0.50)
            else:
                gpx[x, y] = lerp_color(c_mid, c_br, (t - 0.50) / 0.50)

    bg = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    bg.paste(grad, (0, 0), mask)
    img = Image.alpha_composite(img, bg)

    # Subtle radial top specular glow for macOS glass depth
    glow = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    gd.ellipse([int(size * 0.14), int(size * 0.03), int(size * 0.86), int(size * 0.54)], fill=(186, 235, 255, 50))
    glow = glow.filter(ImageFilter.GaussianBlur(radius=95))
    glow_clipped = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    glow_clipped.paste(glow, (0, 0), mask)
    img = Image.alpha_composite(img, glow_clipped)

    # Crisp glass inner rim
    draw = ImageDraw.Draw(img)
    draw.rounded_rectangle(
        [pad, pad, size - pad, size - pad],
        radius=radius,
        outline=(200, 235, 255, 92),
        width=int(size * 0.006),
    )

    # VeloCommand's dual-pane file manager.
    frame = box(170, 198, 854, 796)
    draw.rounded_rectangle(box(170, 211, 854, 809), radius=90 * scale, fill="#112f50")
    draw.rounded_rectangle(frame, radius=90 * scale, fill="#10243b", outline="#98cee1", width=5 * scale)
    draw.rounded_rectangle(box(197, 225, 827, 769), radius=69 * scale, fill="#1b344e")

    for left, right in [(220, 497), (527, 804)]:
        draw.rounded_rectangle(box(left, 248, right, 685), radius=45 * scale, fill="#0d2037")
        draw.rounded_rectangle(box(left + 29, 280, right - 29, 315), radius=17 * scale, fill="#345975")

    # Folder in the left pane and a short file list in the right pane.
    draw.rounded_rectangle(box(259, 402, 386, 526), radius=24 * scale, fill="#468fb1")
    draw.rounded_rectangle(box(259, 437, 458, 574), radius=26 * scale, fill="#83cce5")
    draw.rounded_rectangle(box(281, 460, 436, 472), radius=6 * scale, fill="#b5e7f4")
    for top, width in [(379, 146), (451, 104), (523, 133)]:
        draw.rounded_rectangle(box(558, top, 588, top + 30), radius=7 * scale, fill="#58b7cf")
        draw.rounded_rectangle(box(608, top + 3, 608 + width, top + 27), radius=12 * scale, fill="#8dadc8")

    # Keep the shared V badge at the same lower-right edge with less overlap.
    badge_scale = 0.65
    badge_size = size * badge_scale
    br_badge = int(badge_size * 0.180)
    bx = by = int(size * 0.905) - br_badge
    shadow_offset = round(18 * badge_scale)
    inner_inset = round(20 * badge_scale)

    bsh = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    ImageDraw.Draw(bsh).ellipse(
        [bx - br_badge, by - br_badge + shadow_offset, bx + br_badge, by + br_badge + shadow_offset],
        fill=(8, 14, 36, 165),
    )
    bsh = bsh.filter(ImageFilter.GaussianBlur(radius=26 * badge_scale))
    img = Image.alpha_composite(img, bsh)

    draw = ImageDraw.Draw(img)
    draw.ellipse(
        [bx - br_badge, by - br_badge, bx + br_badge, by + br_badge],
        fill=(15, 23, 42, 255),
        outline=(248, 251, 255, 255),
        width=round(18 * badge_scale),
    )
    draw.ellipse(
        [bx - br_badge + inner_inset, by - br_badge + inner_inset, bx + br_badge - inner_inset, by + br_badge - inner_inset],
        outline=(56, 189, 248, 210),
        width=round(8 * badge_scale),
    )

    # Crisp aerodynamic "V" emblem (left white stroke + right electric-cyan velocity wing)
    vx_l = bx - int(badge_size * 0.088)
    vx_r = bx + int(badge_size * 0.088)
    vy_top = by - int(badge_size * 0.072)
    vy_bot = by + int(badge_size * 0.088)
    thick = int(badge_size * 0.038)

    # Left arm of V (pure crisp white)
    left_arm = [
        (vx_l, vy_top),
        (vx_l + thick, vy_top),
        (bx + thick // 3, vy_bot),
        (bx - thick // 2, vy_bot),
    ]
    draw.polygon(left_arm, fill=(255, 255, 255, 255))

    # Right arm of V (glowing electric sky-cyan)
    right_arm = [
        (vx_r - thick, vy_top),
        (vx_r, vy_top),
        (bx + thick // 2, vy_bot),
        (bx - thick // 3, vy_bot),
    ]
    draw.polygon(right_arm, fill=(56, 212, 255, 255))

    # Subtle speed accent dash on top-right of V
    draw.rounded_rectangle(
        [vx_r - int(badge_size * 0.015), vy_top - int(badge_size * 0.018), vx_r + int(badge_size * 0.025), vy_top + int(badge_size * 0.008)],
        radius=round(8 * badge_scale),
        fill=(147, 235, 255, 240),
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
