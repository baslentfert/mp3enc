// C ABI for embedding the encoder (rust/src/ffi.rs).

#include <exception>
#include <memory>
#include <mutex>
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

}  // namespace

extern "C" {

float* mp3_alloc_f32(size_t n) { return std::make_unique<float[]>(n).release(); }

void mp3_free_f32(float* p, size_t /*n*/) { std::unique_ptr<float[]> owned(p); }

int32_t mp3_encode(const float* left, const float* right, size_t n, uint32_t sample_rate, uint32_t vbr, uint32_t value,
                   uint32_t mode) {
    mp3enc::Audio audio;
    audio.sample_rate = sample_rate;
    audio.channels.emplace_back(left, left + n);
    if (right != nullptr) audio.channels.emplace_back(right, right + n);
    mp3enc::Config cfg;
    if (vbr == 1) cfg.rate = mp3enc::Vbr{value};
    else cfg.rate = mp3enc::Cbr{value};
    cfg.channel_mode = mode == 1 ? mp3enc::ChannelMode::Stereo : mode == 2 ? mp3enc::ChannelMode::Mono : mp3enc::ChannelMode::Joint;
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

}  // extern "C"
