#!/bin/bash
# Re-records every voice's sample ("Play sample" in Settings) with the real model, without
# sound, and writes crates/toolcrab_tts/voices/<language>/<id>.ogg and the manifest
# crates/toolcrab_tts/voices/samples.sha256 the tests check them against. Run it after a change
# to a sample text, a voice, the model set, the steps, the seed or the schedule; commit the
# changed files. Run it too after a change to what the manifest cannot see: the helper
# (vendor/omnivoice.cpp and its patch) and the encoder (the ffmpeg version or the ffmpeg line
# below). It keeps the GPU busy for some minutes. macOS only (the helper is).
#
#   scripts/record-voice-samples.sh
#
# Needs the voice model on disk: by default where the app keeps it on macOS; otherwise set
# TOOLCRAB_VOICE_MODELS to the folder holding omnivoice-base-Q8_0.gguf and
# omnivoice-tokenizer-Q8_0.gguf. Needs ffmpeg: FFMPEG overrides which, else the one on PATH,
# else /opt/homebrew/bin/ffmpeg.
#
# Each unit of a sample is one logical stream of a chained Ogg Vorbis, so the player keeps its
# pause between units. ffmpeg's own Vorbis encoder takes only stereo, so the mono speech is
# copied to both channels at its level (`-ac 2` would lower it by 3 dB). The ffmpeg line must
# stay equal to the one in a_tone_round_trips_through_the_recorders_encoder
# (crates/toolcrab_read_aloud/src/service/samples/tests.rs).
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
TOOLCRAB_TTS_HELPER="${CARGO_TARGET_DIR:-$PWD/target}/release/toolcrab-tts" \
TOOLCRAB_VOICE_MODELS="$models" \
TOOLCRAB_SAMPLES_OUT="$out" \
    cargo test -p toolcrab_read_aloud --lib -- --ignored --exact \
    service::samples::tests::record_voice_samples

# Every voice is encoded into $out first, so a failure leaves the voices' folder as it was.
count=0
for dir in "$out"/*/*/; do
    dir=${dir%/}
    ogg="$dir.ogg"
    : >"$ogg"
    n=0
    while [[ -f "$dir/$n.wav" ]]; do
        "$ffmpeg" -nostdin -loglevel error -y -i "$dir/$n.wav" -c:a vorbis -strict experimental \
            -af "pan=stereo|c0=c0|c1=c0" -q:a 5 "$dir/$n.ogg"
        cat "$dir/$n.ogg" >>"$ogg"
        n=$((n + 1))
    done
    count=$((count + 1))
done
TOOLCRAB_SAMPLES_OUT="$out" \
    cargo test -p toolcrab_read_aloud --lib -- --ignored --exact \
    service::samples::tests::write_voice_samples_manifest

for ogg in "$out"/*/*.ogg; do
    code=$(basename "$(dirname "$ogg")")
    cp "$ogg" "crates/toolcrab_tts/voices/$code/$(basename "$ogg")"
done
cp "$out/samples.sha256" crates/toolcrab_tts/voices/samples.sha256
echo "recorded $count samples"
