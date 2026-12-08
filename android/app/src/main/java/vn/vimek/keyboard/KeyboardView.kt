package vn.vimek.keyboard

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.Handler
import android.os.Build
import android.os.Looper
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.WindowInsets

/**
 * A plain QWERTY keyboard drawn by hand: letters, a symbols layer, Shift (twice for caps lock),
 * a held letter types the ?123 key at its place, one ?123 character returns to the letters
 * (held ?123: the symbols stay, outlined, until ABC),
 * Backspace that repeats when held, and Space that switches Vietnamese/English when held and slid
 * left or right. Several fingers at once: each key fires when its own finger lifts.
 *
 * Key height and letter size follow the settings; on wide screens the keyboard can split in two
 * halves, one for each thumb, with a gap the user chooses.
 */
class KeyboardView(context: Context) : View(context) {

    interface Listener {
        fun onChar(c: Char)
        fun onBackspace()
        fun onEnter()
        fun onToggleLanguage()
        /** Choice [index] of the strip was tapped (0 is the word already on screen). */
        fun onPick(index: Int)
    }

    var listener: Listener? = null

    /** Shown on the space bar. */
    var vietnamese = true
        set(value) {
            field = value
            invalidate()
        }

    /**
     * The strip above the keys: the word just changed (first, highlighted) and what else it could
     * be. Empty: the strip stays, blank, so the keyboard never jumps.
     */
    var suggestions: List<String> = emptyList()
        set(value) {
            field = value
            invalidate()
        }

    /** Shown on the space bar beside the language: Telex or VNI. */
    private var methodName = "Telex"

    /** Label of the Enter key (Go, Search, Send…), or null for the return arrow. */
    var enterLabel: String? = null
        set(value) {
            field = value
            invalidate()
        }

    private class Key(val label: String, var code: Int, val weight: Float = 1f) {
        val rect = RectF()
        /** Typed when the key is held: the key at the same place on the ?123 layer; 0 for none. */
        var alt = 0
    }

    private companion object {
        const val SHIFT = -1
        const val SYMBOLS = -2
        const val LETTERS = -3
        const val ENTER = -4
        const val DELETE = -5
        const val LANGUAGE = -6
        const val SPACE = 32
        const val REPEAT_START_MS = 400L
        const val REPEAT_EVERY_MS = 50L
        /** How far (dp) a finger holding Space must slide to switch the language. */
        const val SWIPE_DP = 36f
        const val BASE_KEY_DP = 54f
        const val BASE_TEXT_DP = 22f
        const val BASE_SMALL_DP = 14f
        const val STRIP_DP = 30f
        const val BASE_STRIP_DP = 14f
        const val BASE_HINT_DP = 11f
        /** Holding a letter this long types its ?123 character. */
        const val HOLD_MS = 350L
        /** The number row is used less: lower than the letter rows. */
        const val NUMBER_ROW = 0.7f
        const val DOUBLE_TAP_MS = 300L
    }

    private fun row(chars: String) = chars.map { Key(it.toString(), it.code) }

    /**
     * The bottom row: Shift where ?123 used to be (?123 is used more and sits higher, by Z), and
     * 🌐 only when the Space slide is turned off (the system's ⌄ or Back closes the keyboard).
     */
    private fun bottom(first: List<Key>, language: Boolean): List<Key> =
        first + (if (language) listOf(Key("🌐", LANGUAGE)) else emptyList()) + listOf(
            // Comma and full stop wide: the thumb bends to reach them.
            Key(",", ','.code, if (language) 1.5f else 1.75f),
            Key(" ", SPACE, if (language) 3f else 3.5f),
            Key(".", '.'.code, if (language) 1.5f else 1.75f),
            Key("⏎", ENTER, 1.5f),
        )

