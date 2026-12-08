package mp3

// Attack detection and block-type decision (DESIGN §3).

// Minimum high-passed segment energy (int16 units²) for an attack.
const attackFloor = 192.0 * 40.0 * 40.0

// detectAttacks returns attack[g] for granules 0..n, OR-ed over channels. PCM is in int16
// units. Segment s covers PCM [192s − 608, 192s − 416); granule g checks s = 3g..3g+3
// (four segments, overlapping the next granule's region by one).
func detectAttacks(channels [][]float64, n int) []bool {
	nseg := 3*n + 4
	attack := make([]bool, n)
	ratio := GetTuning().AttackRatio
	for _, x := range channels {
		ln := len(x)
		at := func(i int) float64 {
			if i >= 0 && i < ln {
				return x[i]
			}
			return 0.0
		}
		// e[s + 2] = energy of segment s (segments −2, −1 are silent).
		e := make([]float64, nseg+2)
		for s := 0; s < nseg; s++ {
			start := 192*s - 608
			if start >= ln+2 {
				break
			}
			sum := 0.0
			for i := max(start, 0); i < min(start+192, ln+2); i++ {
				h := (at(i) - float64(2.0*at(i-1))) + at(i-2)
				sum += float64(h * h)
			}
			e[s+2] = sum
		}
		for g := range attack {
			for k := 0; k < 4; k++ {
				s := 3*g + k + 2
				ek := e[s]
				if ek > attackFloor && ek > float64(ratio*maxF(e[s-1], e[s-2])) {
					attack[g] = true
				}
			}
		}
	}
	return attack
}

// blockTypes returns the block types for granules 0..n from attack flags.
func blockTypes(attack []bool, n int) []uint8 {
	types := make([]uint8, 0, n)
	prev := uint8(0)
	for g := 0; g < n; g++ {
		next := g+1 < len(attack) && attack[g+1]
		var t uint8
		switch {
		case attack[g]:
			t = 2
		case next:
			if prev == 2 {
				t = 2
			} else {
				t = 1
			}
		case prev == 2:
			t = 3
		default:
			t = 0
		}
		types = append(types, t)
		prev = t
	}
	return types
}
