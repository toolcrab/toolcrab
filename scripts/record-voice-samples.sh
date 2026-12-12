#!/bin/bash
# Re-records every voice's sample ("Play sample" in Settings) with the real model, without
# sound, and writes crates/toolcrab_tts/voices/<language>/<id>.ogg and the manifest
# crates/toolcrab_tts/voices/samples.sha256 the tests check them against. Run it after a change
# to a sample text, a voice, the model set, the steps, the seed or the schedule; commit the
# changed files. It keeps the GPU busy for some minutes.
#
#   scripts/record-voice-samples.sh
#
# Needs the voice model on disk: by default where the app keeps it on macOS; otherwise set
# TOOLCRAB_VOICE_MODELS to the folder holding omnivoice-base-Q8_0.gguf and
# omnivoice-tokenizer-Q8_0.gguf. Needs ffmpeg (FFMPEG overrides which).
#
# Each unit of a sample is one logical stream of a chained Ogg Vorbis, so the player keeps its
# pause between units. ffmpeg's own Vorbis encoder takes only stereo, so the mono speech is
# copied to both channels at its level (`-ac 2` would lower it by 3 dB).
set -euo pipefail

cd "$(dirname "$0")/.."

ffmpeg=${FFMPEG:-$(command -v ffmpeg || echo /opt/homebrew/bin/ffmpeg)}
models=${TOOLCRAB_VOICE_MODELS:-"$HOME/Library/Application Support/toolcrab/models/voice"}
if [[ ! -x "$ffmpeg" ]]; then
    echo "no ffmpeg at $ffmpeg" >&2
    exit 1
fi
if [[ ! -f "$models/omnivoice-base-Q8_0.gguf" || ! -f "$models/omnivoice-tokenizer-Q8_0.gguf" ]]; then
    echo "no Q8 voice model in $models (set TOOLCRAB_VOICE_MODELS)" >&2
    exit 1
fi

out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

cargo build --release -p toolcrab_tts_helper
TOOLCRAB_TTS_HELPER="$PWD/target/release/toolcrab-tts" \
TOOLCRAB_VOICE_MODELS="$models" \
TOOLCRAB_SAMPLES_OUT="$out" \
    cargo test -p toolcrab_read_aloud --lib -- --ignored --exact \
    service::samples::tests::record_voice_samples

count=0
for dir in "$out"/*/*/; do
    dir=${dir%/}
    id=$(basename "$dir")
    code=$(basename "$(dirname "$dir")")
    ogg="crates/toolcrab_tts/voices/$code/$id.ogg"
    : >"$ogg.part"
    n=0
    while [[ -f "$dir/$n.wav" ]]; do
        "$ffmpeg" -nostdin -loglevel error -y -i "$dir/$n.wav" -c:a vorbis -strict experimental \
            -af "pan=stereo|c0=c0|c1=c0" -q:a 5 "$dir/$n.ogg"
        cat "$dir/$n.ogg" >>"$ogg.part"
        n=$((n + 1))
    done
    mv "$ogg.part" "$ogg"
    count=$((count + 1))
done
cp "$out/samples.sha256" crates/toolcrab_tts/voices/samples.sha256
echo "recorded $count samples"
