package vn.vimek.keyboard

import android.app.Activity
import android.content.Intent
import android.os.Bundle
import android.provider.Settings
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/** Turning the keyboard on, choosing it, and a field to try it. */
class SetupActivity : Activity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pad = (16 * resources.displayMetrics.density).toInt()
        val column = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(pad, pad, pad, pad)
        }
        fun text(s: String, size: Float = 16f) = TextView(this).apply {
            text = s
            textSize = size
            setPadding(0, pad / 2, 0, pad / 2)
        }
        column.addView(text("VIMEK Bàn phím", 24f))
        column.addView(
            text(
                "Bàn phím tiếng Việt gõ Telex, tự sửa lỗi bấm nhầm phím bên cạnh (a↔s, s↔d, f↔g…), " +
                    "đảo hai phím, thừa hoặc thiếu một phím. Không dùng AI, không cần mạng: " +
                    "chỉ một bảng tần suất âm tiết nằm sẵn trong ứng dụng.",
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
        column.addView(text("3. Gõ thử (ví dụ: ciar → của, hpangf → hoàng, sduwowcj → được):"))
        column.addView(EditText(this).apply { hint = "Gõ thử ở đây" })
        column.addView(
            text(
                "Giữ phím cách hoặc bấm 🌐 để đổi Việt/Anh. Ô mật khẩu, số, email và địa chỉ web " +
                    "được gõ thẳng, không qua Telex.",
                14f,
            ),
        )
        setContentView(ScrollView(this).apply { addView(column) })
    }
}
