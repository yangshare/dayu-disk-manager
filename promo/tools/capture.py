# -*- coding: utf-8 -*-
"""Capture UI screenshots of the real Vue app rendered in Chromium with a mocked Tauri IPC.

Prereqs:
  - `pnpm dev` (Vite on http://localhost:1420) is running
  - playwright chromium installed
Outputs to promo/src/shots/*.png (2x device scale).
"""
import os, urllib.parse
from pathlib import Path
from playwright.sync_api import sync_playwright

PROMO = Path(__file__).resolve().parent.parent
MOCK = (PROMO / 'tools' / 'mock-tauri.js').read_text(encoding='utf-8')
SHOTS = PROMO / 'src' / 'shots'
SHOTS.mkdir(parents=True, exist_ok=True)
BASE = 'http://localhost:1420'
SCALE = 2
WECHAT = r'C:\Users\Alex\Documents\WeChat Files'


def new_page(p, width=1440, height=900):
    browser = p.chromium.launch(headless=True)
    ctx = browser.new_context(viewport={'width': width, 'height': height}, device_scale_factor=SCALE, locale='zh-CN')
    page = ctx.new_page()
    page.add_init_script(MOCK)
    page.on('pageerror', lambda e: print('[pageerror]', e))
    return browser, ctx, page


def shot(page, name):
    path = SHOTS / name
    page.screenshot(path=str(path))
    print('saved', path.name)


def main():
    with sync_playwright() as p:
        # ---- scan flow ----
        browser, ctx, page = new_page(p, 1440, 900)
        page.goto(BASE + '/#/scan', wait_until='networkidle')
        page.wait_for_timeout(700)
        shot(page, 'scan-empty.png')
        page.click('[data-testid="start-scan"]')
        page.wait_for_timeout(1300)
        shot(page, 'scanning.png')
        page.wait_for_selector('[data-testid="recommended-panel"]', timeout=15000)
        page.wait_for_timeout(600)
        shot(page, 'scan-results.png')
        sel = '[data-testid="reveal-' + urllib.parse.quote(WECHAT, safe='') + '"]'
        page.click(sel)
        page.wait_for_timeout(150)
        page.screenshot(path=str(SHOTS / 'scan-reveal-flash.png'))
        page.wait_for_timeout(1100)
        page.evaluate("document.querySelector('.content').scrollTo(0, 360)")
        page.wait_for_timeout(500)
        shot(page, 'scan-revealed.png')
        browser.close()

        # ---- migration flow ----
        browser, ctx, page = new_page(p, 1440, 1040)
        url = BASE + '/#/migrate?src=' + urllib.parse.quote(WECHAT, safe='') + '&presetId=wechat'
        page.goto(url, wait_until='networkidle')
        page.wait_for_selector('.precheck-card', timeout=10000)
        page.wait_for_timeout(500)
        shot(page, 'migrate-precheck.png')
        browser.close()

        # ---- links / history / settings ----
        browser, ctx, page = new_page(p, 1440, 900)
        page.goto(BASE + '/#/links', wait_until='networkidle')
        page.wait_for_timeout(700)
        shot(page, 'links.png')
        page.goto(BASE + '/#/history', wait_until='networkidle')
        page.wait_for_timeout(700)
        shot(page, 'history.png')
        page.goto(BASE + '/#/settings', wait_until='networkidle')
        page.wait_for_timeout(700)
        shot(page, 'settings.png')
        browser.close()


if __name__ == '__main__':
    main()
