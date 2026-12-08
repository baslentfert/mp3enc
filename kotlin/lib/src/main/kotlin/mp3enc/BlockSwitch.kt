package mp3enc

/** Attack detection and block-type decision (DESIGN §3). */
public object BlockSwitch {
    /** *(tune)* minimum high-passed segment energy (int16 units²) for an attack. */
    public const val ATTACK_FLOOR: Double = 192.0 * 40.0 * 40.0

    /**
     * `attack[g]` for granules 0..n, OR-ed over channels. PCM is in int16 units.
     * Segment s covers PCM `[192s − 608, 192s − 416)`; granule g checks s = 3g..3g+3
     * (four segments, overlapping the next granule's region by one).
     */
    public fun detectAttacks(channels: Array<DoubleArray>, n: Int): BooleanArray {
        val nseg = 3 * n + 4
        val attack = BooleanArray(n)
        val ratio = Tuning.current.attackRatio
        for (x in channels) {
            val len = x.size.toLong()
            fun at(i: Long): Double = if (i >= 0 && i < len) x[i.toInt()] else 0.0
            // e[s + 2] = energy of segment s (segments −2, −1 are silent).
            val e = DoubleArray(nseg + 2)
            for (s in 0 until nseg) {
                val start = 192L * s - 608
                if (start >= len + 2) break
                var sum = 0.0
                var i = maxOf(start, 0L)
                val end = minOf(start + 192, len + 2)
                while (i < end) {
                    val h = at(i) - 2.0 * at(i - 1) + at(i - 2)
                    sum += h * h
                    i++
                }
                e[s + 2] = sum
            }
            for (g in 0 until n) {
                for (k in 0 until 4) {
                    val s = 3 * g + k + 2
                    val ek = e[s]
                    if (ek > ATTACK_FLOOR && ek > ratio * fmax(e[s - 1], e[s - 2])) attack[g] = true
                }
            }
        }
        return attack
    }

    /** Block types for granules 0..n from attack flags (needs `attack.size ≥ n + 1`). */
    public fun blockTypes(attack: BooleanArray, n: Int): IntArray {
        val types = IntArray(n)
        var prev = 0
        for (g in 0 until n) {
            val next = g + 1 < attack.size && attack[g + 1]
            val t = if (attack[g]) 2
            else if (next) (if (prev == 2) 2 else 1)
            else if (prev == 2) 3
            else 0
            types[g] = t
            prev = t
        }
        return types
    }
}