    /** Without the number row, holding the top letters gives the digits (q → 1 …). */
    private fun lettersRows(language: Boolean): List<List<Key>> = listOfNotNull(
        if (numberRow) row("1234567890") else null,
        row("qwertyuiop"),
        row("asdfghjkl"),
        listOf(Key("?123", SYMBOLS, 1.5f)) + row("zxcvbnm") + listOf(Key("⌫", DELETE, 1.5f)),
        bottom(listOf(Key("⇧", SHIFT, 1.5f)), language),
    )

    /** Without the number row the ?123 layer has four rows too: the `~ | ^ _ = < > [ ]` row goes. */
    private fun symbolsRows(language: Boolean): List<List<Key>> = listOfNotNull(
        row("1234567890"),
        row("@#$%&-+()/"),
        if (numberRow) row("~`|^_=<>[]") else null,
        listOf(Key("ABC", LETTERS, 1.5f)) + row("*\"':;!?") + listOf(Key("⌫", DELETE, 1.5f)),
        bottom(listOf(Key("{", '{'.code, 0.75f), Key("}", '}'.code, 0.75f)), language),
    )

    private var letters: List<List<Key>> = lettersRows(false)
    private var symbols: List<List<Key>> = symbolsRows(false)
    private var layer = letters
    private var shift = 0 // 0 off, 1 next letter, 2 caps lock
    private var lastShiftTap = 0L

    private val density = resources.displayMetrics.density
    private var keyHeight = BASE_KEY_DP * density
    private var split = false
    private var splitWanted = true
    private var splitGapPercent = 20
    private var spaceSwipe = true
    /** Space under the bottom row, from the settings. */
    private var bottomSpace = 10 * density
    private val gap = 4 * density
    /** The strip of suggestions (0 when turned off) and whether the number row is shown. */
    private var stripHeight = STRIP_DP * density
    private var numberRow = true
    /** Where each word of the strip is drawn, to find the one tapped. */
    private val stripRects = ArrayList<RectF>()
    private val radius = 6 * density

