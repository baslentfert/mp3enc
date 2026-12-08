package mp3enc

/**
 * Bit-reservoir stream writer (DESIGN §8): the whole stream is kept in memory and each
 * frame's main data first fills the free bytes left in earlier frames' main-data slots.
 */
public class StreamWriter(prefix: Int, private val max: Int = RESV_MAX) {
    private var buf = ByteArray(maxOf(prefix, 4096))
    private var size = prefix

    /** Free main-data byte positions in the output, oldest first (ring buffer). */
    private var free = IntArray(4096)
    private var freeHead = 0
    private var freeLen = 0

    /** Start offset of every audio frame in the output. */
    public val frameOffsets: ArrayList<Int> = ArrayList()

    /** Reservoir bytes available to the next frame (= its main_data_begin). */
    public fun available(): Int = freeLen

    public fun size(): Int = size

    /** The stream written so far. */
    public fun bytes(): ByteArray = buf.copyOf(size)

    private fun ensure(n: Int) {
        if (n > buf.size) buf = buf.copyOf(maxOf(n, buf.size * 2))
    }

    private fun pushFree(p: Int) {
        if (freeLen == free.size) {
            val nf = IntArray(free.size * 2)
            for (i in 0 until freeLen) nf[i] = free[(freeHead + i) % free.size]
            free = nf
            freeHead = 0
        }
        free[(freeHead + freeLen) % free.size] = p
        freeLen++
    }

    private fun popFree(): Int {
        val p = free[freeHead]
        freeHead = (freeHead + 1) % free.size
        freeLen--
        return p
    }

    /** Append a frame: `head` = header + side info, then a main-data slot of `slot` bytes. */
    public fun pushFrame(head: ByteArray, main: ByteArray, slot: Int) {
        check(main.size <= freeLen + slot) { "main data ${main.size} exceeds reservoir $freeLen + slot $slot" }
        frameOffsets.add(size)
        ensure(size + head.size + slot)
        System.arraycopy(head, 0, buf, size, head.size)
        size += head.size
        val slotStart = size
        buf.fill(0, slotStart, slotStart + slot)
        size += slot

        val inResv = minOf(main.size, freeLen)
        for (k in 0 until inResv) buf[popFree()] = main[k]
        val rest = main.size - inResv
        System.arraycopy(main, inResv, buf, slotStart, rest)
        for (p in slotStart + rest until slotStart + slot) pushFree(p)
        while (freeLen > max) popFree() // stays zero (ancillary data)
    }

    public companion object {
        /** Maximum main_data_begin (9 bits, MPEG-1). */
        public const val RESV_MAX: Int = 511

        /** Maximum main_data_begin in MPEG-2 LSF (8 bits). */
        public const val RESV_MAX_LSF: Int = 255
    }
}
