package mp3enc

/**
 * Bit-reservoir stream writer (DESIGN §8): each frame's main data first fills the free bytes left
 * in earlier frames' main-data slots. Bytes stay in the writer until [take] hands them out;
 * offsets are absolute (counted from the start of the stream).
 */
public class StreamWriter(prefix: Int, private val max: Int = RESV_MAX) {
    /** Bytes not yet taken, starting at stream offset `base`. */
    private var buf = ByteArray(maxOf(prefix, 4096))
    private var base = 0L
    private var len = prefix

    /** Free main-data byte positions (absolute), oldest first (ring buffer). */
    private var free = LongArray(4096)
    private var freeHead = 0
    private var freeLen = 0

    /** Start offset of every audio frame in the stream. */
    private var offsets = LongArray(1024)
    private var frameCount = 0

    /** Audio frames written so far. */
    public val frames: Int get() = frameCount

    /** Start offset of audio frame `i` (from the start of the stream). */
    public fun frameOffset(i: Int): Long {
        if (i < 0 || i >= frameCount) throw IndexOutOfBoundsException("frame $i of $frameCount")
        return offsets[i]
    }

    /** Start offset of every audio frame (copy). */
    public val frameOffsets: List<Long> get() = offsets.copyOf(frameCount).asList()

    /** Reservoir bytes available to the next frame (= its main_data_begin). */
    public fun available(): Int = freeLen

    /** Stream length written so far, taken bytes included. */
    public fun size(): Long = base + len

    /** The bytes written and not yet taken (the whole stream if [take] was never called). */
    public fun bytes(): ByteArray = buf.copyOf(len)

    /** Overwrites not-yet-taken bytes at absolute offset `pos`. */
    internal fun overwrite(pos: Long, b: ByteArray) {
        System.arraycopy(b, 0, buf, (pos - base).toInt(), b.size)
    }

    private fun ensure(n: Int) {
        if (n > buf.size) buf = buf.copyOf(maxOf(n, buf.size * 2))
    }

    private fun pushFree(p: Long) {
        if (freeLen == free.size) {
            val nf = LongArray(free.size * 2)
            for (i in 0 until freeLen) nf[i] = free[(freeHead + i) % free.size]
            free = nf
            freeHead = 0
        }
        free[(freeHead + freeLen) % free.size] = p
        freeLen++
    }

    private fun popFree(): Long {
        val p = free[freeHead]
        freeHead = (freeHead + 1) % free.size
        freeLen--
        return p
    }

    /** Append a frame: `head` = header + side info, then a main-data slot of `slot` bytes. */
    public fun pushFrame(head: ByteArray, main: ByteArray, slot: Int) {
        check(main.size <= freeLen + slot) { "main data ${main.size} exceeds reservoir $freeLen + slot $slot" }
        if (frameCount == offsets.size) offsets = offsets.copyOf(offsets.size * 2)
        offsets[frameCount++] = base + len
        ensure(len + head.size + slot)
        System.arraycopy(head, 0, buf, len, head.size)
        len += head.size
        val slotStart = len
        buf.fill(0, slotStart, slotStart + slot)
        len += slot

        val inResv = minOf(main.size, freeLen)
        for (k in 0 until inResv) buf[(popFree() - base).toInt()] = main[k]
        val rest = main.size - inResv
        System.arraycopy(main, inResv, buf, slotStart, rest)
        for (p in slotStart + rest until slotStart + slot) pushFree(base + p)
        while (freeLen > max) popFree() // stays zero (ancillary data)
    }

    /**
     * Removes and returns the bytes that are final: everything before the oldest reservoir byte a
     * later frame may still fill (`all`: everything, at the end of the stream).
     */
    public fun take(all: Boolean): ByteArray {
        val end = if (all || freeLen == 0) len else (free[freeHead] - base).toInt()
        val done = buf.copyOf(end)
        System.arraycopy(buf, end, buf, 0, len - end)
        len -= end
        base += end
        if (all) freeLen = 0
        return done
    }

    public companion object {
        /** Maximum main_data_begin (9 bits, MPEG-1). */
        public const val RESV_MAX: Int = 511

        /** Maximum main_data_begin in MPEG-2 LSF (8 bits). */
        public const val RESV_MAX_LSF: Int = 255
    }
}
