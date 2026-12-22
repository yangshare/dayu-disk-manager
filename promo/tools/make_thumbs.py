# -*- coding: utf-8 -*-
"""Crop the governance cards' thumbnails from the full screenshots (2x -> resized)."""
from pathlib import Path
from PIL import Image

PROMO = Path(__file__).resolve().parent.parent
SHOTS = PROMO / 'src' / 'shots'


def crop(src, dst, box_css, out_w):
    im = Image.open(SHOTS / src)
    box = tuple(int(v * 2) for v in box_css)
    c = im.crop(box)
    h = round(out_w * c.height / c.width)
    c = c.resize((out_w, h), Image.LANCZOS)
    c.save(SHOTS / dst)
    print(dst, c.size)


if __name__ == '__main__':
    crop('links.png', 'thumb-links.png', (224, 90, 1408, 500), 880)
    crop('history.png', 'thumb-history.png', (224, 90, 1408, 610), 880)
    crop('settings.png', 'thumb-settings.png', (224, 90, 1408, 610), 880)
