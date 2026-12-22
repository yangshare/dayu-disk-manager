# -*- coding: utf-8 -*-
"""Capture deterministic per-stage migration screenshots (mock holds at each stage).

Prereqs: `pnpm dev` on :1420. Outputs promo/src/shots/stage-<stage>.png (2x).
"""
import urllib.parse
from pathlib import Path
from playwright.sync_api import sync_playwright

PROMO = Path(__file__).resolve().parent.parent
MOCK = (PROMO / 'tools' / 'mock-tauri.js').read_text(encoding='utf-8')
SHOTS = PROMO / 'src' / 'shots'
BASE = 'http://localhost:1420'
WECHAT = r'C:\Users\Alex\Documents\WeChat Files'
STAGES = ['copying', 'verifying', 'renaming_source', 'syncing', 'creating_junction', 'recording', 'cleaning']


def main():
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True)
        for stage in STAGES:
            ctx = browser.new_context(viewport={'width': 1440, 'height': 1040}, device_scale_factor=2, locale='zh-CN')
            page = ctx.new_page()
            page.add_init_script(f"window.__PROMO_HOLD_STAGE = {stage!r};")
            page.add_init_script(MOCK)
            url = BASE + '/#/migrate?src=' + urllib.parse.quote(WECHAT, safe='') + '&presetId=wechat'
            page.goto(url, wait_until='networkidle')
            page.wait_for_selector('.precheck-card', timeout=10000)
            page.wait_for_timeout(350)
            page.click('.action-row .button-primary')
            page.wait_for_selector('.progress-panel', timeout=5000)
            page.wait_for_timeout(500)
            out = SHOTS / f'stage-{stage}.png'
            page.screenshot(path=str(out))
            print('saved', out.name)
            ctx.close()
        browser.close()


if __name__ == '__main__':
    main()
