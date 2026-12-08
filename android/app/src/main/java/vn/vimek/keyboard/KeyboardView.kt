package vn.vimek.keyboard

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.os.Handler
import android.os.Looper
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View

/**
 * A plain QWERTY keyboard drawn by hand: letters, a symbols layer, Shift (twice for caps lock),
 * Backspace that repeats when held, and Space that switches Vietnamese/English when held.
 * Several fingers at once: each key fires when its own finger lifts.
 */
class KeyboardView(context: Context) : View(context) {

    interface Listener {
        fun onChar(c: Char)
        fun onBackspace()
        fun onEnter()
        fun onToggleLanguage()
    }

    var listener: Listener? = null

    /** Shown on the space bar. */
    var vietnamese = true
        set(value) {
            field = value
            invalidate()
        }

    /** Label of the Enter key (Go, Search, Send…), or null for the return arrow. */
    var enterLabel: String? = null
        set(value) {
            field = value
            invalidate()
        }

    private class Key(val label: String, val code: Int, val weight: Float = 1f) {
        val rect = RectF()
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
        const val LONG_PRESS_MS = 500L
        const val DOUBLE_TAP_MS = 300L
    }

    private fun row(chars: String) = chars.map { Key(it.toString(), it.code) }

    private val letters: List<List<Key>> = listOf(
        row("qwertyuiop"),
        row("asdfghjkl"),
        listOf(Key("⇧", SHIFT, 1.5f)) + row("zxcvbnm") + listOf(Key("⌫", DELETE, 1.5f)),
        listOf(
            Key("?123", SYMBOLS, 1.5f), Key("🌐", LANGUAGE), Key(",", ','.code),
            Key(" ", SPACE, 4f), Key(".", '.'.code), Key("⏎", ENTER, 1.5f),
        ),
    )

    private val symbols: List<List<Key>> = listOf(
        row("1234567890"),
        row("@#%&-+()/"),
        listOf(Key("=", '='.code, 1.5f)) + row("*\"':;!?") + listOf(Key("⌫", DELETE, 1.5f)),
        listOf(
            Key("ABC", LETTERS, 1.5f), Key("🌐", LANGUAGE), Key(",", ','.code),
            Key(" ", SPACE, 4f), Key(".", '.'.code), Key("⏎", ENTER, 1.5f),
        ),
    )

    private var layer = letters
    private var shift = 0 // 0 off, 1 next letter, 2 caps lock
    private var lastShiftTap = 0L

    private val density = resources.displayMetrics.density
    private val keyHeight = 54 * density
    private val gap = 4 * density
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

    /** Keys held down, by pointer id. */
    private val down = HashMap<Int, Key>()
    private val mainHandler = Handler(Looper.getMainLooper())
    private var repeating: Runnable? = null
    private var spaceHeld: Runnable? = null
    private var spaceLongPressed = false

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val height = (keyHeight * 4 + gap * 5).toInt()
        setMeasuredDimension(width, height)
    }

    override fun onSizeChanged(w: Int, h: Int, oldw: Int, oldh: Int) {
        layout(letters, w)
        layout(symbols, w)
    }

    private fun layout(rows: List<List<Key>>, width: Int) {
        val unit = (width - gap) / 10f
        rows.forEachIndexed { r, keys ->
            val total = keys.sumOf { it.weight.toDouble() }.toFloat()
            // Shorter rows are centred (the second letter row sits half a key in).
            var x = gap + (10f - total) * unit / 2f
            val top = gap + r * (keyHeight + gap)
            for (k in keys) {
                val w = k.weight * unit
                k.rect.set(x, top, x + w - gap, top + keyHeight)
                x += w
            }
        }
    }

    private fun shown(k: Key): String = when {
        k.code == SPACE -> if (vietnamese) "Tiếng Việt" else "English"
        k.code == ENTER -> enterLabel ?: "⏎"
        k.code == SHIFT -> if (shift == 2) "⇪" else "⇧"
        k.code > 0 && shift > 0 && layer === letters -> k.label.uppercase()
        else -> k.label
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), background)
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
            val label = shown(k)
            val p = if (label.length > 2 || k.code == SPACE) smallText else textPaint
            val y = k.rect.centerY() - (p.descent() + p.ascent()) / 2
            canvas.drawText(label, k.rect.centerX(), y, p)
        }
    }

    /** The key under (x, y): the nearest on the row touched, so gaps never lose a tap. */
    private fun keyAt(x: Float, y: Float): Key? {
        val r = ((y - gap / 2) / (keyHeight + gap)).toInt().coerceIn(0, layer.size - 1)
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
                val k = keyAt(e.getX(i), e.getY(i)) ?: return true
                down[id] = k
                performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
                when (k.code) {
                    DELETE -> startRepeat()
                    SPACE -> startSpaceHold()
                }
                invalidate()
            }
            MotionEvent.ACTION_MOVE -> {
                // A finger sliding to another key before lifting types that key.
                for (p in 0 until e.pointerCount) {
                    val pid = e.getPointerId(p)
                    val old = down[pid] ?: continue
                    if (old.code == DELETE || old.code == SPACE) continue
                    val k = keyAt(e.getX(p), e.getY(p)) ?: continue
                    if (k !== old && k.code != DELETE) {
                        down[pid] = k
                        invalidate()
                    }
                }
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_POINTER_UP -> {
                val k = down.remove(id)
                if (k != null) release(k)
                invalidate()
            }
            MotionEvent.ACTION_CANCEL -> {
                down.clear()
                stopRepeat()
                stopSpaceHold()
                invalidate()
            }
        }
        return true
    }

    private fun release(k: Key) {
        when (k.code) {
            DELETE -> stopRepeat()
            SPACE -> {
                val long = spaceLongPressed
                stopSpaceHold()
                if (!long) listener?.onChar(' ')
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
            SYMBOLS -> layer = symbols
            LETTERS -> layer = letters
            ENTER -> listener?.onEnter()
            LANGUAGE -> listener?.onToggleLanguage()
            else -> {
                var c = k.code.toChar()
                if (layer === letters && shift > 0) c = c.uppercaseChar()
                listener?.onChar(c)
                if (shift == 1 && layer === letters) shift = 0
            }
        }
        invalidate()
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

    private fun startSpaceHold() {
        spaceLongPressed = false
        val r = Runnable {
            spaceLongPressed = true
            performHapticFeedback(HapticFeedbackConstants.LONG_PRESS)
            listener?.onToggleLanguage()
        }
        spaceHeld = r
        mainHandler.postDelayed(r, LONG_PRESS_MS)
    }

    private fun stopSpaceHold() {
        spaceHeld?.let { mainHandler.removeCallbacks(it) }
        spaceHeld = null
        spaceLongPressed = false
    }

    /** Back to letters, Shift off (a new field). */
    fun resetLayer(capitalize: Boolean) {
        layer = letters
        shift = if (capitalize) 1 else 0
        invalidate()
    }
}
