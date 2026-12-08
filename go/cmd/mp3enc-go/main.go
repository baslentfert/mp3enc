// Command mp3enc-go: mp3enc-go [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3
package main

import (
	"errors"
	"fmt"
	"os"
	"strconv"
	"strings"
	"time"

	"mp3encoder/go/mp3"
)

const usage = "usage: mp3enc-go [-b kbps | -V n] [-m j|s|m] [--lowpass Hz] [--resample Hz] [--no-tag] [-q] in.wav out.mp3"

type args struct {
	cfg           mp3.Config
	quiet         bool
	input, output string
}

// parseU32 / parseF64 accept what Rust's str::parse accepts for u32 / f64.
func parseU32(s string) (uint32, bool) {
	if s == "" || strings.HasPrefix(s, "-") || strings.Contains(s, "_") {
		return 0, false
	}
	v, err := strconv.ParseUint(strings.TrimPrefix(s, "+"), 10, 32)
	return uint32(v), err == nil
}

func parseF64(s string) (float64, bool) {
	if strings.ContainsAny(s, "_xXpP") {
		return 0, false
	}
	v, err := strconv.ParseFloat(s, 64)
	if err != nil {
		var ne *strconv.NumError
		if errors.As(err, &ne) && ne.Err == strconv.ErrRange {
			return v, true // Rust saturates to ±inf / 0
		}
		return 0, false
	}
	return v, true
}

func parseArgs() (*args, error) {
	a := &args{cfg: mp3.DefaultConfig()}
	var files []string
	argv := os.Args[1:]
	for i := 0; i < len(argv); i++ {
		arg := argv[i]
		value := func(name string) (string, error) {
			if i+1 >= len(argv) {
				return "", fmt.Errorf("%s needs a value", name)
			}
			i++
			return argv[i], nil
		}
		switch {
		case arg == "-b":
			v, err := value("-b")
			if err != nil {
				return nil, err
			}
			k, ok := parseU32(v)
			if !ok {
				return nil, fmt.Errorf("bad bitrate '%s'", v)
			}
			a.cfg.Rate = mp3.CBR(k)
		case arg == "-V":
			v, err := value("-V")
			if err != nil {
				return nil, err
			}
			q, ok := parseU32(v)
			if !ok {
				return nil, fmt.Errorf("bad VBR quality '%s'", v)
			}
			a.cfg.Rate = mp3.VBR(q)
		case arg == "-m":
			v, err := value("-m")
			if err != nil {
				return nil, err
			}
			switch v {
			case "j":
				a.cfg.ChannelMode = mp3.Joint
			case "s":
				a.cfg.ChannelMode = mp3.Stereo
			case "m":
				a.cfg.ChannelMode = mp3.Mono
			default:
				return nil, fmt.Errorf("bad mode '%s' (j, s or m)", v)
			}
		case arg == "--lowpass":
			v, err := value("--lowpass")
			if err != nil {
				return nil, err
			}
			f, ok := parseF64(v)
			if !ok {
				return nil, fmt.Errorf("bad lowpass '%s'", v)
			}
			a.cfg.Lowpass = &f
		case arg == "--resample":
			v, err := value("--resample")
			if err != nil {
				return nil, err
			}
			r, ok := parseU32(v)
			if !ok {
				return nil, fmt.Errorf("bad sample rate '%s'", v)
			}
			a.cfg.OutRate = &r
		case arg == "--no-tag":
			a.cfg.WriteTag = false
		case arg == "-q":
			a.quiet = true
		case arg == "-h" || arg == "--help":
			return nil, errors.New(usage)
		case strings.HasPrefix(arg, "-") && len(arg) > 1:
			return nil, fmt.Errorf("unknown option '%s'\n%s", arg, usage)
		default:
			files = append(files, arg)
		}
	}
	if len(files) != 2 {
		return nil, errors.New(usage)
	}
	a.input, a.output = files[0], files[1]
	return a, nil
}

func run() error {
	a, err := parseArgs()
	if err != nil {
		return err
	}
	start := time.Now()
	audio, err := mp3.ReadWav(a.input)
	if err != nil {
		return err
	}
	enc, err := mp3.Encode(audio, a.cfg)
	if err != nil {
		return err
	}
	if err := os.WriteFile(a.output, enc.Bytes, 0o644); err != nil {
		return fmt.Errorf("cannot write %s: %s", a.output, mp3.IOErrorString(err))
	}
	if !a.quiet {
		secs := float64(audio.Len()) / float64(audio.SampleRate)
		elapsed := time.Since(start).Seconds()
		fmt.Printf("%d frames, %.1f kbps avg, %.2f s, %.1fx realtime\n",
			enc.Frames, float64(len(enc.Bytes))*8.0/max(secs, 1e-9)/1000.0, secs, secs/max(elapsed, 1e-9))
	}
	return nil
}

func main() {
	if err := run(); err != nil {
		fmt.Fprintf(os.Stderr, "mp3enc-go: %s\n", err)
		os.Exit(1)
	}
}
