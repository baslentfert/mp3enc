// Bit-reservoir stream writer (DESIGN §8): each frame's main data first fills the free bytes
// left in earlier frames' main-data slots. Bytes stay in `out` until `take` hands them out;
// offsets are absolute (counted from the start of the stream).
#pragma once

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <deque>
#include <span>
#include <stdexcept>
#include <string>
#include <vector>

namespace mp3enc {

/// Maximum main_data_begin (9 bits, MPEG-1).
inline constexpr std::size_t RESV_MAX = 511;
/// Maximum main_data_begin in MPEG-2 LSF (8 bits).
inline constexpr std::size_t RESV_MAX_LSF = 255;

class StreamWriter {
public:
    /// Start a stream with `prefix` bytes reserved (e.g. for the Xing/Info frame) and a given
    /// reservoir cap (RESV_MAX_LSF for MPEG-2 LSF).
    explicit StreamWriter(std::size_t prefix, std::size_t max = RESV_MAX) : out(prefix, 0), max_(max) {}

    /// Reservoir bytes available to the next frame (= its main_data_begin).
    [[nodiscard]] std::size_t available() const { return free_.size(); }

    /// Append a frame: `head` = header + side info, then a main-data slot of `slot` bytes.
    void push_frame(std::span<const std::uint8_t> head, std::span<const std::uint8_t> main, std::size_t slot) {
        if (main.size() > free_.size() + slot)
            throw std::logic_error("main data " + std::to_string(main.size()) + " exceeds reservoir " +
                                   std::to_string(free_.size()) + " + slot " + std::to_string(slot));
        frame_offsets.push_back(base_ + out.size());
        out.insert(out.end(), head.begin(), head.end());
        const std::size_t slot_start = out.size();  // index into `out`
        out.resize(slot_start + slot, 0);

        const std::size_t in_resv = std::min(main.size(), free_.size());
        for (std::size_t i = 0; i < in_resv; ++i) {
            out[free_.front() - base_] = main[i];
            free_.pop_front();
        }
        const auto rest = main.subspan(in_resv);
        std::copy(rest.begin(), rest.end(), out.begin() + static_cast<std::ptrdiff_t>(slot_start));
        for (std::size_t p = slot_start + rest.size(); p < slot_start + slot; ++p) free_.push_back(base_ + p);
        while (free_.size() > max_) free_.pop_front();  // stays zero (ancillary data)
    }

    /// Removes and returns the bytes that are final: everything before the oldest reservoir
    /// byte a later frame may still fill (`all`: everything, at the end of the stream).
    std::vector<std::uint8_t> take(bool all) {
        const std::size_t end = all || free_.empty() ? out.size() : free_.front() - base_;
        std::vector<std::uint8_t> done(out.begin(), out.begin() + static_cast<std::ptrdiff_t>(end));
        out.erase(out.begin(), out.begin() + static_cast<std::ptrdiff_t>(end));
        base_ += end;
        return done;
    }

    /// Bytes not yet taken, starting at stream offset `base()`.
    std::vector<std::uint8_t> out;
    /// Absolute start offset of every audio frame.
    std::vector<std::size_t> frame_offsets;

    /// Stream offset of `out[0]`.
    [[nodiscard]] std::size_t base() const { return base_; }

private:
    std::size_t base_ = 0;
    /// Free main-data byte positions (absolute), oldest first.
    std::deque<std::size_t> free_;
    /// Reservoir cap (largest main_data_begin).
    std::size_t max_;
};

}  // namespace mp3enc
