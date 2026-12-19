#!/usr/bin/env python3
"""Builds a realistic conversation wav (16 kHz mono) from a script, for P0 tests.

Script lines: `Voice|text`. ` / ` inside the text is a mid-sentence pause of 300-700 ms (the speaker stops to think).
Between lines: 0.7-1.8 s, like people taking turns. `#` lines and blank lines are skipped. Deterministic (seeded).

    board/test/make-convo.py board/test/convo/onboarding.txt /tmp/onboarding.wav
"""
import random
import subprocess
import sys
import tempfile
from pathlib import Path

RATE = 16000


def run(*a):
    subprocess.run(a, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def silence(path, secs):
    run("ffmpeg", "-y", "-f", "lavfi", "-t", f"{secs:.3f}", "-i", f"anullsrc=r={RATE}:cl=mono", "-c:a", "pcm_s16le", str(path))


def main(src, dst, seed=7):
    rnd = random.Random(seed)
    work = Path(tempfile.mkdtemp(prefix="robin-convo-"))
    parts = []
    silence(work / "lead.wav", 1.5)
    parts.append(work / "lead.wav")
    n = 0
    lines = [l.strip() for l in Path(src).read_text().splitlines()]
    lines = [l for l in lines if l and not l.startswith("#")]
    pauses = []
    for li, line in enumerate(lines):
        voice, text = line.split("|", 1)
        chunks = [c.strip() for c in text.split(" / ") if c.strip()]
        for ci, chunk in enumerate(chunks):
            n += 1
            aiff, wav = work / f"{n}.aiff", work / f"{n}.wav"
            run("say", "-v", voice, "-r", "180", "-o", str(aiff), chunk)
            run("ffmpeg", "-y", "-i", str(aiff), "-ar", str(RATE), "-ac", "1", "-c:a", "pcm_s16le", str(wav))
            parts.append(wav)
            last = ci == len(chunks) - 1
            gap = rnd.uniform(0.7, 1.8) if last else rnd.uniform(0.3, 0.7)
            if not last:
                pauses.append(gap)
            if li == len(lines) - 1 and last:
                gap = 3.0
            s = work / f"s{n}.wav"
            silence(s, gap)
            parts.append(s)
    lst = work / "list.txt"
    lst.write_text("".join(f"file '{p}'\n" for p in parts))
    run("ffmpeg", "-y", "-f", "concat", "-safe", "0", "-i", str(lst), "-c", "copy", dst)
    dur = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", dst],
                         capture_output=True, text=True).stdout.strip()
    for p in work.iterdir():
        p.unlink()
    work.rmdir()
    print(f"{dst}: {len(lines)} lines, {n} chunks, {len(pauses)} mid-sentence pauses "
          f"({min(pauses or [0]):.2f}-{max(pauses or [0]):.2f} s), {dur} s")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], int(sys.argv[3]) if len(sys.argv) > 3 else 7)
