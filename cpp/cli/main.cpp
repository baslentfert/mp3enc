// Command-line front end (same options, messages and summary as rust/src/main.rs):
// mp3enc-cpp [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3

#include <algorithm>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <limits>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

#include "mp3enc/mp3enc.hpp"

namespace {

constexpr std::string_view USAGE =
    "usage: mp3enc-cpp [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3";

/// Rust `str::parse::<u32>`: optional '+', decimal digits, no overflow.
std::optional<std::uint32_t> parse_u32(std::string_view s) {
    if (!s.empty() && s.front() == '+') s.remove_prefix(1);
    if (s.empty()) return std::nullopt;
    std::uint64_t v = 0;
    for (const char c : s) {
        if (c < '0' || c > '9') return std::nullopt;
        v = v * 10 + static_cast<std::uint64_t>(c - '0');
        if (v > std::numeric_limits<std::uint32_t>::max()) return std::nullopt;
    }
    return static_cast<std::uint32_t>(v);
}

/// Rust `str::parse::<f64>` (decimal / exponent / inf / nan; no whitespace, no hex).
std::optional<double> parse_f64(std::string_view s) {
    if (s.empty()) return std::nullopt;
    for (const char c : s)
        if (c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\f' || c == '\v' || c == 'x' || c == 'X' || c == '(')
            return std::nullopt;
    const std::string str(s);
    char* end = nullptr;
    errno = 0;
    const double v = std::strtod(str.c_str(), &end);
    if (end != str.c_str() + str.size()) return std::nullopt;
    return v;
}

struct Args {
    mp3enc::Config cfg;
    bool quiet = false;
    std::string input;
    std::string output;
};

struct UsageError : std::runtime_error {
    using std::runtime_error::runtime_error;
};

Args parse_args(int argc, char** argv) {
    Args a;
    std::vector<std::string> files;
    for (int i = 1; i < argc; ++i) {
        const std::string arg = argv[i];
        const auto value = [&](const std::string& name) -> std::string {
            if (i + 1 >= argc) throw UsageError{name + " needs a value"};
            return argv[++i];
        };
        if (arg == "-b") {
            const std::string v = value("-b");
            const auto x = parse_u32(v);
            if (!x) throw UsageError{"bad bitrate '" + v + "'"};
            a.cfg.rate = mp3enc::Cbr{*x};
        } else if (arg == "-V") {
            const std::string v = value("-V");
            const auto x = parse_u32(v);
            if (!x) throw UsageError{"bad VBR quality '" + v + "'"};
            a.cfg.rate = mp3enc::Vbr{*x};
        } else if (arg == "-m") {
            const std::string m = value("-m");
            if (m == "j") a.cfg.channel_mode = mp3enc::ChannelMode::Joint;
            else if (m == "s") a.cfg.channel_mode = mp3enc::ChannelMode::Stereo;
            else if (m == "m") a.cfg.channel_mode = mp3enc::ChannelMode::Mono;
            else throw UsageError{"bad mode '" + m + "' (j, s or m)"};
        } else if (arg == "--lowpass") {
            const std::string v = value("--lowpass");
            const auto x = parse_f64(v);
            if (!x) throw UsageError{"bad lowpass '" + v + "'"};
            a.cfg.lowpass = x;
        } else if (arg == "--resample") {
            const std::string v = value("--resample");
            const auto x = parse_u32(v);
            if (!x) throw UsageError{"bad sample rate '" + v + "'"};
            a.cfg.out_rate = x;
        } else if (arg == "--no-tag") {
            a.cfg.write_tag = false;
        } else if (arg == "-q") {
            a.quiet = true;
        } else if (arg == "-h" || arg == "--help") {
            throw UsageError{std::string(USAGE)};
        } else if (arg.starts_with('-') && arg.size() > 1) {
            throw UsageError{"unknown option '" + arg + "'\n" + std::string(USAGE)};
        } else {
            files.push_back(arg);
        }
    }
    if (files.size() != 2) throw UsageError{std::string(USAGE)};
    a.input = files[0];
    a.output = files[1];
    return a;
}

void write_file(const std::string& path, const std::vector<std::uint8_t>& bytes) {
    const auto fail = [&](int err) {
        return mp3enc::Error("cannot write " + path + ": " + std::strerror(err) + " (os error " + std::to_string(err) + ")");
    };
    errno = 0;
    const std::unique_ptr<std::FILE, int (*)(std::FILE*)> f(std::fopen(path.c_str(), "wb"), &std::fclose);
    if (!f) throw fail(errno);
    if (std::fwrite(bytes.data(), 1, bytes.size(), f.get()) != bytes.size() || std::fflush(f.get()) != 0) throw fail(errno);
}

void run(int argc, char** argv) {
    const Args args = parse_args(argc, argv);
    const auto start = std::chrono::steady_clock::now();
    const mp3enc::Audio audio = mp3enc::read_wav_file(args.input);
    const mp3enc::Encoded enc = mp3enc::encode(audio, args.cfg);
    write_file(args.output, enc.bytes);
    if (!args.quiet) {
        const double secs = static_cast<double>(audio.size()) / static_cast<double>(audio.sample_rate);
        const double elapsed = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
        std::printf("%zu frames, %.1f kbps avg, %.2f s, %.1fx realtime\n", enc.frames,
                    static_cast<double>(enc.bytes.size()) * 8.0 / std::fmax(secs, 1e-9) / 1000.0, secs,
                    secs / std::fmax(elapsed, 1e-9));
    }
}

}  // namespace

int main(int argc, char** argv) {
    try {
        run(argc, argv);
        return EXIT_SUCCESS;
    } catch (const UsageError& e) {
        std::fprintf(stderr, "mp3enc-cpp: %s\n", e.what());
    } catch (const std::logic_error& e) {
        // Broken internal invariant (a panic in the Rust encoder, which exits with 101).
        std::fprintf(stderr, "mp3enc-cpp: internal error: %s\n", e.what());
        return 101;
    } catch (const std::exception& e) {
        std::fprintf(stderr, "mp3enc-cpp: %s\n", e.what());
    }
    return EXIT_FAILURE;
}
