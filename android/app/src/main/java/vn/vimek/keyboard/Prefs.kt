package vn.vimek.keyboard

import android.content.Context

/** The keyboard's settings, kept in the app's own preferences. */
class Prefs(context: Context) {
    private val p = context.getSharedPreferences("vimek", Context.MODE_PRIVATE)

    /**
     * The user's own words (lowercase): never changed by typo repair. A word is added when the user
     * puts it back with ⌫ right after a repair, or picks it as typed from the strip.
     */
    val userWords: Set<String>
        get() = p.getStringSet(USER_WORDS, emptySet())?.toSet() ?: emptySet()

    fun addUserWords(words: Collection<String>) {
        if (words.isEmpty()) return
        p.edit().putStringSet(USER_WORDS, userWords + words).apply()
    }

    fun clearUserWords() = p.edit().remove(USER_WORDS).apply()

    /** Typing method: [Engine.TELEX] or [Engine.VNI]. */
    var method: Int
        get() = if (p.getInt(METHOD, Engine.TELEX) == Engine.VNI) Engine.VNI else Engine.TELEX
        set(v) = p.edit().putInt(METHOD, v).apply()

    /** Fix keys pressed by mistake (neighbouring key, swapped, extra or missing key). */
    var repair: Boolean
        get() = p.getBoolean(REPAIR, true)
        set(v) = p.edit().putBoolean(REPAIR, v).apply()

    /** ... words typed without any mark too (`nma` → `nam`). */
    var repairPlain: Boolean
        get() = p.getBoolean(REPAIR_PLAIN, true)
        set(v) = p.edit().putBoolean(REPAIR_PLAIN, v).apply()

    /** Keys above and below count as neighbours; two slips in one word (`rokfi` → `rồi`). */
    var repairWide: Boolean
        get() = p.getBoolean(REPAIR_WIDE, true)
        set(v) = p.edit().putBoolean(REPAIR_WIDE, v).apply()

    /** Key height, percent of normal (70–150). */
    var heightPercent: Int
        get() = p.getInt(HEIGHT, 100).coerceIn(MIN_PERCENT, MAX_PERCENT)
        set(v) = p.edit().putInt(HEIGHT, v.coerceIn(MIN_PERCENT, MAX_PERCENT)).apply()

    /** Letter size on the keys, percent of normal (70–150). */
    var fontPercent: Int
        get() = p.getInt(FONT, 100).coerceIn(MIN_PERCENT, MAX_PERCENT)
        set(v) = p.edit().putInt(FONT, v.coerceIn(MIN_PERCENT, MAX_PERCENT)).apply()

    /** Split the keyboard in two halves on wide screens (tablets, phones on their side). */
    var split: Boolean
        get() = p.getBoolean(SPLIT, true)
        set(v) = p.edit().putBoolean(SPLIT, v).apply()

    /** Space between the two halves, percent of the keyboard width (5–50). */
    var splitGapPercent: Int
        get() = p.getInt(SPLIT_GAP, 20).coerceIn(MIN_GAP, MAX_GAP)
        set(v) = p.edit().putInt(SPLIT_GAP, v.coerceIn(MIN_GAP, MAX_GAP)).apply()

    /** Space (dp) between the bottom row and the system bar below the keyboard (0–80). */
    var bottomDp: Int
        get() = p.getInt(BOTTOM, 10).coerceIn(0, MAX_BOTTOM_DP)
        set(v) = p.edit().putInt(BOTTOM, v.coerceIn(0, MAX_BOTTOM_DP)).apply()

    /** The row of digits above the letters. */
    var numberRow: Boolean
        get() = p.getBoolean(NUMBER_ROW, true)
        set(v) = p.edit().putBoolean(NUMBER_ROW, v).apply()

    /** The strip above the keys offering other words after a repair. */
    var suggestionStrip: Boolean
        get() = p.getBoolean(STRIP, true)
        set(v) = p.edit().putBoolean(STRIP, v).apply()

    /** Hold Space and slide left or right to switch Vietnamese/English. */
    var spaceSwipe: Boolean
        get() = p.getBoolean(SPACE_SWIPE, true)
        set(v) = p.edit().putBoolean(SPACE_SWIPE, v).apply()

    companion object {
        const val MIN_PERCENT = 70
        const val MAX_PERCENT = 150
        const val MAX_BOTTOM_DP = 80
        const val MIN_GAP = 5
        const val MAX_GAP = 50
        /** Screens at least this wide (dp) count as wide. */
        const val WIDE_DP = 600
        private const val METHOD = "method"
        private const val USER_WORDS = "user_words"
        private const val REPAIR = "repair"
        private const val REPAIR_PLAIN = "repair_plain"
        private const val REPAIR_WIDE = "repair_wide"
        private const val HEIGHT = "height_percent"
        private const val FONT = "font_percent"
        private const val SPLIT = "split"
        private const val SPLIT_GAP = "split_gap_percent"
        private const val SPACE_SWIPE = "space_swipe"
        private const val BOTTOM = "bottom_dp"
        private const val NUMBER_ROW = "number_row"
        private const val STRIP = "suggestion_strip"
    }
}
