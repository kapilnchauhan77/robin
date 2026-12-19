#!/usr/bin/env bash
# Builds talk.wav (16 kHz mono) from talk.txt: "Voice|line" per utterance, two voices, 2.6-4.0 s pauses between lines.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
i=0
: > "$work/list.txt"
while IFS='|' read -r voice text; do
  [ -z "$text" ] && continue
  i=$((i + 1))
  say -v "$voice" -r 185 -o "$work/$i.aiff" "$text"
  ffmpeg -loglevel error -y -i "$work/$i.aiff" -ar 16000 -ac 1 -c:a pcm_s16le "$work/$i.wav"
  gap=$(awk -v n="$i" 'BEGIN { srand(n); printf "%.2f", 2.6 + rand() * 1.4 }')
  ffmpeg -loglevel error -y -f lavfi -t "$gap" -i anullsrc=r=16000:cl=mono -c:a pcm_s16le "$work/s$i.wav"
  printf "file '%s'\nfile '%s'\n" "$work/$i.wav" "$work/s$i.wav" >> "$work/list.txt"
done < talk.txt
ffmpeg -loglevel error -y -f lavfi -t 1.5 -i anullsrc=r=16000:cl=mono -c:a pcm_s16le "$work/lead.wav"
{ printf "file '%s'\n" "$work/lead.wav"; cat "$work/list.txt"; } > "$work/all.txt"
ffmpeg -loglevel error -y -f concat -safe 0 -i "$work/all.txt" -c copy talk.wav
rm -rf "$work"
echo "talk.wav: $i utterances, $(ffprobe -v error -show_entries format=duration -of csv=p=0 talk.wav) s"
