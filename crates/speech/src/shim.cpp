// The little of whisper.cpp that Slipstream needs, without its large structs,
// whose layout Rust would otherwise have to know.
//
// No function throws, prints or keeps a pointer it was given after it returns.

#include <atomic>
#include <cstdint>
#include <exception>

#include "ggml.h"
#include "whisper.h"

static_assert(sizeof(std::atomic<int32_t>) == sizeof(int32_t), "shared with Rust");

namespace {

void quiet(ggml_log_level, const char *, void *) {}

struct Watch {
    std::atomic<int32_t> *percent;
    const std::atomic<int32_t> *stop;
};

}  // namespace

extern "C" {

// Null if the model cannot be used. `data` is copied.
whisper_context *slipstream_speech_open(const uint8_t *data, size_t size, bool is_small) noexcept {
    try {
        whisper_log_set(quiet, nullptr);
        ggml_log_set(quiet, nullptr);
        whisper_context_params params = whisper_context_default_params();
        params.use_gpu = false;
        params.flash_attn = false;
        // Finds the time of every word from the sound that the model attends to.
        // Which parts of the model know that depends on its size, so the caller tells.
        params.dtw_token_timestamps = true;
        params.dtw_aheads_preset = is_small ? WHISPER_AHEADS_SMALL : WHISPER_AHEADS_BASE;
        return whisper_init_from_buffer_with_params(const_cast<uint8_t *>(data), size, params);
    } catch (const std::exception &) {
        return nullptr;
    }
}

void slipstream_speech_close(whisper_context *speech) noexcept {
    whisper_free(speech);
}

// Gives the number of pieces found, or less than 0 if it failed or was stopped.
// `language` is a code such as "en", or "auto".
int32_t slipstream_speech_run(whisper_context *speech, const float *samples, int32_t count,
                              const char *language, int32_t threads,
                              std::atomic<int32_t> *percent,
                              const std::atomic<int32_t> *stop) noexcept {
    try {
        Watch watch{percent, stop};
        whisper_full_params params = whisper_full_default_params(WHISPER_SAMPLING_BEAM_SEARCH);
        params.beam_search.beam_size = 5;
        params.n_threads = threads;
        params.language = language;
        params.print_progress = false;
        params.print_realtime = false;
        params.print_timestamps = false;
        params.print_special = false;
        params.suppress_nst = true;
        // One mistake would otherwise be repeated until the end.
        params.no_context = true;
        params.token_timestamps = true;
        // Every word on its own, with its own time.
        params.max_len = 1;
        params.split_on_word = true;
        params.progress_callback = [](whisper_context *, whisper_state *, int done, void *data) {
            static_cast<Watch *>(data)->percent->store(done);
        };
        params.progress_callback_user_data = &watch;
        params.abort_callback = [](void *data) {
            return static_cast<Watch *>(data)->stop->load() != 0;
        };
        params.abort_callback_user_data = &watch;
        const int failed = whisper_full(speech, params, samples, count);
        if (failed != 0 || stop->load() != 0) {
            return -1;
        }
        return whisper_full_n_segments(speech);
    } catch (const std::exception &) {
        return -1;
    }
}

// The words of the piece `n`, which stay valid until the next run. Times are in
// hundredths of a second.
const char *slipstream_speech_piece(whisper_context *speech, int32_t n, int64_t *from,
                                    int64_t *to, float *silence) noexcept {
    *from = -1;
    *to = -1;
    const int count = whisper_full_n_tokens(speech, n);
    for (int i = 0; i < count; i++) {
        const whisper_token_data token = whisper_full_get_token_data(speech, n, i);
        if (token.id < whisper_token_eot(speech) && token.t_dtw >= 0) {
            *from = *from < 0 ? token.t_dtw : *from;
            *to = token.t_dtw;
        }
    }
    *silence = whisper_full_get_segment_no_speech_prob(speech, n);
    return whisper_full_get_segment_text(speech, n);
}
}
