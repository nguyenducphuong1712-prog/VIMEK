package vn.vimek.keyboard

import android.inputmethodservice.InputMethodService
import android.text.InputType
import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo

/**
 * The keyboard service: keys go through the VIMEK engine (Telex, typo repair for touch screens)
 * and its answer is applied to the text before the cursor.
 */
class VimekIme : InputMethodService(), KeyboardView.Listener {

    private lateinit var engine: Engine
    private lateinit var prefs: Prefs
    private var keyboard: KeyboardView? = null
    private var vietnamese = true
    private var method = Engine.TELEX
    /** Passwords, numbers, phone numbers, email addresses: keys go through as typed. */
    private var plainField = false
    /** Where the cursor should be after our own edits; -1 when unknown. */
    private var expectedCursor = -1
    /** Text is selected (from the last selection update). */
    private var hasSelection = false

    override fun onCreate() {
        super.onCreate()
        engine = Engine(Engine.TELEX)
        prefs = Prefs(this)
        // The tables (syllable counts and syllable pairs, 8 MB) are read off the main thread;
        // typo repair starts once they are in, typing works from the first key.
        Thread {
            try {
                val syllables = assets.open("syllables.json").use { it.readBytes() }
                val vocab = readAsset("lm_config.json")
                val pairs = readAsset("collocations.bin")
                val english = readAsset("english.txt")
                Engine.loadTables(syllables, vocab, pairs, english)
            } catch (_: Exception) {
                // No table: typing works, typo repair stays off.
            }
        }.start()
    }

    private fun readAsset(name: String): ByteArray? =
        try {
            assets.open(name).use { it.readBytes() }
        } catch (_: Exception) {
            null
        }

    /** The word ends here; the text before the cursor is context for the next one. */
    private fun resetEngine() {
        val before = currentInputConnection?.getTextBeforeCursor(CONTEXT_CHARS, 0)?.toString() ?: ""
        engine.reset(before)
        keyboard?.suggestions = emptyList()
    }

    /** Settings may have changed in the app since the keyboard was last shown. */
    private fun applyPrefs() {
        if (prefs.method != method) {
            method = prefs.method
            engine.setMethod(method)
            resetEngine()
        }
        engine.setRepair(prefs.repair)
        engine.setUserWords(prefs.userWords)
        engine.setRepairPlain(prefs.repairPlain)
        engine.setRepairWide(prefs.repairWide)
        keyboard?.applyPrefs(prefs)
    }

    override fun onDestroy() {
        engine.close()
        super.onDestroy()
    }

    override fun onCreateInputView(): View {
        val view = KeyboardView(this)
        view.listener = this
        view.vietnamese = vietnamese
        view.applyPrefs(prefs)
        keyboard = view
        return view
    }

    override fun onStartInput(attribute: EditorInfo, restarting: Boolean) {
        super.onStartInput(attribute, restarting)
        resetEngine()
        val cls = attribute.inputType and InputType.TYPE_MASK_CLASS
        val variation = attribute.inputType and InputType.TYPE_MASK_VARIATION
        plainField = cls != InputType.TYPE_CLASS_TEXT ||
            variation == InputType.TYPE_TEXT_VARIATION_PASSWORD ||
            variation == InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD ||
            variation == InputType.TYPE_TEXT_VARIATION_WEB_PASSWORD ||
            variation == InputType.TYPE_TEXT_VARIATION_EMAIL_ADDRESS ||
            variation == InputType.TYPE_TEXT_VARIATION_WEB_EMAIL_ADDRESS
        // Address bars (Chrome's) are web addresses and searches alike: Vietnamese works there,
        // and the Space slide switches to English for an address.
        expectedCursor = attribute.initialSelEnd
        hasSelection = attribute.initialSelStart != attribute.initialSelEnd
    }

    override fun onStartInputView(info: EditorInfo, restarting: Boolean) {
        super.onStartInputView(info, restarting)
        applyPrefs()
        val capitalize = (info.inputType and InputType.TYPE_TEXT_FLAG_CAP_SENTENCES) != 0 &&
            (info.initialSelStart <= 0)
        keyboard?.resetLayer(capitalize && !plainField)
        keyboard?.enterLabel = enterLabel(info)
        keyboard?.vietnamese = vietnamese && !plainField
    }

