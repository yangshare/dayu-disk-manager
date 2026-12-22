# -*- coding: utf-8 -*-
"""Render promo/src/stage.html frame-by-frame (1920x1080 @ 30fps) and encode the final MP4.

Usage:
  1) start a static server for promo/src (e.g. `python -m http.server 8765 --directory promo/src`)
  2) python promo/tools/make_music.py   (produces %TEMP%/dayu-promo/audio/mix.wav)
  3) python promo/tools/render_frames.py [--start S] [--end E] [--out path.mp4] [--no-audio]
"""
import argparse, os, subprocess, sys, time
from pathlib import Path
from playwright.sync_api import sync_playwright

PROMO = Path(__file__).resolve().parent.parent
WORK = Path(os.environ.get('TEMP', 'C:/Temp')) / 'dayu-promo'
WORK.mkdir(parents=True, exist_ok=True)
FPS = 30
DUR = 78.8
TOTAL = int(round(DUR * FPS))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument('--url', default='http://127.0.0.1:8765/stage.html')
    ap.add_argument('--start', type=float, default=0.0)
    ap.add_argument('--end', type=float, default=DUR)
    ap.add_argument('--crf', type=int, default=15)
    ap.add_argument('--preset', default='slow')
    ap.add_argument('--out', default=str(PROMO / 'out' / 'dayu-disk-manager-promo.mp4'))
    ap.add_argument('--no-audio', action='store_true')
    ap.add_argument('--video-only', default=str(WORK / 'video-only.mp4'))
    ap.add_argument('--mix', default=str(WORK / 'audio' / 'mix.wav'))
    args = ap.parse_args()

    f0 = int(round(args.start * FPS))
    f1 = int(round(args.end * FPS))
    nframes = f1 - f0
    print(f'render {nframes} frames ({args.start:.2f}s -> {args.end:.2f}s) @ {FPS}fps')

    vcmd = [
        'ffmpeg', '-y', '-loglevel', 'error',
        '-f', 'image2pipe', '-vcodec', 'png', '-framerate', str(FPS), '-i', '-',
        '-c:v', 'libx264', '-preset', args.preset, '-crf', str(args.crf),
        '-pix_fmt', 'yuv420p', '-r', str(FPS), '-g', str(FPS * 2),
        '-movflags', '+faststart', args.video_only,
    ]
    ff = subprocess.Popen(vcmd, stdin=subprocess.PIPE)

    t_start = time.time()
    with sync_playwright() as p:
        browser = p.chromium.launch(headless=True, args=['--force-color-profile=srgb', '--disable-lcd-text'])
        page = browser.new_page(viewport={'width': 1920, 'height': 1080}, device_scale_factor=1)
        page.on('pageerror', lambda e: print('[pageerror]', e, file=sys.stderr))
        page.goto(args.url, wait_until='networkidle')
        page.wait_for_function('window.__ready === true', timeout=30000)
        for i in range(nframes):
            f = f0 + i
            t = f / FPS
            page.evaluate('(t) => window.__seek(t)', t)
            png = page.screenshot(type='png')
            ff.stdin.write(png)
            if i % 150 == 0:
                el = time.time() - t_start
                eta = el / max(1, i) * (nframes - i) if i else 0
                print(f'  frame {i}/{nframes}  t={t:6.2f}s  elapsed {el:5.1f}s  eta {eta:5.0f}s', flush=True)
        browser.close()

    ff.stdin.close()
    rc = ff.wait()
    if rc != 0:
        raise SystemExit(f'ffmpeg video encode failed rc={rc}')
    print(f'video-only encoded in {time.time() - t_start:.1f}s -> {args.video_only}')

    if args.no_audio:
        return
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    mcmd = [
        'ffmpeg', '-y', '-loglevel', 'error',
        '-i', args.video_only, '-i', args.mix,
        '-map', '0:v:0', '-map', '1:a:0',
        '-c:v', 'copy', '-c:a', 'aac', '-b:a', '192k', '-ar', '48000', '-ac', '2',
        '-shortest', '-movflags', '+faststart',
        '-metadata', 'title=大禹磁盘管理器 · 宣传片',
        '-metadata', 'comment=dayu-disk-manager promo video',
        str(out),
    ]
    subprocess.run(mcmd, check=True)
    print('muxed ->', out, f'{out.stat().st_size / 1024 / 1024:.1f} MB')


if __name__ == '__main__':
    main()
