# -*- coding: utf-8 -*-
"""Render specific timestamps of stage.html to PNG previews (visual QA).

Usage: start static server for promo/src on :8765, then
       python promo/tools/preview.py 4.6 12.6 26.9 ...
Outputs to %TEMP%/dayu-promo/preview/f-<t>.png
"""
import os, sys
from pathlib import Path
from playwright.sync_api import sync_playwright

WORK = Path(os.environ.get('TEMP', 'C:/Temp')) / 'dayu-promo'
OUT = WORK / 'preview'
OUT.mkdir(parents=True, exist_ok=True)
URL = 'http://127.0.0.1:8765/stage.html'


def main():
    times = [float(x) for x in sys.argv[1:]]
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=['--force-color-profile=srgb', '--disable-lcd-text'])
        page = browser.new_page(viewport={'width': 1920, 'height': 1080}, device_scale_factor=1)
        page.on('pageerror', lambda e: print('[pageerror]', e))
        page.goto(URL, wait_until='networkidle')
        page.wait_for_function('window.__ready === true', timeout=15000)
        for t in times:
            page.evaluate('t => window.__seek(t)', t)
            page.wait_for_timeout(60)
            path = OUT / f'f-{t:06.2f}.png'
            page.screenshot(path=str(path))
            print('saved', path.name)
        browser.close()


if __name__ == '__main__':
    main()
