//! Command-line front end: `mp3enc-rust [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3`

use mp3enc::encoder::{self, ChannelMode, Config, RateMode};
use mp3enc::wav;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "usage: mp3enc-rust [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3";

struct Args {
    cfg: Config,
    quiet: bool,
    input: String,
    output: String,
}

fn parse_args() -> Result<Args, String> {
    let mut cfg = Config::default();
    let mut quiet = false;
    let mut files = Vec::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "-b" => {
                let v = value("-b")?;
                cfg.rate = RateMode::Cbr(v.parse().map_err(|_| format!("bad bitrate '{v}'"))?);
            }
            "-V" => {
                let v = value("-V")?;
                cfg.rate = RateMode::Vbr(v.parse().map_err(|_| format!("bad VBR quality '{v}'"))?);
            }
            "-m" => {
                cfg.channel_mode = match value("-m")?.as_str() {
                    "j" => ChannelMode::Joint,
                    "s" => ChannelMode::Stereo,
                    "m" => ChannelMode::Mono,
                    m => return Err(format!("bad mode '{m}' (j, s or m)")),
                }
            }
            "--lowpass" => {
                let v = value("--lowpass")?;
                cfg.lowpass = Some(v.parse().map_err(|_| format!("bad lowpass '{v}'"))?);
            }
            "--resample" => {
                let v = value("--resample")?;
                cfg.out_rate = Some(v.parse().map_err(|_| format!("bad sample rate '{v}'"))?);
            }
            "--no-tag" => cfg.write_tag = false,
            "-q" => quiet = true,
            "-h" | "--help" => return Err(USAGE.into()),
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option '{s}'\n{USAGE}")),
            _ => files.push(a),
        }
    }
    let [input, output]: [String; 2] = files.try_into().map_err(|_| USAGE.to_string())?;
    Ok(Args { cfg, quiet, input, output })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let start = Instant::now();
    let audio = wav::read_file(&args.input)?;
    let enc = encoder::encode(&audio, &args.cfg)?;
    std::fs::write(&args.output, &enc.bytes).map_err(|e| format!("cannot write {}: {e}", args.output))?;
    if !args.quiet {
        let secs = audio.len() as f64 / audio.sample_rate as f64;
        let elapsed = start.elapsed().as_secs_f64();
        println!(
            "{} frames, {:.1} kbps avg, {:.2} s, {:.1}x realtime",
            enc.frames,
            enc.bytes.len() as f64 * 8.0 / secs.max(1e-9) / 1000.0,
            secs,
            secs / elapsed.max(1e-9)
        );
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("mp3enc-rust: {e}");
            ExitCode::FAILURE
        }
    }
}