    private val background = Paint().apply { color = Color.rgb(0x20, 0x22, 0x26) }
    private val keyPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x3A, 0x3D, 0x44) }
    private val specialPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x2C, 0x2F, 0x35) }
    private val pressedPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x5A, 0x5F, 0x6A) }
    private val accentPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = Color.rgb(0x2E, 0x7D, 0x5B) }
    private val textPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = Color.WHITE
        textAlign = Paint.Align.CENTER
        textSize = 22 * density
    }
    private val smallText = Paint(textPaint).apply { textSize = 14 * density }
    private val stripText = Paint(textPaint).apply { textSize = 17 * density }
    /** The held character, small in the corner of a letter key. */
    private val hintText = Paint(textPaint).apply {
        textSize = BASE_HINT_DP * density
        color = Color.rgb(0xA8, 0xAD, 0xB8)
    }
    /** Fingers holding a key long enough for its held character, and those that already typed it. */
    private val holdTimers = HashMap<Int, Runnable>()
    private val heldDone = HashSet<Int>()
    /** ?123 was held: the symbols stay until ABC is pressed. */
    private var symbolsLocked = false
    private val lockPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.STROKE
        color = Color.rgb(0x4C, 0xC2, 0x8F)
    }

    /** Keys held down, by pointer id. */
    private val down = HashMap<Int, Key>()
    private val mainHandler = Handler(Looper.getMainLooper())
    private var repeating: Runnable? = null
    /** Where the finger on Space went down, and whether it has switched the language. */
    private var spaceDownX = 0f
    private var spaceSwiped = false
    private var spacePointer = -1

    /**
     * Height of the system's own bar drawn over the bottom of the keyboard (the ⌄ that closes it,
     * the keyboard switcher, the gesture line). The keys stay above it.
     */
    private var systemBottom = 0

    override fun onApplyWindowInsets(insets: WindowInsets): WindowInsets {
        val bottom = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            insets.getInsets(WindowInsets.Type.navigationBars() or WindowInsets.Type.tappableElement()).bottom
        } else {
            @Suppress("DEPRECATION")
            insets.systemWindowInsetBottom
        }
        if (bottom != systemBottom) {
            systemBottom = bottom
            requestLayout()
        }
        return super.onApplyWindowInsets(insets)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        requestApplyInsets()
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val height = (rowTop(letters.size) + bottomSpace).toInt() + systemBottom
        setMeasuredDimension(width, height)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        layoutAll(w)
    }

    /** Reads the size, split and Space settings. */
    fun applyPrefs(prefs: Prefs) {
        keyHeight = BASE_KEY_DP * density * prefs.heightPercent / 100f
        val font = prefs.fontPercent / 100f
        textPaint.textSize = BASE_TEXT_DP * density * font
        smallText.textSize = BASE_SMALL_DP * density * font
        stripText.textSize = BASE_STRIP_DP * density * font
        hintText.textSize = BASE_HINT_DP * density * font
        splitWanted = prefs.split
        splitGapPercent = prefs.splitGapPercent
        spaceSwipe = prefs.spaceSwipe
        bottomSpace = prefs.bottomDp * density
        methodName = if (prefs.method == Engine.VNI) "VNI" else "Telex"
        val onSymbols = layer === symbols
        numberRow = prefs.numberRow
        stripHeight = if (prefs.suggestionStrip) STRIP_DP * density else 0f
        letters = lettersRows(!spaceSwipe)
        symbols = symbolsRows(!spaceSwipe)
        layer = if (onSymbols) symbols else letters
        requestLayout()
        if (width > 0) layoutAll(width)
        invalidate()
    }

    private fun rowHeight(r: Int) = if (r == 0 && numberRow) keyHeight * NUMBER_ROW else keyHeight

    /** Top of row [r] (one past the last row gives its bottom plus a gap). */
    private fun rowTop(r: Int): Float {
        var y = stripHeight + gap
        for (i in 0 until r) y += rowHeight(i) + gap
        return y
    }

    private fun layoutAll(width: Int) {
        split = splitWanted && width / density >= Prefs.WIDE_DP
        layout(letters, width)
        layout(symbols, width)
        findAlts()
    }

    /** Each letter key's held character: the ?123 key on the same row nearest to it. */
    private fun findAlts() {
        letters.forEachIndexed { r, row ->
            val under = symbols.getOrNull(r)?.filter { isChar(it) } ?: emptyList()
            for (k in row) {
                if (!isChar(k)) continue
                val near = under.minByOrNull { kotlin.math.abs(it.rect.centerX() - k.rect.centerX()) }
                k.alt = if (near != null && near.code != k.code) near.code else 0
            }
        }
    }

    private fun isChar(k: Key) = k.code > 0 && k.code != SPACE

    /**
     * Rows are ten units wide; shorter rows are centred (the second letter row sits half a key
     * in). Split: keys whose centre is right of the middle move right by the gap, so each half
     * keeps its five columns; Space stretches across the gap and can be reached from both sides.
     */
    private fun layout(rows: List<List<Key>>, width: Int) {
        val splitGap = if (split) width * splitGapPercent / 100f else 0f
        val unit = (width - gap - splitGap) / 10f
        rows.forEachIndexed { r, keys ->
            val total = keys.sumOf { it.weight.toDouble() }.toFloat()
            var u = (10f - total) / 2f
            val top = rowTop(r)
            for (k in keys) {
                val left = u
                val right = u + k.weight
                val centre = (left + right) / 2f
                var x0 = gap + left * unit
                var x1 = gap + right * unit
                if (split) {
                    if (left < 5f && right > 5f && k.code == SPACE) {
                        x1 += splitGap
                    } else if (centre > 5f) {
                        x0 += splitGap
                        x1 += splitGap
                    }
                }
                k.rect.set(x0, top, x1 - gap, top + rowHeight(r))
                u = right
            }
        }
    }

    private fun shown(k: Key): String = when {
        k.code == SPACE -> if (vietnamese) "Tiếng Việt · $methodName" else "English"
        k.code == ENTER -> enterLabel ?: "⏎"
        k.code == SHIFT -> if (shift == 2) "⇪" else "⇧"
        k.code == LANGUAGE -> "🌐"
        k.code > 0 && shift > 0 && layer === letters -> k.label.uppercase()
        else -> k.label
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), background)
        drawStrip(canvas)
        val pressed = down.values.toSet()
        for (row in layer) for (k in row) {
            val paint = when {
                k in pressed -> pressedPaint
                k.code == ENTER -> accentPaint
                k.code == SHIFT && shift > 0 -> pressedPaint
                k.code < 0 -> specialPaint
                else -> keyPaint
            }
            canvas.drawRoundRect(k.rect, radius, radius, paint)
            if (symbolsLocked && k.code == LETTERS) {
                lockPaint.strokeWidth = 2 * density
                canvas.drawRoundRect(k.rect, radius, radius, lockPaint)
            }
            val label = shown(k)
            val p = if (label.length > 2 || k.code == SPACE) smallText else textPaint
            val y = k.rect.centerY() - (p.descent() + p.ascent()) / 2
            canvas.drawText(label, k.rect.centerX(), y, p)
            if (layer === letters && k.alt != 0) {
                val hx = k.rect.right - hintText.textSize * 0.6f
                val hy = k.rect.top + hintText.textSize * 1.1f
                canvas.drawText(k.alt.toChar().toString(), hx, hy, hintText)
            }
        }
    }

    /** Words side by side, the first (on screen now) highlighted, the others to tap. */
    private fun drawStrip(canvas: Canvas) {
        stripRects.clear()
        val words = suggestions
        if (words.isEmpty()) return
        val w = width / words.size.toFloat()
        words.forEachIndexed { i, word ->
            val r = RectF(i * w + gap, gap, (i + 1) * w - gap, stripHeight - gap / 2)
            stripRects.add(r)
            canvas.drawRoundRect(r, radius, radius, if (i == 0) accentPaint else specialPaint)
            val y = r.centerY() - (stripText.descent() + stripText.ascent()) / 2
            canvas.drawText(word, r.centerX(), y, stripText)
        }
    }

    /** The key under (x, y): the nearest on the row touched, so gaps never lose a tap. */
    private fun keyAt(x: Float, y: Float): Key? {
        if (y < stripHeight) return null
        val r = (0 until layer.size).lastOrNull { y >= rowTop(it) - gap / 2 } ?: 0
        // In the gap between the halves the nearest key wins, as anywhere else.
        return layer[r].minByOrNull { k ->
            when {
                x < k.rect.left -> k.rect.left - x
                x > k.rect.right -> x - k.rect.right
                else -> 0f
            }
        }
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        val i = e.actionIndex
        val id = e.getPointerId(i)
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_POINTER_DOWN -> {
                if (e.getY(i) < stripHeight) {
                    val picked = stripRects.indexOfFirst { it.contains(e.getX(i), e.getY(i)) }
                    if (picked > 0) {
                        performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                        listener?.onPick(picked)
                    }
                    return true
                }
                val k = keyAt(e.getX(i), e.getY(i)) ?: return true
                down[id] = k
                performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                when (k.code) {
                    DELETE -> startRepeat()
                    SPACE -> {
                        spaceDownX = e.getX(i)
                        spaceSwiped = false
                        spacePointer = id
                    }
                    SYMBOLS -> startLock(id, k)
                    else -> if (layer === letters && k.alt != 0) startHold(id, k)
                }
                invalidate()
            }
            MotionEvent.ACTION_MOVE -> {
                // A finger sliding to another key before lifting types that key.
                for (p in 0 until e.pointerCount) {
                    val pid = e.getPointerId(p)
                    val old = down[pid] ?: continue
                    if (old.code == SPACE && pid == spacePointer) {
                        // Hold Space and slide left or right: Vietnamese ↔ English, once per hold.
                        if (spaceSwipe && !spaceSwiped && kotlin.math.abs(e.getX(p) - spaceDownX) > SWIPE_DP * density) {
                            spaceSwiped = true
                            performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                            listener?.onToggleLanguage()
                        }
                        continue
                    }
                    if (old.code == DELETE || old.code == SPACE) continue
                    val k = keyAt(e.getX(p), e.getY(p)) ?: continue
                    if (k !== old && k.code != DELETE) {
                        // Slid off the key: no held character.
                        stopHold(pid)
                        down[pid] = k
                        invalidate()
                    }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val k = down.remove(id)
                val held = heldDone.remove(id)
                stopHold(id)
                if (k != null && !held) release(k)
                invalidate()
            }
            MotionEvent.ACTION_CANCEL -> {
                down.clear()
                for (pid in holdTimers.keys.toList()) stopHold(pid)
                heldDone.clear()
                stopRepeat()
                spaceSwiped = false
                spacePointer = -1
                invalidate()
            }
        }
        return true
    }

    private fun release(k: Key) {
        when (k.code) {
            DELETE -> stopRepeat()
            SPACE -> {
                val swiped = spaceSwiped
                spaceSwiped = false
                spacePointer = -1
                if (!swiped) listener?.onChar(' ')
            }
            SHIFT -> {
                val now = System.currentTimeMillis()
                shift = when {
                    shift == 0 && now - lastShiftTap < DOUBLE_TAP_MS -> 2
                    shift == 0 -> 1
                    shift == 1 && now - lastShiftTap < DOUBLE_TAP_MS -> 2
                    else -> 0
                }
                lastShiftTap = now
            }
            SYMBOLS -> {
                layer = symbols
                symbolsLocked = false
            }
            LETTERS -> {
                layer = letters
                symbolsLocked = false
            }
            ENTER -> listener?.onEnter()
            LANGUAGE -> listener?.onToggleLanguage()
            else -> {
                var c = k.code.toChar()
                if (layer === letters && shift > 0) c = c.uppercaseChar()
                listener?.onChar(c)
                if (shift == 1 && layer === letters) shift = 0
                // One character from ?123, then straight back to the letters (unless ?123 was held).
                if (layer === symbols && !symbolsLocked) layer = letters
            }
        }
        invalidate()
    }

    /** After [HOLD_MS] on a letter, its ?123 character is typed instead of the letter. */
    private fun startHold(pointer: Int, k: Key) {
        stopHold(pointer)
        val r = Runnable {
            holdTimers.remove(pointer)
            if (down[pointer] === k) {
                heldDone.add(pointer)
                performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                listener?.onChar(k.alt.toChar())
                invalidate()
            }
        }
        holdTimers[pointer] = r
        mainHandler.postDelayed(r, HOLD_MS)
    }

    /** Holding ?123 keeps the symbols on (outlined) until ABC is pressed. */
    private fun startLock(pointer: Int, k: Key) {
        stopHold(pointer)
        val r = Runnable {
            holdTimers.remove(pointer)
            if (down[pointer] === k) {
                heldDone.add(pointer)
                performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
                layer = symbols
                symbolsLocked = true
                invalidate()
            }
        }
        holdTimers[pointer] = r
        mainHandler.postDelayed(r, HOLD_MS)
    }

    private fun stopHold(pointer: Int) {
        holdTimers.remove(pointer)?.let { mainHandler.removeCallbacks(it) }
    }

    private fun startRepeat() {
        listener?.onBackspace()
        val r = object : Runnable {
            override fun run() {
                listener?.onBackspace()
                mainHandler.postDelayed(this, REPEAT_EVERY_MS)
            }
        }
        repeating = r
        mainHandler.postDelayed(r, REPEAT_START_MS)
    }

    private fun stopRepeat() {
        repeating?.let { mainHandler.removeCallbacks(it) }
        repeating = null
    }

    /** Back to letters, Shift off (a new field). */
    fun resetLayer(capitalize: Boolean) {
        layer = letters
        symbolsLocked = false
        shift = if (capitalize) 1 else 0
        invalidate()
    }
}
