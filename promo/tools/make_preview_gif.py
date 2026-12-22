# -*- coding: utf-8 -*-
"""Build the README inline preview GIF (silent highlight cut) from the final MP4.

GitHub README 不支持直接内嵌仓库内 MP4，因此截取成片的高光段落合成动图，
在 README 顶部自动播放；点击动图可打开完整成片（含配音）。
"""
import os, subprocess, sys
from pathlib import Path

PROMO = Path(__file__).resolve().parent.parent
SRC = PROMO / 'out' / 'dayu-disk-manager-promo.mp4'
OUT = PROMO / 'out' / 'promo-preview.gif'
WORK = Path(os.environ.get('TEMP', 'C:/Temp')) / 'dayu-promo'
WORK.mkdir(parents=True, exist_ok=True)

# 高光片段（秒）：智能扫描 → 自动识别 → 安全迁移七步 → 透明链接 → 一键还原 → 品牌收尾
SEGMENTS = [
    (21.30, 27.15),  # 01 扫描：点击开始 → 结果列表 → 2× 提速
    (27.85, 31.25),  # 01 推荐迁移：逐行高亮自动识别
    (35.05, 41.45),  # 02 迁移：预检推近 → 七步阶段快进 → 进度轨注解
    (49.45, 55.05),  # 03 透明链接：junction 示意 + 仓库归集
    (55.45, 57.55),  # 03 软链接管理：一键还原
    (69.40, 75.80),  # 收尾：品牌 + 标语 + GitHub CTA
]
WIDTH = int(sys.argv[1]) if len(sys.argv) > 1 else 720
FPS = int(sys.argv[2]) if len(sys.argv) > 2 else 12
COLORS = int(sys.argv[3]) if len(sys.argv) > 3 else 192


def build_graph(tail):
    parts = []
    labels = []
    for i, (s, e) in enumerate(SEGMENTS):
        parts.append(f'[0:v]trim=start={s}:end={e},setpts=PTS-STARTPTS[v{i}]')
        labels.append(f'[v{i}]')
    parts.append(f"{''.join(labels)}concat=n={len(SEGMENTS)}:v=1:a=0,fps={FPS},scale={WIDTH}:-2:flags=lanczos{tail}")
    return ';'.join(parts)


def main():
    pal = WORK / 'palette.png'
    g1 = build_graph(',palettegen=max_colors=%d:stats_mode=diff[p]' % COLORS)
    subprocess.run(['ffmpeg', '-y', '-loglevel', 'error', '-i', str(SRC), '-filter_complex', g1, '-map', '[p]', str(pal)], check=True)
    g2 = build_graph('[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle')
    subprocess.run(['ffmpeg', '-y', '-loglevel', 'error', '-i', str(SRC), '-i', str(pal), '-filter_complex', g2, '-loop', '0', str(OUT)], check=True)
    dur = sum(e - s for s, e in SEGMENTS)
    print(f'preview gif: {OUT} {OUT.stat().st_size / 1024 / 1024:.2f} MB, {dur:.1f}s @ {FPS}fps, {WIDTH}px')


if __name__ == '__main__':
    main()
