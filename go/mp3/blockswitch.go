package mp3

// Attack detection and block-type decision (DESIGN §3).

// Minimum high-passed segment energy (int16 units²) for an attack.
const attackFloor = 192.0 * 40.0 * 40.0

// segmentEnergy is the energy of the high-passed signal in segment s, which covers PCM
// [192s − 608, 192s − 416). at(i) is sample i (0 outside the signal) and ln the signal length,
// or the number of samples so far when segment s lies entirely inside them.
func segmentEnergy(s, ln int, at func(int) float64) float64 {
	start := 192*s - 608
	if start >= ln+2 {
		return 0.0
	}
	sum := 0.0
	for i := max(start, 0); i < min(start+192, ln+2); i++ {
		h := (at(i) - float64(2.0*at(i-1))) + at(i-2)
		sum += float64(h * h)
	}
	return sum
}

// isAttack reports an attack in granule g of one channel: segments s = 3g..3g+3 (four
// segments, overlapping the next granule's region by one); e(s) is 0 for s < 0.
func isAttack(g int, ratio float64, e func(int) float64) bool {
	for k := 0; k < 4; k++ {
		s := 3*g + k
		ek := e(s)
		if ek > attackFloor && ek > float64(ratio*maxF(e(s-1), e(s-2))) {
			return true
		}
	}
	return false
}

// nextBlockType returns a granule's block type from the previous one and the attack flags
// of this granule and the next.
func nextBlockType(prev uint8, attack, attackNext bool) uint8 {
	switch {
	case attack:
		return 2
	case attackNext:
		if prev == 2 {
			return 2
		}
		return 1
	case prev == 2:
		return 3
	}
	return 0
}

// blockTypes returns the block types for granules 0..n from attack flags.
func blockTypes(attack []bool, n int) []uint8 {
	types := make([]uint8, 0, n)
	prev := uint8(0)
	for g := 0; g < n; g++ {
		t := nextBlockType(prev, attack[g], g+1 < len(attack) && attack[g+1])
		types = append(types, t)
		prev = t
	}
	return types
}
