// Command-line front end:
// mp3enc-cs [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3

using System.Diagnostics;
using System.Globalization;
using Mp3Encoder;

const string Usage = "usage: mp3enc-cs [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3";

try
{
    Run(args);
    return 0;
}
catch (EncoderException e)
{
    Console.Error.WriteLine($"mp3enc-cs: {e.Message}");
    return 1;
}
catch (Exception e)
{
    // Rust panics (e.g. a bad MP3_TUNE) exit with 101.
    Console.Error.WriteLine($"mp3enc-cs: internal error: {e.Message}");
    return 101;
}

static (Config Cfg, bool Quiet, string Input, string Output) ParseArgs(string[] argv)
{
    var cfg = new Config();
    bool quiet = false;
    var files = new List<string>();
    for (int i = 0; i < argv.Length; i++)
    {
        string a = argv[i];
        string Value(string name) => i + 1 < argv.Length ? argv[++i] : throw new EncoderException($"{name} needs a value");
        switch (a)
        {
            case "-b":
                {
                    string v = Value("-b");
                    if (!RustMath.ParseU32(v, out uint kbps)) throw new EncoderException($"bad bitrate '{v}'");
                    cfg = cfg with { Rate = RateMode.Cbr((int)Math.Min(kbps, int.MaxValue)) };
                    break;
                }
            case "-V":
                {
                    string v = Value("-V");
                    if (!RustMath.ParseU32(v, out uint q)) throw new EncoderException($"bad VBR quality '{v}'");
                    cfg = cfg with { Rate = RateMode.Vbr((int)Math.Min(q, int.MaxValue)) };
                    break;
                }
            case "-m":
                {
                    string m = Value("-m");
                    cfg = cfg with
                    {
                        ChannelMode = m switch
                        {
                            "j" => ChannelMode.Joint,
                            "s" => ChannelMode.Stereo,
                            "m" => ChannelMode.Mono,
                            _ => throw new EncoderException($"bad mode '{m}' (j, s or m)"),
                        },
                    };
                    break;
                }
            case "--lowpass":
                {
                    string v = Value("--lowpass");
                    if (!RustMath.ParseF64(v, out double lp)) throw new EncoderException($"bad lowpass '{v}'");
                    cfg = cfg with { Lowpass = lp };
                    break;
                }
            case "--resample":
                {
                    string v = Value("--resample");
                    if (!RustMath.ParseU32(v, out uint r)) throw new EncoderException($"bad sample rate '{v}'");
                    cfg = cfg with { OutRate = (int)Math.Min(r, int.MaxValue) };
                    break;
                }
            case "--no-tag":
                cfg = cfg with { WriteTag = false };
                break;
            case "-q":
                quiet = true;
                break;
            case "-h":
            case "--help":
                throw new EncoderException(Usage);
            default:
                if (a.StartsWith('-') && a.Length > 1) throw new EncoderException($"unknown option '{a}'\n{Usage}");
                files.Add(a);
                break;
        }
    }
    if (files.Count != 2) throw new EncoderException(Usage);
    return (cfg, quiet, files[0], files[1]);
}

static void Run(string[] argv)
{
    var (cfg, quiet, input, output) = ParseArgs(argv);
    var sw = Stopwatch.StartNew();
    var audio = Wav.ReadFile(input);
    var enc = Encoder.Encode(audio, cfg);
    try
    {
        File.WriteAllBytes(output, enc.Bytes);
    }
    catch (Exception e) when (e is IOException or UnauthorizedAccessException)
    {
        throw new EncoderException($"cannot write {output}: {EncoderException.OsError(e, output)}");
    }
    if (!quiet)
    {
        double secs = (double)audio.Length / audio.SampleRate;
        double elapsed = sw.Elapsed.TotalSeconds;
        var ci = CultureInfo.InvariantCulture;
        Console.WriteLine(string.Format(ci, "{0} frames, {1:F1} kbps avg, {2:F2} s, {3:F1}x realtime",
            enc.Frames,
            enc.Bytes.Length * 8.0 / RustMath.FMax(secs, 1e-9) / 1000.0,
            secs,
            secs / RustMath.FMax(elapsed, 1e-9)));
    }
}
