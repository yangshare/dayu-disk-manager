# -*- coding: utf-8 -*-
"""Synthesize the promo's background music + SFX and mix with the TTS voiceover.

Outputs (default: promo/src/audio + %TEMP%/dayu-promo/audio/mix.wav):
  - music.wav, sfx.wav, vo.wav, mix.wav  (48 kHz stereo 16-bit) for muxing
  - music.mp3 (preview stem)
Usage: python make_music.py
"""
import os, subprocess, wave, math
from pathlib import Path
import numpy as np

SR = 48000
DUR = 78.8
N = int(round(SR * DUR))
TWO_PI = 2 * np.pi

PROMO = Path(__file__).resolve().parent.parent
AUDIO_DIR = PROMO / 'src' / 'audio'
WORK = Path(os.environ.get('TEMP', 'C:/Temp')) / 'dayu-promo' / 'audio'
WORK.mkdir(parents=True, exist_ok=True)

# voice placement offsets (global seconds) & clips
VO_OFFSETS = [0.40, 11.00, 21.30, 33.00, 47.30, 58.70, 67.30]

# tempo: 24 bars between 10.6 (brand) and 66.9 (outro) -> 2.34583 s / bar
T_BRAND = 10.6
T_OUTRO = 66.9
BAR = (T_OUTRO - T_BRAND) / 24.0
BEAT = BAR / 4.0
S16 = BEAT / 4.0
BAR0 = T_BRAND  # bar 0 start


def midi(name):
    names = {'C': 0, 'C#': 1, 'D': 2, 'D#': 3, 'E': 4, 'F': 5, 'F#': 6, 'G': 7, 'G#': 8, 'A': 9, 'A#': 10, 'B': 11}
    if name[1] == '#':
        n, o = name[:2], int(name[2:])
    else:
        n, o = name[:1], int(name[1:])
    return 12 * (o + 1) + names[n]


def hz(m):
    return 440.0 * (2.0 ** ((m - 69) / 12.0))


def stereo():
    return np.zeros((N, 2), dtype=np.float64)


def add(buf, start, sig, gain=1.0, pan=0.0):
    """Add mono signal at start seconds with constant-power pan (-1..1)."""
    i0 = int(round(start * SR))
    if i0 >= N:
        return
    if i0 < 0:
        sig = sig[-i0:]
        i0 = 0
    n = min(len(sig), N - i0)
    if n <= 0:
        return
    ang = (pan + 1.0) * (math.pi / 4.0)
    buf[i0:i0 + n, 0] += sig[:n] * gain * math.cos(ang)
    buf[i0:i0 + n, 1] += sig[:n] * gain * math.sin(ang)


def add_stereo(buf, start, sig, gain=1.0):
    i0 = int(round(start * SR))
    if i0 < 0:
        sig = sig[-i0:]
        i0 = 0
    n = min(len(sig), N - i0)
    if n <= 0:
        return
    buf[i0:i0 + n] += sig[:n] * gain


