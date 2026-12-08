# VIMEK Bàn phím (Android)

Bàn phím tiếng Việt gõ Telex dùng lõi bộ gõ của VIMEK (`crates/vimek-core`, Rust, qua JNI) và
tự sửa lỗi gõ bằng bảng thống kê, không dùng AI:

- bấm nhầm phím bên cạnh trên cùng hàng (`ciar` → `của`, `hpangf` → `hoàng`);
- đảo hai phím liền nhau, thừa một phím, thiếu một phím.

Khi kết thúc một từ, mọi chữ mà một lỗi gõ có thể sinh ra được chấm điểm cùng với từ đứng trước
(`android/rust/src/session.rs`): tần suất âm tiết (`syllables.json`) và xác suất một âm tiết đi sau
âm tiết kia (bảng cặp `collocations.bin`, khoảng 432 nghìn cặp) của gói mô hình VIMEK (MIT). Vì
vậy từ trước cũng được sửa lại khi từ sau làm rõ nghĩa (`Xos lex` → `Có lẽ`, `quam taam` →
`quan tâm`, `vieetj nma` → `việt nam`). Bấm ⌫ ngay sau một lần sửa để lấy lại đúng chữ đã gõ; hai
từ đó không bị sửa nữa.

Đo trên 793 câu của UD_Vietnamese-VTB, 12% số tiếng được cho gõ nhầm ngẫu nhiên (50% phím bên
cạnh, 20% đảo phím, 15% thừa, 15% thiếu), kiểm tra lại trên một bộ lỗi ngẫu nhiên khác:

| Cách sửa | Sửa đúng | Sửa sai | Tiếng gõ đúng bị đổi |
|---|---|---|---|
| Chỉ 1 tiếng, chỉ từ có dấu Telex (bản trước) | 38,9% | 0,5% | 0 |
| 2 tiếng, chỉ từ có dấu Telex | 49,2% | 0,9% | 0 |
| 2 tiếng, cả từ không dấu (mặc định) | 61,8% | 1,0% | 0 / 10.729 |

Lúc tiếp tục bản trước sửa lại tiếng trước: 110 lần, đúng cả 110. Gõ tiếng Anh ở chế độ tiếng Việt,
phần sửa lỗi đổi thêm 25/3.000 từ (Telex tự nó đã đổi 188); gõ tiếng Anh nên chuyển sang English.

Tài nguyên: hai bảng nạp vào RAM khoảng 23 MB, nạp trong 0,15 giây trên máy tính (chạy nền, gõ được
ngay); mỗi phím mất khoảng 11 µs. Thư viện Rust khoảng 0,5 MB mỗi kiến trúc.

## Cài đặt trong ứng dụng

- Bật/tắt sửa lỗi gõ nhầm, và sửa cả từ không dấu.
- Chiều cao phím và cỡ chữ (70–150%).
- Tách đôi bàn phím khi màn hình rộng từ 600 dp (máy tính bảng, điện thoại xoay ngang), khoảng
  cách giữa hai nửa 5–50% bề ngang; phím cách kéo dài qua khoảng trống để hai tay đều với tới.
- Giữ phím cách rồi vuốt trái hoặc phải để đổi Việt ↔ Anh.

## Build

Workflow `.github/workflows/android.yml` build APK (ký bằng khóa debug, để cài tay):
`cargo ndk` cho arm64-v8a, armeabi-v7a, x86_64; tải gói mô hình VIMEK, kiểm tra SHA-256, lấy
`syllables.json`, `config.json` (đổi tên `lm_config.json`) và `collocations.bin`, chạy kiểm thử
cả với bảng thật; rồi `gradle assembleRelease`.

## Cài và dùng

1. Cài APK (cho phép cài từ nguồn không xác định).
2. Mở ứng dụng "VIMEK Bàn phím", bấm "Mở cài đặt bàn phím" và bật VIMEK, rồi "Chọn bàn phím".
3. Giữ phím cách rồi vuốt sang bên, hoặc bấm 🌐, để đổi Việt/Anh. Ô mật khẩu, số, email, địa chỉ web gõ thẳng.

Mã chịu giấy phép PolyForm Noncommercial của VIMEK: dùng và chia sẻ phi thương mại.
