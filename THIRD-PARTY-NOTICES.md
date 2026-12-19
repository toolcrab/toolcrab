# Third-party notices

Toolcrab's own code is MIT OR Apache-2.0 (see `README.md`). This file lists the parts that are
not Rust crates, or whose licence differs from the usual MIT / Apache-2.0, and the models the
app downloads at run time. The colour themes are listed in
[THIRD-PARTY-THEMES.md](THIRD-PARTY-THEMES.md). The other Rust crates in `Cargo.lock` carry
their licences in their package metadata; `cargo metadata` lists them. Each package (the macOS
app, the Windows installer, the `.deb` and the AppImage) carries this file, the themes' file and
`THIRD-PARTY-LICENSES.txt`, the licence texts of all the crates in it, which
`packaging/licenses.sh` writes with cargo-about.

## Built into the app

| Part | Where it comes from | Licence |
| --- | --- | --- |
| whisper.cpp 1.8.3 (speech to text) | Vendored in `vendor/whisper-rs-sys/whisper.cpp/` as part of the `whisper-rs-sys` 0.15.0 crate, with the changes in `vendor/whisper-rs-sys.patch`; built from source | MIT, Copyright (c) 2023-2024 The ggml authors (`vendor/whisper-rs-sys/whisper.cpp/LICENSE`) |
| `whisper-rs` 0.16.0, `whisper-rs-sys` 0.15.0 (the Rust bindings to whisper.cpp) | crates.io; `whisper-rs-sys` vendored as above | Unlicense |
| llama.cpp and ggml (the text model runtime; whisper.cpp is built against the same ggml) | The source shipped inside the `llama-cpp-sys-2` 0.1.161 crate, used through `llama-cpp-2` 0.1.161; built from source | MIT, Copyright (c) 2023-2026 The ggml authors (`llama.cpp/LICENSE` in that crate); the crates themselves are MIT OR Apache-2.0 |
| omnivoice.cpp a650381 (text to speech, in the `toolcrab-tts` helper program, not in the app binary) | Vendored in `vendor/omnivoice.cpp/` from <https://github.com/ServeurpersoCom/omnivoice.cpp>, with the changes in `vendor/omnivoice.cpp.patch`; built from source | MIT, Copyright (c) 2023-2026 The omnivoice.cpp authors (`vendor/omnivoice.cpp/LICENSE`, also at the end of `THIRD-PARTY-LICENSES.txt`) |
| ggml fork ef4555b (the runtime of omnivoice.cpp, separate from the app's ggml) | Vendored in `vendor/omnivoice.cpp/ggml/` from <https://github.com/ServeurpersoCom/ggml>; built from source | MIT, Copyright (c) 2023-2026 The ggml authors (`vendor/omnivoice.cpp/ggml/LICENSE`, also at the end of `THIRD-PARTY-LICENSES.txt`) |
| Unicode CLDR number spellout rules, tag `release-49` (numbers as words for read-aloud) | Vendored as plain text in `crates/toolcrab_tts/data/rbnf/` from <https://github.com/unicode-org/cldr> | Unicode-3.0, Copyright © Unicode, Inc. (`crates/toolcrab_tts/data/rbnf/LICENSE-UNICODE.txt`, also at the end of `THIRD-PARTY-LICENSES.txt`) |
| `ogg` 0.8.0 (the container of the voices' recorded samples, read through `lewton` 0.10.2, which is MIT OR Apache-2.0) | crates.io | BSD-3-Clause |
| `webpki-roots` 1.0.12 (the root certificates `ureq` trusts when it downloads a model) | crates.io | CDLA-Permissive-2.0 |

## Downloaded at run time, not shipped

The models are not part of the repository or of a build. The app downloads one only when you
ask for it (Settings → Dictation, Read aloud or Text model, or `dictation.model_download` /
`dictation.text_model_download` / `read_aloud.model_download` / `text.model_download`),
from the pinned Hugging Face URL below, and checks its size and SHA-256. Each model keeps its own
licence and terms.

| Model (as the code names it) | File | Source | Licence |
| --- | --- | --- | --- |
| Whisper `turbo-q5_0` (the default speech model) | `ggml-large-v3-turbo-q5_0.bin` | <https://huggingface.co/ggerganov/whisper.cpp> | See the model's page |
| Whisper `turbo` | `ggml-large-v3-turbo.bin` | <https://huggingface.co/ggerganov/whisper.cpp> | See the model's page |
| Whisper `small-q5_1` | `ggml-small-q5_1.bin` | <https://huggingface.co/ggerganov/whisper.cpp> | See the model's page |
| Silero speech detector `silero-v5.1.2` (finds the pauses; downloaded with the speech model) | `ggml-silero-v5.1.2.bin` | <https://huggingface.co/ggml-org/whisper-vad> | See the model's page |
| Gemma 4 E2B (text actions) | `gemma-4-E2B-it-Q4_K_M.gguf` | <https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF> | See the model's page |
| Gemma 4 E4B (the default text model) | `gemma-4-E4B-it-Q4_K_M.gguf` | <https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF> | See the model's page |
| Gemma 4 12B | `gemma-4-12b-it-Q4_K_M.gguf` | <https://huggingface.co/unsloth/gemma-4-12b-it-GGUF> | See the model's page |
| OmniVoice voice model `omnivoice-q8` or `omnivoice-q4` (Read aloud; the computer gets one set, the model with its audio tokenizer) | `omnivoice-base-Q8_0.gguf` + `omnivoice-tokenizer-Q8_0.gguf`, or `omnivoice-base-Q4_K_M.gguf` + `omnivoice-tokenizer-Q4_K_M.gguf` | <https://huggingface.co/Serveurperso/OmniVoice-GGUF> (GGUF of <https://huggingface.co/k2-fsa/OmniVoice>) | Weights CC BY-NC 4.0, non-commercial use only; the audio tokenizer under the Boson Higgs Audio 2 Community License. The reference voices built into the app and their recorded samples (`crates/toolcrab_tts/voices/`, the `.rvq` and `.ogg` files) are outputs of this model |

The exact URLs, sizes and checksums are in `crates/toolcrab_speech/src/models.rs` (speech),
`crates/toolcrab_text_service/src/catalog.rs` (text) and `crates/toolcrab_tts/src/models.rs`
(voice).

## On the project page, not in the app

| Part | Where it comes from | Licence |
| --- | --- | --- |
| Onest (the headings' font on the project page), a weight-680 instance subset to Latin and Cyrillic: `site/assets/fonts/onest-display.woff2` | [google/fonts](https://github.com/google/fonts/tree/main/ofl/onest), `Onest[wght].ttf` | SIL Open Font License 1.1, Copyright 2021 The Onest Project Authors (`site/assets/fonts/OFL-Onest.txt`) |
