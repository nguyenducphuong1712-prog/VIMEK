package vn.vimek.keyboard

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.RadioButton
import android.widget.RadioGroup
import android.widget.ScrollView
import android.widget.SeekBar
import android.widget.Switch
import android.widget.TextView

/** Turning the keyboard on, choosing it, its settings, and a field to try it. */
class SetupActivity : Activity() {
    private lateinit var prefs: Prefs
    private var pad = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        prefs = Prefs(this)
        pad = (16 * resources.displayMetrics.density).toInt()
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
        }
        column.addView(text("VIMEK Bàn phím", 24f))
        column.addView(
            text(
                "Bàn phím tiếng Việt gõ Telex hoặc VNI, tự sửa lỗi bấm nhầm phím bên cạnh (a↔s, s↔d, f↔g…), " +
                    "đảo hai phím, thừa hoặc thiếu một phím. Mỗi từ được xét cùng với từ đứng trước nó, " +
                    "nên từ trước cũng có thể được sửa lại (vieetj nma → việt nam). Không dùng AI, không " +
                    "cần mạng: chỉ bảng tần suất âm tiết và cặp âm tiết nằm sẵn trong ứng dụng. " +
                    "Sau mỗi lần sửa, dải phía trên bàn phím hiện các chữ khác có thể đúng: chạm để đổi. " +
                    "Bấm ⌫ ngay sau khi bị sửa để lấy lại đúng chữ đã gõ.",
            ),
        )
        column.addView(text("1. Bật VIMEK trong danh sách bàn phím của máy."))
        column.addView(
            Button(this).apply {
                text = "Mở cài đặt bàn phím"
                setOnClickListener { startActivity(Intent(Settings.ACTION_INPUT_METHOD_SETTINGS)) }
            },
        )
        column.addView(text("2. Chọn VIMEK làm bàn phím đang dùng."))
        column.addView(
            Button(this).apply {
                text = "Chọn bàn phím"
                setOnClickListener {
                    (getSystemService(INPUT_METHOD_SERVICE) as InputMethodManager).showInputMethodPicker()
                }
            },
        )

        column.addView(text("Cài đặt", 20f))
        column.addView(text("Kiểu gõ"))
        column.addView(
            RadioGroup(this).apply {
                orientation = RadioGroup.HORIZONTAL
                val telex = RadioButton(this@SetupActivity).apply { text = "Telex"; id = 1001 }
                val vni = RadioButton(this@SetupActivity).apply { text = "VNI"; id = 1002 }
                addView(telex)
                addView(vni)
                check(if (prefs.method == Engine.VNI) vni.id else telex.id)
                setOnCheckedChangeListener { _, checked ->
                    prefs.method = if (checked == vni.id) Engine.VNI else Engine.TELEX
                }
            },
        )
        column.addView(toggle("Sửa lỗi gõ nhầm", prefs.repair) { prefs.repair = it })
        column.addView(
            toggle("Sửa cả từ gõ không dấu (nma → nam)", prefs.repairPlain) { prefs.repairPlain = it },
        )
        column.addView(
            toggle("Đoán rộng: cả phím trên/dưới và hai lỗi trong một từ (rokfi → rồi)", prefs.repairWide) {
                prefs.repairWide = it
            },
        )
        column.addView(
            toggle("Giữ phím cách rồi vuốt trái/phải để đổi Việt ↔ Anh", prefs.spaceSwipe) {
                prefs.spaceSwipe = it
            },
        )
        column.addView(toggle("Hàng phím số trên cùng", prefs.numberRow) { prefs.numberRow = it })
        column.addView(
            toggle("Dải gợi ý chữ khác sau khi tự sửa", prefs.suggestionStrip) { prefs.suggestionStrip = it },
        )
        column.addView(
            slider("Chiều cao phím", prefs.heightPercent, Prefs.MIN_PERCENT, Prefs.MAX_PERCENT, "%") {
                prefs.heightPercent = it
            },
        )
        column.addView(
            slider("Cỡ chữ trên phím", prefs.fontPercent, Prefs.MIN_PERCENT, Prefs.MAX_PERCENT, "%") {
                prefs.fontPercent = it
            },
        )
        column.addView(
            slider("Khoảng cách từ mép dưới màn hình đến hàng phím cuối", prefs.bottomDp, 0, Prefs.MAX_BOTTOM_DP, " dp") {
                prefs.bottomDp = it
            },
        )
        column.addView(
            toggle(
                "Tách đôi bàn phím khi màn hình rộng (máy tính bảng, điện thoại xoay ngang từ ${Prefs.WIDE_DP}dp)",
                prefs.split,
            ) { prefs.split = it },
        )
        column.addView(
            slider(
                "Khoảng cách giữa hai nửa (phần trăm bề ngang)",
                prefs.splitGapPercent, Prefs.MIN_GAP, Prefs.MAX_GAP, "%",
            ) { prefs.splitGapPercent = it },
        )
        val words = text("")
        fun showWords() {
            val list = prefs.userWords.sorted()
            words.text = "Từ của bạn (không bao giờ bị sửa): " +
                (if (list.isEmpty()) "chưa có" else "${list.size} từ — " + list.take(30).joinToString(", ")) +
                "\nMột từ được thêm khi bạn bấm ⌫ ngay sau khi nó bị sửa, hoặc chạm vào đúng chữ đã gõ trên dải gợi ý."
        }
        showWords()
        column.addView(words)
        column.addView(
            Button(this).apply {
                text = "Xoá danh sách từ của bạn"
                setOnClickListener {
                    prefs.clearUserWords()
                    showWords()
                }
            },
        )
        column.addView(text("Thay đổi có hiệu lực từ lần bàn phím hiện lên sau.", 13f))

        column.addView(
            text("Gõ thử (Telex: ciar → của, caid → cái, vieetj nma → việt nam; VNI: hpang2 → hoàng):"),
        )
        column.addView(EditText(this).apply { hint = "Gõ thử ở đây" })
        column.addView(
            text(
                "Giữ một phím chữ để gõ ký tự in nhỏ ở góc phím (ký tự cùng chỗ trên bảng ?123); gõ một ký tự " +
                    "trên bảng ?123 thì tự quay về bảng chữ. Giữ phím cách rồi vuốt sang bên để đổi Việt/Anh (tắt kiểu " +
                    "vuốt thì có phím 🌐 cạnh ⇧). Ẩn bàn phím bằng nút ⌄ hoặc Back của Android. Ô mật khẩu, số, email và địa chỉ web được gõ thẳng, " +
                    "không qua Telex.",
                14f,
            ),
        )
        setContentView(ScrollView(this).apply { addView(column) })
    }

    private fun text(s: String, size: Float = 16f) = TextView(this).apply {
        text = s
        textSize = size
        setPadding(0, pad / 2, 0, pad / 2)
    }

    private fun toggle(label: String, on: Boolean, changed: (Boolean) -> Unit) = Switch(this).apply {
        text = label
        textSize = 16f
        isChecked = on
        setPadding(0, pad / 2, 0, pad / 2)
        setOnCheckedChangeListener { _, checked -> changed(checked) }
    }

    /** A labelled slider from [min] to [max]; the label shows the value. */
    private fun slider(label: String, value: Int, min: Int, max: Int, unit: String, changed: (Int) -> Unit): LinearLayout {
        val title = text("$label: $value$unit")
        val bar = SeekBar(this).apply {
            this.max = max - min
            progress = value - min
            setOnSeekBarChangeListener(
                object : SeekBar.OnSeekBarChangeListener {
                    override fun onProgressChanged(s: SeekBar, p: Int, fromUser: Boolean) {
                        title.text = "$label: ${p + min}$unit"
                        if (fromUser) changed(p + min)
                    }
                    override fun onStartTrackingTouch(s: SeekBar) {}
                    override fun onStopTrackingTouch(s: SeekBar) {}
                },
            )
        }
        return LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            addView(title)
            addView(bar)
        }
    }
}
