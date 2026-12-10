// Sample-rate conversion for low bitrates (DESIGN §0): polyphase windowed-sinc (Kaiser) with a
// centred kernel: no net delay, so gapless timing is preserved.
#pragma once

#include <cstddef>
#include <cstdint>
#include <span>
#include <vector>

namespace mp3enc {

/// Streaming resampler for one channel: `process` returns every output sample whose kernel lies
/// inside the input seen so far, `finish` the rest (input beyond the end counts as zero). The
/// concatenated output is bit-identical to `resample` on the whole signal.
class Resampler {
public:
    /// From `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
    Resampler(std::uint32_t from, std::uint32_t to, double cutoff);

    std::vector<double> process(std::span<const double> x);
    std::vector<double> finish();

private:
    std::vector<double> produce(std::size_t end);

    std::size_t up_;
    std::size_t down_;
    /// Kernel per phase p (fraction p/up of an input sample), taps k = −HALF+1 ..= HALF.
    std::vector<std::vector<double>> kernels_;
    /// Input still needed, starting at absolute index `in_base_`; `in_count_` samples received.
    std::vector<double> input_;
    std::size_t in_base_ = 0;
    std::size_t in_count_ = 0;
    /// Next output sample.
    std::size_t next_ = 0;
};

/// Resamples one whole channel from `from` Hz to `to` Hz (to < from), lowpass at `cutoff` Hz.
std::vector<double> resample(std::span<const double> x, std::uint32_t from, std::uint32_t to, double cutoff);

}  // namespace mp3enc
