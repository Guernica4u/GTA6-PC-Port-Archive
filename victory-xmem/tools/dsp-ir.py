#!/usr/bin/env python3
"""Reads the audio DSP's impulse responses that `VICTORY_DSP_DUMP=1` saves to
local/dsp, in the coprocessor's layout, as crates/victory-hle/src/modules/dsp/convolve.rs
reads them, and checks that they are in it.

    python3 tools/dsp-ir.py [dir-or-files...] [--wav out-dir]

Each dump is named `<kind>-o<options>-f<frames>-c<channels>-n<floats>-<hash>.<when>.f32`.
The layout, for blocks of n frames: partition p is 2n floats, bins 0..n-1 of
the 2n-point FFT of the window [s_(p-1), s_p] of the response, interleaved,
without Nyquist; then 2n floats that start with the word 0xfffface1 and a
few header words whose meaning is not known. For each dump this prints:

* the number of partitions and the high halves of header words 1 and 2;
* the check of the layout: each window's second half against the next
  window's first half (1.000 when the layout holds);
* the response's length and its gain by band, in dB: a radio or phone speaker
  is a band-pass near 300 Hz to 4 kHz, a room or a reverb is broad.

With --wav, each rebuilt response is written as a 48 kHz WAV.
"""

import re
import sys
import wave
from pathlib import Path

import numpy as np

NAME = re.compile(r"(\d+)-o(\d+)-f(\d+)-c(\d+)-n(\d+)-([0-9a-f]{16})\.(\w+)\.f32$")
END = 0xFFFFACE1
BANDS = [0, 150, 300, 600, 1000, 2000, 3000, 4000, 6000, 8000, 12000, 16000, 24000]


def windows(x, block):
    """Each partition's window, rebuilt; None when the end word is not there."""
    u = x.view("<u4")
    end = len(x) - 2 * block
    if end < 0 or u[end] != END:
        return None, None
    parts = x[:end].astype(np.float64).reshape(-1, 2 * block)
    spectra = np.zeros((len(parts), block + 1), complex)
    spectra[:, :block] = parts[:, 0::2] + 1j * parts[:, 1::2]
    return np.fft.irfft(spectra, 2 * block, axis=1), u[end : end + 16]


def main(argv):
    wav = None
    if "--wav" in argv:
        i = argv.index("--wav")
        wav = Path(argv[i + 1])
        wav.mkdir(parents=True, exist_ok=True)
        argv = argv[:i] + argv[i + 2 :]
    paths = []
    for arg in argv or ["local/dsp"]:
        p = Path(arg)
        paths += sorted(p.glob("*.f32")) if p.is_dir() else [p]
    if not paths:
        sys.exit("no dumps: play with `./run.sh play VICTORY_DSP_DUMP=1` first")
    print("floats  parts  header   overlap  seconds  gain dB by band to", BANDS[1:])
    for path in paths:
        m = NAME.search(path.name)
        if not m:
            continue
        block = int(m.group(3))
        x = np.fromfile(path, "<f4")
        b, header = windows(x, block)
        if b is None:
            print(f"{len(x):7d}  not in the layout: {path.name}")
            continue
        first, second = b[:, :block], b[:, block:]
        overlap = [
            np.dot(second[p], first[p + 1]) / (np.linalg.norm(second[p]) * np.linalg.norm(first[p + 1]))
            for p in range(len(b) - 1)
            if np.linalg.norm(second[p]) > 1e-9 and np.linalg.norm(first[p + 1]) > 1e-9
        ]
        h = second.ravel()
        live = np.flatnonzero(np.abs(h) > 1e-6 * (np.abs(h).max() or 1))
        seconds = (live[-1] + 1) / 48000 if len(live) else 0
        H = np.abs(np.fft.rfft(h, 1 << 18))
        f = np.fft.rfftfreq(1 << 18, 1 / 48000)
        gains = [20 * np.log10(H[(f >= a) & (f < c)].mean() + 1e-12) for a, c in zip(BANDS, BANDS[1:])]
        print(
            f"{len(x):7d}  {len(b):5d}  {header[1] >> 16:3d}/{header[2] >> 16:3d}"
            f"  {min(overlap) if overlap else float('nan'):.3f}   {seconds:5.2f}  "
            + " ".join(f"{g:6.1f}" for g in gains)
        )
        if wav:
            out = wav / f"{path.stem}.wav"
            pcm = (h / (np.abs(h).max() or 1) * 32000).astype("<i2")
            with wave.open(str(out), "wb") as w:
                w.setnchannels(1)
                w.setsampwidth(2)
                w.setframerate(48000)
                w.writeframes(pcm.tobytes())


if __name__ == "__main__":
    main(sys.argv[1:])
