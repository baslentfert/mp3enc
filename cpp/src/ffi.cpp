// C ABI for embedding the encoder (rust/src/ffi.rs).

#include <exception>
#include <memory>
#include <mutex>
#include <span>
#include <stdexcept>
#include <string>
#include <vector>

#include "mp3enc/mp3enc.h"
#include "mp3enc/mp3enc.hpp"

namespace {

std::mutex result_mutex;
std::vector<std::uint8_t> result;  // guarded by result_mutex

void set_result(std::vector<std::uint8_t> bytes) {
    const std::lock_guard lock(result_mutex);
    result = std::move(bytes);
}

mp3enc::Config make_config(uint32_t vbr, uint32_t value, uint32_t mode) {
    mp3enc::Config cfg;
    if (vbr == 1) cfg.rate = mp3enc::Vbr{value};
    else cfg.rate = mp3enc::Cbr{value};
    cfg.channel_mode = mode == 1 ? mp3enc::ChannelMode::Stereo : mode == 2 ? mp3enc::ChannelMode::Mono : mp3enc::ChannelMode::Joint;
    return cfg;
}

}  // namespace

struct mp3_stream {
    mp3enc::StreamEncoder enc;
    std::size_t channels;
    /// Bytes (or error text) of the last call.
    std::vector<std::uint8_t> result;

    /// Runs `f` (returning the result bytes); 0 on success, 1 with the error text on failure.
    template <class F>
    int32_t run(F&& f) {
        try {
            result = f();
            return 0;
        } catch (const std::exception& e) {
            const std::string msg = e.what();
            result.assign(msg.begin(), msg.end());
            return 1;
        }
    }
};

extern "C" {

float* mp3_alloc_f32(size_t n) { return std::make_unique<float[]>(n).release(); }

void mp3_free_f32(float* p, size_t /*n*/) { std::unique_ptr<float[]> owned(p); }

int32_t mp3_encode(const float* left, const float* right, size_t n, uint32_t sample_rate, uint32_t vbr, uint32_t value,
                   uint32_t mode) {
    mp3enc::Audio audio;
    audio.sample_rate = sample_rate;
    audio.channels.emplace_back(left, left + n);
    if (right != nullptr) audio.channels.emplace_back(right, right + n);
    const mp3enc::Config cfg = make_config(vbr, value, mode);
    try {
        set_result(mp3enc::encode(audio, cfg).bytes);
        return 0;
    } catch (const std::exception& e) {
        const std::string msg = e.what();
        set_result({msg.begin(), msg.end()});
        return 1;
    }
}

const uint8_t* mp3_result_ptr(void) {
    const std::lock_guard lock(result_mutex);
    return result.data();
}

size_t mp3_result_len(void) {
    const std::lock_guard lock(result_mutex);
    return result.size();
}

mp3_stream* mp3_stream_create(uint32_t sample_rate, uint32_t channels, uint32_t vbr, uint32_t value, uint32_t mode) {
    try {
        return new mp3_stream{.enc = mp3enc::StreamEncoder(sample_rate, channels, make_config(vbr, value, mode)),
                              .channels = channels,
                              .result = {}};
    } catch (const std::exception& e) {
        const std::string msg = e.what();
        set_result({msg.begin(), msg.end()});
        return nullptr;
    }
}

int32_t mp3_stream_encode(mp3_stream* s, const float* left, const float* right, size_t n) {
    return s->run([&] {
        if (s->channels == 1 && right != nullptr) throw std::invalid_argument("mono stream: right channel must be NULL");
        if (n > 0 && (left == nullptr || (s->channels == 2 && right == nullptr)))
            throw std::invalid_argument("channel pointer is NULL");
        const auto piece = [n](const float* p) { return n > 0 && p != nullptr ? std::span(p, n) : std::span<const float>{}; };
        return s->enc.encode(piece(left), piece(right));
    });
}

int32_t mp3_stream_finish(mp3_stream* s) {
    return s->run([&] { return s->enc.finish(); });
}

int32_t mp3_stream_tag_frame(mp3_stream* s) {
    return s->run([&] {
        if (!s->enc.finished()) throw std::logic_error("mp3_stream_tag_frame before mp3_stream_finish");
        return s->enc.tag_frame().value_or(std::vector<std::uint8_t>{});
    });
}

const uint8_t* mp3_stream_result_ptr(const mp3_stream* s) { return s->result.data(); }

size_t mp3_stream_result_len(const mp3_stream* s) { return s->result.size(); }

void mp3_stream_free(mp3_stream* s) { delete s; }

}  // extern "C"