    private fun enterLabel(info: EditorInfo): String? {
        if ((info.imeOptions and EditorInfo.IME_FLAG_NO_ENTER_ACTION) != 0) return null
        return when (info.imeOptions and EditorInfo.IME_MASK_ACTION) {
            EditorInfo.IME_ACTION_GO -> "Đi"
            EditorInfo.IME_ACTION_SEARCH -> "Tìm"
            EditorInfo.IME_ACTION_SEND -> "Gửi"
            EditorInfo.IME_ACTION_NEXT -> "Tiếp"
            EditorInfo.IME_ACTION_DONE -> "Xong"
            else -> null
        }
    }

    /** The cursor moved without us (a tap, a paste, another app): the word ends there. */
    override fun onUpdateSelection(
        oldSelStart: Int, oldSelEnd: Int, newSelStart: Int, newSelEnd: Int,
        candidatesStart: Int, candidatesEnd: Int,
    ) {
        super.onUpdateSelection(oldSelStart, oldSelEnd, newSelStart, newSelEnd, candidatesStart, candidatesEnd)
        hasSelection = newSelStart != newSelEnd
        if (hasSelection || (expectedCursor >= 0 && newSelEnd != expectedCursor)) {
            resetEngine()
        }
        expectedCursor = newSelEnd
    }

    private fun apply(out: Engine.Out, key: String) {
        val ic = currentInputConnection ?: return
        ic.beginBatchEdit()
        if (out.backspaces > 0) ic.deleteSurroundingText(out.backspaces, 0)
        val typed = out.text + if (out.pass) key else ""
        if (typed.isNotEmpty()) ic.commitText(typed, 1)
        ic.endBatchEdit()
        keyboard?.suggestions =
            if (vietnamese && !plainField && prefs.suggestionStrip) engine.suggestions() else emptyList()
        prefs.addUserWords(engine.takeLearned())
        if (expectedCursor >= 0) {
            expectedCursor = (expectedCursor - out.backspaces).coerceAtLeast(0) + typed.length
        }
    }

    override fun onChar(c: Char) {
        val ic = currentInputConnection ?: return
        if (hasSelection) engine.reset("") // typing replaces the selection
        if (plainField || !vietnamese) {
            ic.commitText(c.toString(), 1)
            if (expectedCursor >= 0) expectedCursor += 1
            return
        }
        apply(engine.key(c), c.toString())
    }

    override fun onBackspace() {
        val ic = currentInputConnection ?: return
        if (plainField || !vietnamese || hasSelection) {
            engine.reset("")
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DEL))
            expectedCursor = -1
            return
        }
        val out = engine.backspace()
        if (out.pass) {
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_DEL))
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DEL))
            expectedCursor = -1
            if (out.backspaces == 0 && out.text.isEmpty()) return
        }
        apply(Engine.Out(out.backspaces, false, out.text), "")
    }

    override fun onEnter() {
        val ic = currentInputConnection ?: return
        // A word ending at Enter is finished first (typo repair), then the action or a new line.
        // A space ends it; it is taken back right after.
        if (vietnamese && !plainField && !hasSelection) {
            apply(engine.key(' '), " ")
            ic.deleteSurroundingText(1, 0)
            if (expectedCursor > 0) expectedCursor -= 1
        }
        engine.reset("")
        val info = currentInputEditorInfo
        val action = info?.imeOptions?.and(EditorInfo.IME_MASK_ACTION) ?: EditorInfo.IME_ACTION_NONE
        val noAction = info == null || (info.imeOptions and EditorInfo.IME_FLAG_NO_ENTER_ACTION) != 0 ||
            action == EditorInfo.IME_ACTION_NONE || action == EditorInfo.IME_ACTION_UNSPECIFIED
        if (!noAction) {
            ic.performEditorAction(action)
        } else {
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_DOWN, KeyEvent.KEYCODE_ENTER))
            ic.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_ENTER))
        }
        expectedCursor = -1
    }

    /** A word of the strip was tapped: it replaces the word just changed. */
    override fun onPick(index: Int) {
        if (index <= 0) return
        apply(engine.choose(index), "")
    }

    override fun onToggleLanguage() {
        vietnamese = !vietnamese
        resetEngine()
        engine.setVietnamese(vietnamese)
        keyboard?.vietnamese = vietnamese && !plainField
    }

    private companion object {
        const val CONTEXT_CHARS = 64
    }
}
