// shim.cpp: the few plain C functions toolcrab-tts calls (declared by hand in src/engine.rs).
// The engine's parameter structs stay on this side, so Rust never mirrors their layout.

#include "omnivoice.h"
#include "rvq-file.h"

#include <sys/stat.h>
#include <unistd.h>

// Bits per code in a .rvq file, as written by upstream's tools/omnivoice-codec.cpp.
static const int RVQ_CODE_BITS = 11;

// Entries per codec codebook. The model's audio vocabulary (1025) adds only its mask id on top,
// which the codec never emits.
static const int32_t RVQ_CODEBOOK_SIZE = 1024;

// tts_voice_read results.
enum {
    TTS_VOICE_OK         = 0,
    TTS_VOICE_UNREADABLE = 1,
    TTS_VOICE_TOO_LONG   = 2,
    TTS_VOICE_BAD_CODE   = 3,
};

struct tts_voice {
    std::vector<int32_t> codes;
    int                  ref_t;
};

extern "C" {

// Points fd 1 at stderr and returns a duplicate of the original stdout, or -1. ggml prints
// some diagnostics with printf, which would corrupt the framed output.
int tts_take_stdout(void) {
    int fd = dup(1);
    if (fd < 0 || dup2(2, 1) < 0) {
        return -1;
    }
    return fd;
}

// Loads the model and the codec. n_threads <= 0 keeps the engine default. NULL on failure,
// the reason in tts_last_error().
ov_context * tts_engine_new(const char * model_path, const char * codec_path, int n_threads) {
    ov_init_params p;
    ov_init_default_params(&p);
    p.model_path = model_path;
    p.codec_path = codec_path;
    p.n_threads  = n_threads;
    return ov_init(&p);
}

void tts_engine_free(ov_context * ov) {
    ov_free(ov);
}

const char * tts_last_error(void) {
    return ov_last_error();
}

int tts_num_codebooks(const ov_context * ov) {
    return ov_num_codebooks(ov);
}

// Reads a pre-encoded reference (.rvq) of n_codebooks codebooks; needs no model. Returns a
// TTS_VOICE_* code; *out is set only on TTS_VOICE_OK. TOO_LONG: more than max_frames frames
// (checked from the file size, before reading); BAD_CODE: a code is not a codebook entry.
int tts_voice_read(const char * path, int n_codebooks, int max_frames, tts_voice ** out) {
    *out = nullptr;
    struct stat st;
    if (n_codebooks <= 0 || stat(path, &st) != 0) {
        return TTS_VOICE_UNREADABLE;
    }
    if ((uint64_t) st.st_size * 8 / ((uint64_t) n_codebooks * RVQ_CODE_BITS) > (uint64_t) max_frames) {
        return TTS_VOICE_TOO_LONG;
    }
    tts_voice * v = new tts_voice();
    v->ref_t      = 0;
    if (!rvq_read_file(path, n_codebooks, RVQ_CODE_BITS, v->codes, &v->ref_t) || v->ref_t <= 0) {
        delete v;
        return TTS_VOICE_UNREADABLE;
    }
    for (int32_t code : v->codes) {
        if (code < 0 || code >= RVQ_CODEBOOK_SIZE) {
            delete v;
            return TTS_VOICE_BAD_CODE;
        }
    }
    *out = v;
    return TTS_VOICE_OK;
}

void tts_voice_free(tts_voice * v) {
    delete v;
}

// One buffered synthesis in a single engine pass (chunking off, post step off); sampling stays
// at the engine defaults but for steps and t_shift. frames > 0 fixes the length in codec frames,
// frames <= 0 lets the engine estimate it; steps <= 0 and t_shift <= 0 keep the default. On success *samples (free with
// tts_samples_free) holds *n_samples mono 24 kHz floats.
int tts_synthesize(ov_context *      ov,
                   const char *      text,
                   const tts_voice * voice,
                   const char *      voice_text,
                   int               frames,
                   int               steps,
                   float             t_shift,
                   uint64_t          seed,
                   float **          samples,
                   int *             n_samples) {
    ov_tts_params p;
    ov_tts_default_params(&p);
    p.text               = text;
    p.T_override         = frames > 0 ? frames : 0;
    p.chunk_duration_sec = 0.0f;
    p.mg_seed            = seed;
    p.ref_audio_tokens   = voice->codes.data();
    p.ref_T              = voice->ref_t;
    p.ref_text           = voice_text;
    p.postproc           = false;
    if (steps > 0) {
        p.mg_num_step = steps;
    }
    if (t_shift > 0.0f) {
        p.mg_t_shift = t_shift;
    }

    ov_audio out = {};
    int      rc  = ov_synthesize(ov, &p, &out);
    *samples     = out.samples;
    *n_samples   = out.n_samples;
    return rc;
}

void tts_samples_free(float * samples) {
    ov_audio a = {};
    a.samples  = samples;
    ov_audio_free(&a);
}

}
