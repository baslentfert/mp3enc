// Polyphase analysis filterbank (ISO 11172-3 §C.1.3).
#pragma once

#include <array>
#include <span>

namespace mp3enc {

/// Subband samples of one granule: 18 time slots × 32 subbands.
using Subbands = std::array<std::array<double, 32>, 18>;

/// Per-channel analysis state (512-sample FIFO, newest sample at index 0).
class Analysis {
public:
    /// Filter 576 new PCM samples (full scale = 1.0) into 18×32 subband samples.
    /// Odd slots of odd subbands are negated (frequency inversion, undone by the decoder).
    void granule(std::span<const double, 576> pcm, Subbands& out);

private:
    std::array<double, 512> x_{};
};

}  // namespace mp3enc
