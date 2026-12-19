#!/usr/bin/env python3
"""Writes quit-traps.wav: "Robin, open Calculator." then "Robin, quit Calculator" + pause + "and then come eat with us."
at pauses of 300, 450 and 600 ms (TTS edge silence trimmed). Quit must not run at 300 and 450.
usage: make-quit-traps.py out.wav ["Robin, can you quit Calculator"]   (the second argument replaces the quit phrase,
for the filler variants: "Robin, please quit Calculator", "Okay. Robin, quit Calculator", ...)"""
import subprocess, sys, wave, struct, tempfile, os
d = tempfile.mkdtemp()
def pcm(t, v="Samantha"):
    a, w = d + "/t.aiff", d + "/t.wav"
    subprocess.run(["say", "-v", v, "-o", a, t], check=True)
    subprocess.run(["afconvert", "-f", "WAVE", "-d", "LEI16@16000", "-c", "1", a, w], check=True)
    with wave.open(w) as f: raw = f.readframes(f.getnframes())
    s = struct.unpack('<%dh' % (len(raw) // 2), raw)
    i = 0
    while i < len(s) and abs(s[i]) < 300: i += 1
    j = len(s)
    while j > i and abs(s[j - 1]) < 300: j -= 1
    return struct.pack('<%dh' % (j - i), *s[i:j])
sil = lambda s: b'\0\0' * int(16000 * s)
a, b, c = pcm("Robin, open Calculator."), pcm(sys.argv[2] if len(sys.argv) > 2 else "Robin, quit Calculator"), pcm("and then come eat with us.")
out = sil(1.5) + a + sil(4)
for ms in (300, 450, 600): out += b + sil(ms / 1000) + c + sil(5)
with wave.open(sys.argv[1], "wb") as o:
    o.setnchannels(1); o.setsampwidth(2); o.setframerate(16000); o.writeframes(out)
