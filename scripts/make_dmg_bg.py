#!/usr/bin/env python3
"""Draw the branded 640 × 400 Finder installer background."""
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont


def font(filename, size):
    path = Path("/System/Library/Fonts/Supplemental") / filename
    try:
        return ImageFont.truetype(str(path), size)
    except OSError:
        return ImageFont.load_default(size=size)


def main(output):
    width, height = 640, 400
    image = Image.new("RGB", (width, height))
    draw = ImageDraw.Draw(image)
    for y in range(height):
        draw.line((0, y, width, y), fill=(20 - y // 80, 35 - y // 55, 59 - y // 30))

    accent = (103, 218, 239)
    draw.rectangle((0, 0, width, 4), fill=accent)
    draw.text((320, 37), "Install VeloCommand", font=font("Arial Bold.ttf", 27),
              fill=(240, 247, 255), anchor="mt")
    for left, color in ((74, (70, 98, 133)), (394, (60, 146, 167))):
        draw.rounded_rectangle((left, 112, left + 172, 280), radius=20,
                               fill=(32, 54, 79), outline=color, width=2)

    draw.rounded_rectangle((275, 188, 347, 196), radius=4, fill=accent)
    draw.polygon(((341, 177), (365, 192), (341, 207)), fill=accent)
    draw.text((320, 325), "Drag VeloCommand to Applications.", font=font("Arial.ttf", 16),
              fill=(193, 219, 239), anchor="mt")
    output.parent.mkdir(parents=True, exist_ok=True)
    image.save(output)


if __name__ == "__main__":
    main(Path(sys.argv[1]))
