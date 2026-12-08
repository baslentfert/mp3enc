package mp3

import "testing"

func BenchmarkEncode(b *testing.B) {
	a, err := ReadWav("../../testdata/music_stereo.wav")
	if err != nil {
		b.Skip(err)
	}
	for i := 0; i < b.N; i++ {
		if _, err := Encode(a, Config{Rate: VBR(2), WriteTag: true}); err != nil {
			b.Fatal(err)
		}
	}
}