def env_ar(n, a, r):
    """Attack/release window (seconds) applied to a length-n signal."""
    e = np.ones(n)
    na, nr = min(int(a * SR), n // 2), min(int(r * SR), n // 2)
    if na > 0:
        e[:na] = 0.5 - 0.5 * np.cos(np.linspace(0, np.pi, na))
    if nr > 0:
        e[n - nr:] = 0.5 + 0.5 * np.cos(np.linspace(0, np.pi, nr))
    return e


# ------------------------------------------------------------------ instruments
def pad_note(freq, dur, rng, a=0.35, r=0.55, bright=1.0):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    sig = np.zeros(n)
    # soft additive saw-ish stack with two detuned voices
    for det, detp in ((1.0, 0.0), (1.004, 1.7), (0.996, 3.1)):
        f = freq * det
        for h, amp in ((1, 1.0), (2, 0.42), (3, 0.22), (4, 0.12), (5, 0.06)):
            sig += amp * bright ** (h - 1) * np.sin(TWO_PI * f * h * tt + detp + rng.uniform(0, 0.4))
    sig /= 3.0
    # gentle lowpass by averaging with delayed copy (smoothes highs)
    sig = 0.72 * sig + 0.28 * np.concatenate(([0.0], sig[:-1]))
    trem = 1.0 + 0.06 * np.sin(TWO_PI * 0.21 * tt + rng.uniform(0, 6))
    return sig * env_ar(n, a, r) * trem


def pluck(freq, dur=0.42, decay=0.15, bright=1.0):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    env = np.exp(-tt / decay) * (1 - np.exp(-tt / 0.004))
    sig = (np.sin(TWO_PI * freq * tt)
           + 0.36 * bright * np.sin(TWO_PI * 2 * freq * tt + 0.3) * np.exp(-tt / 0.06)
           + 0.16 * bright * np.sin(TWO_PI * 3 * freq * tt + 0.7) * np.exp(-tt / 0.035)
           + 0.06 * bright * np.sin(TWO_PI * 4 * freq * tt + 1.2) * np.exp(-tt / 0.02))
    return sig * env


def bass_note(freq, dur):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    sig = np.sin(TWO_PI * freq * tt) + 0.42 * np.sin(TWO_PI * 2 * freq * tt) + 0.16 * np.sin(TWO_PI * 3 * freq * tt)
    env = env_ar(n, 0.008, 0.07) * (0.82 + 0.18 * np.exp(-tt / 0.12))
    return np.tanh(sig * env * 1.15)


def kick(vel=1.0):
    dur = 0.42
    n = int(dur * SR)
    tt = np.arange(n) / SR
    f = 46 + 110 * np.exp(-tt / 0.032)
    ph = TWO_PI * np.cumsum(f) / SR
    body = np.sin(ph) * np.exp(-tt / 0.15)
    click = np.sin(TWO_PI * 1600 * tt) * np.exp(-tt / 0.0022) * 0.35
    return np.tanh((body + click) * 1.5) * vel


def noise(n, seed):
    rng = np.random.default_rng(seed)
    return rng.standard_normal(n)


def highpass(x, passes=1):
    y = x.copy()
    for _ in range(passes):
        y = np.diff(y, prepend=0.0)
    return y


def lowpass(x, w=6):
    return np.convolve(x, np.ones(w) / w, mode='same')


def hat_closed(vel=1.0, decay=0.028, seed=0):
    n = int(0.12 * SR)
    tt = np.arange(n) / SR
    x = highpass(noise(n, seed), 2)
    return x * np.exp(-tt / decay) * vel


def hat_open(vel=1.0, seed=0):
    n = int(0.35 * SR)
    tt = np.arange(n) / SR
    x = highpass(noise(n, seed), 2)
    return x * np.exp(-tt / 0.11) * vel


def clap(vel=1.0, seed=0):
    n = int(0.32 * SR)
    tt = np.arange(n) / SR
    x = noise(n, seed)
    # band-ish: lowpass then highpass
    x = highpass(lowpass(x, 3), 1)
    env = np.zeros(n)
    for off, amp in ((0.0, 0.7), (0.011, 0.85), (0.024, 1.0)):
        o = int(off * SR)
        tt2 = tt[:n - o]
        env[o:] += amp * np.exp(-tt2 / 0.055)
    body = 0.35 * np.sin(TWO_PI * 185 * tt) * np.exp(-tt / 0.045)
    return (x * env * 0.55 + body) * vel


def tick(vel=1.0, freq=2100, seed=0):
    n = int(0.06 * SR)
    tt = np.arange(n) / SR
    x = np.sin(TWO_PI * freq * tt) * np.exp(-tt / 0.012)
    x += 0.35 * highpass(noise(n, seed), 1) * np.exp(-tt / 0.006)
    return x * vel


def bell(freq, dur=2.0, decay=0.7, vel=1.0):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    sig = (np.sin(TWO_PI * freq * tt) * np.exp(-tt / decay)
           + 0.45 * np.sin(TWO_PI * freq * 2.76 * tt) * np.exp(-tt / (decay * 0.32))
           + 0.22 * np.sin(TWO_PI * freq * 5.4 * tt) * np.exp(-tt / (decay * 0.14)))
    env = (1 - np.exp(-tt / 0.003)) * env_ar(n, 0.0, 0.15)
    return sig * env * vel


def whoosh(dur=0.65, up=True, seed=0):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    x = noise(n, seed)
    # crude moving band: blend of lowpass & highpass versions over time
    lo = lowpass(x, 14)
    hi = highpass(lowpass(x, 5), 1)
    k = tt / dur if up else 1 - tt / dur
    y = lo * (1 - k) + hi * k
    env = np.sin(np.pi * (tt / dur)) ** 1.6
    return y * env


# ------------------------------------------------------------------ harmony plan
CHORDS = {
    'D':  {'pad': ['D3', 'A3', 'D4', 'F#4', 'A4'], 'arp': ['D4', 'F#4', 'A4', 'D5', 'F#5', 'A5'], 'bass': 'D2'},
    'A':  {'pad': ['A2', 'E3', 'A3', 'C#4', 'E4'], 'arp': ['A3', 'C#4', 'E4', 'A4', 'C#5', 'E5'], 'bass': 'A1'},
    'Bm': {'pad': ['B2', 'F#3', 'B3', 'D4', 'F#4'], 'arp': ['B3', 'D4', 'F#4', 'B4', 'D5', 'F#5'], 'bass': 'B1'},
    'G':  {'pad': ['G2', 'D3', 'G3', 'B3', 'D4'], 'arp': ['G3', 'B3', 'D4', 'G4', 'B4', 'D5'], 'bass': 'G1'},
}
MAIN_PROG = ['D', 'A', 'Bm', 'G']
OUTRO_PROG = ['D', 'D', 'G', 'A', 'D', 'D']


def bar_start(i):
    """Start time of main-prog bar index i (may be negative for intro bars)."""
    return BAR0 + i * BAR


def build_music():
    rng = np.random.default_rng(7)
    mus = stereo()
    pad = stereo()
    arp = stereo()
    bass = stereo()
    drum = stereo()

    # ---------------- intro 0 .. 10.6  (intro bars -4..-1 plus 0..1.2s pickup)
    # pad: Bm, Bm, G, A  (bars -4 .. -1)
    intro_chords = ['Bm', 'Bm', 'G', 'A']
    for k, ch in enumerate(intro_chords):
        t0 = bar_start(k - 4)
        t1 = t0 + BAR + 0.35
        dur = t1 - max(t0, 0.0)
        if t0 < 0:
            dur = t1
            t0 = 0.0
        for j, nm in enumerate(CHORDS[ch]['pad']):
            f = hz(midi(nm)) * 0.5  # darker octave
            sig = pad_note(f, dur, rng, a=0.9, r=0.7, bright=0.8)
            add(pad, t0, sig, gain=0.75, pan=(-0.5 + j * 0.25))
    # low drone D2/B1 for tension
    for t0, dur, nm in ((0.0, 5.2, 'B1'), (5.0, 5.6, 'B1')):
        n = int(dur * SR)
        tt = np.arange(n) / SR
        f = hz(midi(nm))
        sig = (np.sin(TWO_PI * f * tt) + 0.3 * np.sin(TWO_PI * 2 * f * tt)) * env_ar(n, 1.5, 1.2)
        sig *= 1.0 + 0.15 * np.sin(TWO_PI * 0.5 * tt)
        add(bass, t0, sig, gain=0.5, pan=0.0)
    # heartbeat pulse / ticking during the hook
    beats = int(T_BRAND / BEAT)
    for b in range(beats):
        t = b * BEAT
        if t < 0.6:
            continue
        add(drum, t, kick(vel=0.32 if b % 2 else 0.4), gain=0.55, pan=0.0)
        add(drum, t + BEAT * 0.5, kick(vel=0.16), gain=0.5, pan=0.0)
        if t < 6.2:
            add(drum, t + BEAT * 0.25, tick(vel=0.35, freq=2600, seed=b), gain=0.25, pan=0.35 if b % 2 else -0.35)
            add(drum, t + BEAT * 0.75, tick(vel=0.22, freq=2600, seed=b + 50), gain=0.22, pan=-0.35 if b % 2 else 0.35)
    # dark arp plucks in intro (sparse, low)
    intro_arp = [(bar_start(-4) + 2 * BEAT, 'B3'), (bar_start(-4) + 4 * BEAT, 'F#3'), (bar_start(-3) + 1 * BEAT, 'D4'),
                 (bar_start(-3) + 5 * BEAT, 'B3'), (bar_start(-2) + 2 * BEAT, 'G3'), (bar_start(-2) + 4 * BEAT, 'D4'),
                 (bar_start(-2) + 6 * BEAT, 'B3'), (bar_start(-1) + 1 * BEAT, 'A3'), (bar_start(-1) + 3 * BEAT, 'E4'),
                 (bar_start(-1) + 5 * BEAT, 'A3'), (bar_start(-1) + 7 * BEAT, 'C#4')]
    for t0, nm in intro_arp:
        if 0.8 < t0 < T_BRAND - 0.3:
            add(arp, t0, pluck(hz(midi(nm)), dur=0.5, decay=0.2, bright=0.6), gain=0.34, pan=rng.uniform(-0.5, 0.5))
    # riser into brand
    add(SFX_SCRATCH, 9.15, riser(1.45, seed=3), gain=0.28)

    # ---------------- main bars 0..23 + outro bars 24..29
    all_bars = [(i, MAIN_PROG[i % 4], 'main') for i in range(24)] + \
               [(24 + i, OUTRO_PROG[i], 'outro') for i in range(len(OUTRO_PROG))]

    for idx, ch, sec in all_bars:
        t0 = bar_start(idx)
        if t0 >= DUR - 0.2:
            continue
        C = CHORDS[ch]
        # pad (overlap slightly)
        for j, nm in enumerate(C['pad']):
            sig = pad_note(hz(midi(nm)), BAR + 0.42, rng, a=0.18, r=0.5,
                           bright=1.0 if sec == 'main' else 1.06)
            add(pad, t0, sig, gain=0.62 if sec == 'main' else 0.78, pan=(-0.55 + j * 0.275))

        # bass: 8th-note pulse
        root = midi(C['bass'])
        if sec == 'outro' and idx >= 28:
            # long held root
            n = int((BAR * 1.05 if idx == 28 else BAR) * SR)
            sig = bass_note(hz(root), n / SR)
            sig = sig[:n] * env_ar(n, 0.02, 0.6)[:len(sig)]
            add(bass, t0, sig, gain=0.62, pan=0.0)
        elif sec == 'outro' and idx == 27:
            pass
        else:
            pat = [0, 0, 0, 12, 0, 0, 7, 0]  # semitone offsets per 8th: root x4 with octave & fifth
            if sec == 'outro':
                pat = [0, 0, 12, 0, 0, 0, 7, 12]
            for k in range(8):
                if sec == 'main' and idx < 2 and k in (3, 7):
                    continue
                note = root + pat[k]
                dur = BEAT * 0.5 * 0.92
                sig = bass_note(hz(note), dur)
                vel = 1.0 if k % 2 == 0 else 0.78
                add(bass, t0 + k * BEAT * 0.5, sig, gain=0.5 * vel, pan=0.0)

        # pluck arp (8th notes, ping-pong echo)
        tones = [midi(x) for x in C['arp']]
        order = [0, 2, 1, 2, 3, 2, 4, 2] if sec == 'main' else [0, 2, 3, 2, 4, 3, 5, 4]
        for k in range(8):
            tt = t0 + k * BEAT * 0.5
            if sec == 'main' and idx < 2 and k not in (0, 3, 4, 6):
                continue
            if sec == 'outro' and idx >= 28 and k > 2:
                continue
            nm = tones[order[k] % len(tones)]
            # lift an octave for brightness on the main hook
            f = hz(nm + (12 if (sec == 'outro' and k % 4 == 2) else 0))
            vel = 1.0 if k in (0, 4) else (0.72 if k % 2 == 0 else 0.6)
            sig = pluck(f, dur=0.42, decay=0.15, bright=0.9)
            pan = -0.35 if k % 2 == 0 else 0.35
            add(arp, tt, sig, gain=0.42 * vel, pan=pan)
            # echo (dotted 8th = 3 * S16 = 1.5 * BEAT/2)
            add(arp, tt + BEAT * 0.75, sig, gain=0.42 * vel * 0.34, pan=-pan)
            add(arp, tt + BEAT * 1.5, sig, gain=0.42 * vel * 0.14, pan=pan)

        # drums
        if sec == 'main':
            if idx < 2:
                kick_steps = [0, 8]
            else:
                kick_steps = [0, 4, 8, 12]
            for k in kick_steps:
                vel = 1.0 if k in (0, 8) else 0.72
                add(drum, t0 + k * S16, kick(vel), gain=0.9, pan=0.0)
            if idx >= 2:
                for k in (4, 12):
                    add(drum, t0 + k * S16, clap(vel=0.9, seed=idx * 7 + k), gain=0.36, pan=0.06)
                for k in range(0, 16, 2):
                    vel = 1.0 if k % 4 == 2 else 0.62
                    add(drum, t0 + k * S16, hat_closed(vel=vel, seed=idx * 13 + k), gain=0.27 if idx >= 4 else 0.2,
                        pan=0.25 if k % 4 == 2 else -0.2)
                if idx % 4 == 3:
                    add(drum, t0 + 14 * S16, hat_open(vel=0.8, seed=idx), gain=0.16, pan=0.3)
        else:  # outro
            if idx < 28:
                for k in ([0, 4, 8, 12] if idx >= 25 else [0, 8, 10]):
                    vel = 1.0 if k in (0, 8) else 0.75
                    add(drum, t0 + k * S16, kick(vel), gain=0.9, pan=0.0)
                for k in (4, 12):
                    add(drum, t0 + k * S16, clap(vel=0.95, seed=idx * 7 + k), gain=0.38, pan=0.06)
                for k in range(0, 16, 2):
                    vel = 1.0 if k % 4 == 2 else 0.6
                    add(drum, t0 + k * S16, hat_closed(vel=vel, seed=idx * 13 + k), gain=0.25,
                        pan=0.25 if k % 4 == 2 else -0.2)
                if idx == 27:
                    add(drum, t0 + 14 * S16, hat_open(vel=0.9, seed=911), gain=0.2, pan=0.3)
            else:
                # final chord: just one boom kick + crash
                add(drum, t0, kick(1.0), gain=0.95, pan=0.0)
                crash = highpass(noise(int(1.8 * SR), 77), 1) * np.exp(-np.arange(int(1.8 * SR)) / (0.45 * SR))
                add(drum, t0, crash, gain=0.16, pan=0.0)

    # ---------------- transitions / accents
    # brand impact boom + crash at 10.6
    def boom(dur=1.4, f0=78, f1=36, decay=0.5):
        n = int(dur * SR)
        tt = np.arange(n) / SR
        f = f1 + (f0 - f1) * np.exp(-tt / 0.08)
        ph = TWO_PI * np.cumsum(f) / SR
        return np.sin(ph) * np.exp(-tt / decay) * (1 - np.exp(-tt / 0.003))

    add(drum, T_BRAND, boom(), gain=0.85, pan=0.0)
    crash1 = highpass(noise(int(2.0 * SR), 21), 1) * np.exp(-np.arange(int(2.0 * SR)) / (0.5 * SR))
    add(drum, T_BRAND, crash1, gain=0.2, pan=0.0)

    # riser into outro
    add(SFX_SCRATCH, T_OUTRO - 1.5, riser(1.5, seed=9), gain=0.32)
    add(drum, T_OUTRO, boom(dur=1.6, f0=84, f1=34, decay=0.6), gain=0.9, pan=0.0)
    crash2 = highpass(noise(int(2.4 * SR), 33), 1) * np.exp(-np.arange(int(2.4 * SR)) / (0.6 * SR))
    add(drum, T_OUTRO, crash2, gain=0.22, pan=0.0)

    # bells in outro (call back to brand / CTA)
    bell_notes = [(67.02, 'D5'), (67.16, 'A5'), (67.30, 'D6'), (67.52, 'F#5'), (72.55, 'A5'), (72.72, 'D6'),
                  (73.62, 'F#5'), (73.8, 'A5'), (75.05, 'D6'), (76.3, 'D5'), (76.42, 'A5'), (76.54, 'D6')]
    for t0, nm in bell_notes:
        add(mus, t0, bell(hz(midi(nm)), dur=2.4, decay=0.75), gain=0.3, pan=rng.uniform(-0.55, 0.55))

    # final gentle chime in intro/outro transition? (keep clean)

    # ---------------- sum layers into mus
    # light stereo widening for pad/arp
    for layer, g in ((pad, 0.40), (arp, 0.56), (bass, 0.55), (drum, 0.64)):
        mus += layer * g

    # global fades
    fade_in = np.ones(N)
    ni = int(0.8 * SR)
    fade_in[:ni] = np.linspace(0, 1, ni) ** 1.5
    fade_out = np.ones(N)
    i0 = int(76.6 * SR)
    fade_out[i0:] = np.linspace(1, 0, N - i0) ** 1.6
    mus *= (fade_in * fade_out)[:, None]
    return mus


SFX_SCRATCH = stereo()  # risers written here, folded into sfx later


def riser(dur, seed=0):
    n = int(dur * SR)
    tt = np.arange(n) / SR
    k = tt / dur
    x = noise(n, seed)
    hi = highpass(lowpass(x, 4), 1)
    env = (k ** 2.2) * (1 - np.exp(-(dur - tt) / 0.02))
    # rising tone
    f = 180 * (2 ** (k * 2.4))
    tone = np.sin(TWO_PI * np.cumsum(f) / SR) * 0.25
    return (hi * 0.9 + tone) * env


def build_sfx():
    sfx = stereo()

    # ---- transition whooshes (scene changes)
    for t0, up, g in [(10.22, True, 0.34), (20.55, True, 0.3), (32.25, True, 0.3), (46.55, True, 0.34),
                      (57.92, True, 0.28), (66.5, True, 0.34)]:
        add(sfx, t0, whoosh(0.68, up=up, seed=int(t0 * 10)), gain=g, pan=-0.15 if up else 0.15)
        # subtle reverse swish for the same cut
        add(sfx, t0 + 0.25, whoosh(0.5, up=not up, seed=int(t0 * 10) + 5), gain=g * 0.35, pan=0.2)

    # ---- UI pops / blips
    def blip(freq=1250, dur=0.07, decay=0.018):
        n = int(dur * SR)
        tt = np.arange(n) / SR
        x = np.sin(TWO_PI * freq * tt) + 0.3 * np.sin(TWO_PI * freq * 2 * tt)
        return x * np.exp(-tt / decay) * (1 - np.exp(-tt / 0.002))

    def dong(freq=880, dur=0.5, decay=0.16):
        n = int(dur * SR)
        tt = np.arange(n) / SR
        x = np.sin(TWO_PI * freq * tt) + 0.4 * np.sin(TWO_PI * freq * 2 * tt) * np.exp(-tt / 0.05)
        return x * np.exp(-tt / decay) * (1 - np.exp(-tt / 0.003))

    # S0 cards
    for t0, f in ((2.02, 880), (2.72, 990), (3.36, 1170)):
        add(sfx, t0 + 0.12, blip(f, dur=0.12, decay=0.03), gain=0.16, pan=0.45)
    add(sfx, 5.74, blip(520, dur=0.16, decay=0.045), gain=0.18, pan=-0.3)
    add(sfx, 7.05, blip(1320, dur=0.14, decay=0.035), gain=0.13, pan=-0.3)
    add(sfx, 8.25, blip(1560, dur=0.16, decay=0.04), gain=0.12, pan=-0.25)

    # brand reveal chime
    add(sfx, 10.66, bell(hz(midi('D5')), dur=2.2, decay=0.8), gain=0.2, pan=-0.3)
    add(sfx, 10.78, bell(hz(midi('A5')), dur=2.2, decay=0.8), gain=0.18, pan=0.3)
    add(sfx, 17.45, blip(1040, dur=0.14, decay=0.04), gain=0.13, pan=0)
    add(sfx, 18.52, blip(1380, dur=0.16, decay=0.045), gain=0.13, pan=0)

    # S2: click / scan / stat
    def click(t0, g=0.2):
        add(sfx, t0, tick(vel=1.0, freq=1900, seed=int(t0 * 100)), gain=g, pan=0.1)
        add(sfx, t0 + 0.015, tick(vel=0.6, freq=1300, seed=int(t0 * 100) + 1), gain=g * 0.6, pan=0.1)

    click(22.3)
    add(sfx, 22.42, whoosh(0.4, up=True, seed=41), gain=0.12, pan=0.1)
    add(sfx, 24.52, dong(880, dur=0.6, decay=0.18), gain=0.16, pan=0.15)
    add(sfx, 26.25, dong(1174.7, dur=0.7, decay=0.22), gain=0.22, pan=-0.2)
    for i, t0 in enumerate((27.95, 28.55, 29.12, 29.42)):
        add(sfx, t0, blip(1174.7 + i * 110, dur=0.1, decay=0.028), gain=0.14, pan=0.2)
    add(sfx, 30.14, blip(1568, dur=0.14, decay=0.035), gain=0.13, pan=0.25)

    # S3: click confirm + stage ticks
    click(35.96)
    for i, t0 in enumerate((36.1, 37.76, 38.46, 39.02, 39.28, 39.92, 40.14)):
        add(sfx, t0, blip(880 + i * 80, dur=0.09, decay=0.024), gain=0.11, pan=0.2)
    add(sfx, 40.58, dong(987.8, dur=0.5, decay=0.16), gain=0.14, pan=-0.2)

    # power cut @ 42.24 : power-down sweep + glitch
    n = int(0.42 * SR)
    tt = np.arange(n) / SR
    f = 320 * np.exp(-tt / 0.11) + 42
    ph = TWO_PI * np.cumsum(f) / SR
    pdown = (np.sin(ph) * 0.8 + highpass(lowpass(noise(n, 55), 2), 1) * 0.5) * np.exp(-tt / 0.16)
    add(sfx, 42.22, pdown, gain=0.42, pan=0.0)
    add(sfx, 42.22, tick(vel=1.0, freq=900, seed=61), gain=0.4, pan=0.0)
    # power-on rise + success chime
    n = int(0.6 * SR)
    tt = np.arange(n) / SR
    f = 150 * np.exp(tt / 0.22) + 60
    pon = np.sin(TWO_PI * np.cumsum(f) / SR) * np.sin(np.pi * tt / 0.6) ** 1.4
    add(sfx, 43.36, pon, gain=0.2, pan=0.0)
    add(sfx, 43.6, blip(1318, dur=0.12, decay=0.035), gain=0.13, pan=0.1)
    for i, nm in enumerate(('D5', 'A5', 'D6')):
        add(sfx, 45.05 + i * 0.09, bell(hz(midi(nm)), dur=1.6, decay=0.5), gain=0.15, pan=-0.3 + i * 0.3)

    # S4: junction pops
    add(sfx, 49.62, blip(740, dur=0.16, decay=0.05), gain=0.17, pan=-0.2)
    for i, t0 in enumerate((53.66, 53.88, 54.10, 54.32)):
        add(sfx, t0, blip(1040 + i * 90, dur=0.1, decay=0.03), gain=0.11, pan=0.3)
    click(56.06)
    add(sfx, 56.1, whoosh(0.35, up=True, seed=71), gain=0.1, pan=0.2)

    # S5: cards & trust
    for i, t0 in enumerate((58.8, 59.52, 60.2)):
        add(sfx, t0, whoosh(0.3, up=True, seed=80 + i), gain=0.11, pan=0.3)
        add(sfx, t0 + 0.14, blip(900 + i * 110, dur=0.1, decay=0.03), gain=0.11, pan=0.3)
    add(sfx, 62.22, dong(1046.5, dur=0.8, decay=0.26), gain=0.18, pan=-0.25)
    add(sfx, 64.36, blip(1174.7, dur=0.12, decay=0.03), gain=0.11, pan=-0.2)
    for i, t0 in enumerate((64.86, 64.97, 65.08, 65.19)):
        add(sfx, t0, blip(1240 + i * 70, dur=0.08, decay=0.022), gain=0.08, pan=-0.3 + i * 0.2)

    # S6
    for i, nm in enumerate(('D5', 'F#5', 'A5', 'D6')):
        add(sfx, 68.86 + i * 0.16, bell(hz(midi(nm)), dur=1.8, decay=0.6), gain=0.14, pan=-0.4 + i * 0.27)
    add(sfx, 73.58, dong(1174.7, dur=0.9, decay=0.3), gain=0.17, pan=0.0)
    add(sfx, 74.55, blip(1568, dur=0.14, decay=0.04), gain=0.1, pan=0.25)

    # fold risers scratch into sfx
    global SFX_SCRATCH
    sfx += SFX_SCRATCH
    return sfx


# ------------------------------------------------------------------ voiceover
def decode_mp3(path, wav_path):
    cmd = ['ffmpeg', '-y', '-loglevel', 'error', '-i', str(path), '-ar', str(SR), '-ac', '2', '-sample_fmt', 's16', str(wav_path)]
    subprocess.run(cmd, check=True)


def load_wav(path):
    with wave.open(str(path), 'rb') as w:
        assert w.getsampwidth() == 2
        n = w.getnframes()
        data = np.frombuffer(w.readframes(n), dtype=np.int16).astype(np.float64) / 32768.0
        ch = w.getnchannels()
        data = data.reshape(-1, ch)
        if ch == 1:
            data = np.repeat(data, 2, axis=1)
        return data


def save_wav(path, x):
    y = np.clip(x, -1.0, 1.0)
    pcm = (y * 32767.0).astype(np.int16)
    with wave.open(str(path), 'wb') as w:
        w.setnchannels(2)
        w.setsampwidth(2)
        w.setframerate(SR)
        w.writeframes(pcm.tobytes())


def rms_db(x):
    r = np.sqrt(np.mean(x ** 2) + 1e-12)
    return 20 * np.log10(r), 20 * np.log10(np.max(np.abs(x)) + 1e-12)


def moving_avg(x, win):
    k = np.ones(win) / win
    return np.convolve(x, k, mode='same')


def main():
    print('synthesizing music...')
    music = build_music()
    print('synthesizing sfx...')
    sfx = build_sfx()

    # ----- voiceover track
    vo = stereo()
    for i, off in enumerate(VO_OFFSETS):
        wav = WORK / f'vo-{i}.wav'
        decode_mp3(AUDIO_DIR / f'vo-{i}.mp3', wav)
        clip = load_wav(wav)
        i0 = int(round(off * SR))
        n = min(len(clip), N - i0)
        vo[i0:i0 + n] += clip[:n]
        d = len(clip) / SR
        print(f'  vo-{i}: offset {off:.2f}s dur {d:.2f}s -> ends {off + d:.2f}s')

    # normalize stems
    vo_rms, vo_pk = rms_db(vo)
    vo *= 0.88 / max(1e-9, np.max(np.abs(vo)))
    print('vo before: rms %.1f dB peak %.1f dB' % (vo_rms, vo_pk))

    mus_rms, mus_pk = rms_db(music)
    print('music raw: rms %.1f dB peak %.1f dB' % (mus_rms, mus_pk))
    music *= 0.086 / (np.sqrt(np.mean(music ** 2)) + 1e-12)  # target RMS ~ -21.3 dBFS before ducking
    sfx_rms, sfx_pk = rms_db(sfx)
    print('sfx raw: rms %.1f dB peak %.1f dB' % (sfx_rms, sfx_pk))
    sfx *= 0.20 / (np.max(np.abs(sfx)) + 1e-12)

    # ----- ducking from VO envelope
    vmono = np.abs(vo).max(axis=1)
    env = moving_avg(vmono, int(0.09 * SR))
    # asymmetric smoothing: fast attack, slower release via two passes
    env_fast = env
    env_slow = moving_avg(env_fast, int(0.35 * SR))
    duck_env = np.maximum(env_fast * 0.7, env_slow)
    duck = 1.0 - 0.46 * np.clip(duck_env / 0.09, 0.0, 1.0)
    # ducking also slightly reduces SFX
    duck_sfx = 1.0 - 0.3 * np.clip(duck_env / 0.09, 0.0, 1.0)

    # ----- master automation: brief blackout at the power-cut moment
    auto = np.ones(N)
    def ramp(t_a, t_b, v_a, v_b):
        i_a, i_b = int(t_a * SR), int(t_b * SR)
        auto[i_a:i_b] = np.linspace(v_a, v_b, i_b - i_a)
    ramp(42.18, 42.28, 1.0, 0.08)
    auto[int(42.28 * SR):int(43.34 * SR)] = 0.08
    ramp(43.34, 43.95, 0.08, 1.0)

    mix = vo + (music * (duck * auto)[:, None]) + (sfx * (duck_sfx * auto)[:, None])
    peak = np.max(np.abs(mix))
    print('mix pre-limit peak %.3f (%.1f dB)' % (peak, 20 * np.log10(peak + 1e-12)))
    if peak > 0.98:
        mix *= 0.98 / peak
    # soft-knee safety limiter
    mix = np.tanh(mix * 1.02) / 1.02
    # final loudness trim: -15.7 LUFS -> about -14.4 LUFS (true peak still around -1.6 dBFS)
    mix *= 0.83 / (np.max(np.abs(mix)) + 1e-12)

    # stems for inspection
    save_wav(WORK / 'music.wav', music * 0.9)
    save_wav(WORK / 'sfx.wav', sfx * 0.9)
    save_wav(WORK / 'vo.wav', vo)
    save_wav(WORK / 'mix.wav', mix)
    # 16k mp3 previews in repo
    subprocess.run(['ffmpeg', '-y', '-loglevel', 'error', '-i', str(WORK / 'mix.wav'), '-b:a', '192k', str(AUDIO_DIR / 'mix.mp3')], check=True)
    subprocess.run(['ffmpeg', '-y', '-loglevel', 'error', '-i', str(WORK / 'music.wav'), '-b:a', '160k', str(AUDIO_DIR / 'music.mp3')], check=True)

    print('mix stats: rms %.1f dB peak %.1f dB' % rms_db(mix))
    # per-section RMS sanity (music only, with duck)
    for a, b, label in [(0, 10.6, 'intro'), (10.6, 21, 'brand+scan'), (21, 46.9, 'scan+migrate'), (46.9, 66.9, 'links+gov'), (66.9, 78.8, 'outro')]:
        i0, i1 = int(a * SR), int(b * SR)
        seg_m = (music * (duck * auto)[:, None])[i0:i1]
        seg_v = vo[i0:i1]
        print('  %-13s music duck rms %6.1f dB | vo rms %6.1f dB' % (label, rms_db(seg_m)[0], rms_db(seg_v)[0]))
    print('done ->', WORK / 'mix.wav')


if __name__ == '__main__':
    main()
