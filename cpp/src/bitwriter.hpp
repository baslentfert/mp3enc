// MSB-first bit writer (rust/src/bitstream.rs BitWriter).
#pragma once

#include <cassert>
#include <cstddef>
#include <cstdint>
#include <utility>
#include <vector>

namespace mp3enc {

class BitWriter {
public:
    /// Append the low `bits` bits of `value` (bits ≤ 32).
    void put(std::uint32_t value, std::uint32_t bits) {
        assert(bits <= 32);
        if (bits == 0) return;
        assert(bits == 32 || (value >> bits) == 0);
        acc_ = (acc_ << bits) | (static_cast<std::uint64_t>(value) & ((std::uint64_t{1} << bits) - 1));
        n_ += bits;
        while (n_ >= 8) {
            n_ -= 8;
            buf_.push_back(static_cast<std::uint8_t>(acc_ >> n_));
        }
    }

    [[nodiscard]] std::size_t bit_len() const { return buf_.size() * 8 + n_; }

    /// Bytes written so far, the last one zero-padded.
    std::vector<std::uint8_t> into_bytes() && {
        if (n_ > 0) put(0, 8 - n_);
        return std::move(buf_);
    }

private:
    std::vector<std::uint8_t> buf_;
    std::uint64_t acc_ = 0;
    std::uint32_t n_ = 0;
};

}  // namespace mp3enc
