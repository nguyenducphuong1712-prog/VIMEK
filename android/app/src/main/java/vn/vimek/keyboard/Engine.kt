package vn.vimek.keyboard

/**
 * The VIMEK typing engine (Rust, through JNI): Telex or VNI, with typo repair for touch
 * screens that weighs each word with the one before it (syllable tables, no AI). Each call says
 * what to do to the text before the cursor.
 */
class Engine(method: Int) {
    /** Delete [backspaces] characters before the cursor, insert [text], then type the key if [pass]. */
    data class Out(val backspaces: Int, val pass: Boolean, val text: String)

    private var handle: Long = nativeNew(method)

    fun key(c: Char): Out = parse(nativeKey(handle, c.code))

    fun backspace(): Out = parse(nativeBackspace(handle))

    /**
     * The word ends without changing (cursor moved, field changed); [before] is the text now
     * before the cursor (the last few dozen characters are enough), read as context.
     */
    fun reset(before: String) = nativeReset(handle, before)

    fun setRepair(on: Boolean) = nativeSetRepair(handle, on)

    /** The user's own words: never changed by typo repair. */
    fun setUserWords(words: Collection<String>) = nativeSetUserWords(handle, words.joinToString("\n"))

    /** Words learned since the last call (put back with ⌫, chosen as typed from the strip). */
    fun takeLearned(): List<String> = nativeTakeLearned(handle).split('\n').filter { it.isNotEmpty() }

    /** What the word just changed could be instead, the one on screen first; empty for none. */
    fun suggestions(): List<String> =
        nativeSuggestions(handle).split('\n').filter { it.isNotEmpty() }

    /** Puts choice [index] of [suggestions] in place of the word just changed. */
    fun choose(index: Int): Out = parse(nativeChoose(handle, index))

    fun setRepairPlain(on: Boolean) = nativeSetPlain(handle, on)

    /** Keys above and below count as neighbours, and two slips in one word are tried. */
    fun setRepairWide(on: Boolean) = nativeSetWide(handle, on)

    fun setVietnamese(on: Boolean) = nativeSetVietnamese(handle, on)

    fun setMethod(method: Int) = nativeSetMethod(handle, method)

    fun close() {
        if (handle != 0L) {
            nativeFree(handle)
            handle = 0L
        }
    }

    companion object {
        const val TELEX = 0
        const val VNI = 1

        init {
            System.loadLibrary("vimek_android")
        }

        private fun parse(s: String?): Out {
            if (s == null) return Out(0, true, "")
            val a = s.indexOf(',')
            val b = s.indexOf(',', a + 1)
            if (a < 0 || b < 0) return Out(0, true, "")
            return Out(s.substring(0, a).toIntOrNull() ?: 0, s.substring(a + 1, b) == "1", s.substring(b + 1))
        }

        /**
         * Reads the tables for typo repair: syllable counts (`syllables.json`) and, when given,
         * the pair table (`collocations.bin` with the `config.json` numbering its syllables).
         * [english]: common English words, one per line, never taken for slips lightly.
         * Returns the syllables read, 0 on failure.
         */
        fun loadTables(syllables: ByteArray, vocab: ByteArray?, pairs: ByteArray?, english: ByteArray?): Int =
            nativeLoadTables(syllables, vocab, pairs, english)

        @JvmStatic private external fun nativeNew(method: Int): Long
        @JvmStatic private external fun nativeFree(handle: Long)
        @JvmStatic private external fun nativeSetMethod(handle: Long, method: Int)
        @JvmStatic private external fun nativeKey(handle: Long, code: Int): String?
        @JvmStatic private external fun nativeBackspace(handle: Long): String?
        @JvmStatic private external fun nativeReset(handle: Long, before: String)
        @JvmStatic private external fun nativeSetRepair(handle: Long, on: Boolean)
        @JvmStatic private external fun nativeSetUserWords(handle: Long, words: String)
        @JvmStatic private external fun nativeTakeLearned(handle: Long): String
        @JvmStatic private external fun nativeSuggestions(handle: Long): String
        @JvmStatic private external fun nativeChoose(handle: Long, index: Int): String?
        @JvmStatic private external fun nativeSetPlain(handle: Long, on: Boolean)
        @JvmStatic private external fun nativeSetWide(handle: Long, on: Boolean)
        @JvmStatic private external fun nativeSetVietnamese(handle: Long, on: Boolean)
        @JvmStatic private external fun nativeLoadTables(syllables: ByteArray, vocab: ByteArray?, pairs: ByteArray?, english: ByteArray?): Int
    }
}
