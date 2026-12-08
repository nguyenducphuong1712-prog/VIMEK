# VIMEK Bàn phím (Android)

Bàn phím tiếng Việt gõ Telex hoặc VNI dùng lõi bộ gõ của VIMEK (`crates/vimek-core`, Rust, qua JNI) và
tự sửa lỗi gõ bằng bảng thống kê, không dùng AI:

- bấm nhầm phím bên cạnh trên cùng hàng (`ciar` → `của`, `hpangf` → `hoàng`);
- đảo hai phím liền nhau, thừa một phím, thiếu một phím.

Khi kết thúc một từ, mọi chữ mà một lỗi gõ có thể sinh ra được chấm điểm cùng với từ đứng trước
(`android/rust/src/session.rs`): tần suất âm tiết (`syllables.json`) và xác suất một âm tiết đi sau
âm tiết kia (bảng cặp `collocations.bin`, khoảng 432 nghìn cặp) của gói mô hình VIMEK (MIT). Vì
vậy từ trước cũng được sửa lại khi từ sau làm rõ nghĩa (`Xos lex` → `Có lẽ`, `quam taam` →
`quan tâm`, `vieetj nma` → `việt nam`), và một lần sửa có thể đổi sang lựa chọn khác (`caid` →
`cái`, rồi `caid ddawtj` → `cài đặt`). Sau mỗi lần sửa, dải phía trên bàn phím hiện chữ vừa sửa và
các chữ khác có thể đúng (`cái | cài | caid`): chạm để đổi. Bấm ⌫ ngay sau một lần sửa để lấy lại
đúng chữ đã gõ; hai từ đó không bị sửa nữa.

Từ của riêng bạn: khi bạn bấm ⌫ ngay sau một lần sửa, hoặc chạm vào đúng chữ đã gõ trên dải gợi ý,
chữ đó vào danh sách "từ của bạn" (lưu trong máy, xem và xoá được trong cài đặt) và không bao giờ
bị sửa nữa. Bảng thống kê chung chỉ dùng để chấm điểm; chữ viết tắt hay tên riêng không phải âm
tiết (`csis`) không được bảo vệ cho tới khi chính bạn giữ nó lại.

Từ gõ không dấu chỉ được sửa dễ dàng khi nó vừa không phải âm tiết tiếng Việt vừa không phải từ
tiếng Anh thông dụng (danh sách 48 nghìn từ của wordfreq, CC BY-SA 4.0, `NOTICE-english.txt`);
từ tiếng Anh chỉ đổi khi ngữ cảnh tiếng Việt rất rõ.

Đo trên 793 câu của UD_Vietnamese-VTB, 12% số tiếng được cho gõ nhầm ngẫu nhiên (50% phím bên
cạnh, 20% đảo phím, 15% thừa, 15% thiếu), kiểm tra lại trên một bộ lỗi ngẫu nhiên khác:

| Cách sửa | Sửa đúng | Sửa sai | Tiếng gõ đúng bị đổi |
|---|---|---|---|
| Chỉ 1 tiếng, chỉ từ có dấu Telex (bản trước) | 38,9% | 0,5% | 0 |
| 2 tiếng, chỉ từ có dấu Telex | 49,2% | 0,9% | 0 |
| 2 tiếng, cả từ không dấu, danh sách tiếng Anh (mặc định) | 64,6% | 0,9% | 0 / 10.729 |

Đoán rộng (mặc định bật, tắt được): phím ở hàng trên/dưới cũng tính là phím bên cạnh (`o` → `k l`),
và một từ có thể có hai lỗi (`rokfi` → `rồi`: `k` thay `o`, rồi `f i` đảo chỗ). Với lỗi mô phỏng
gần thực tế hơn (35% nhầm phím bên cạnh là phím trên/dưới, 15% từ gõ nhầm có hai lỗi): sửa đúng
45,0% → 65,8%, sửa sai 6,3% → 2,5%; với kiểu lỗi cũ gần như không đổi (66,0% → 65,9%, sửa sai
1,2% → 1,9%); không tiếng gõ đúng nào bị đổi, 1/3.000 từ tiếng Anh. Mỗi từ mất khoảng 1–2 ms trên
máy tính.

Lúc tiếp tục bản trước sửa lại tiếng trước: 110 lần, đúng cả 110. Gõ tiếng Anh ở chế độ tiếng Việt,
phần sửa lỗi không đổi thêm từ nào trong 3.000 từ thử (Telex tự nó đã đổi 188); gõ tiếng Anh nên
chuyển sang English. Chữ viết tắt hay gặp trên báo nhưng không phải âm tiết (`csis`) vẫn được coi là
gõ nhầm: `car csis` → `cả cái`.

Tài nguyên: hai bảng nạp vào RAM khoảng 23 MB, nạp trong 0,15 giây trên máy tính (chạy nền, gõ được
ngay); mỗi phím mất khoảng 11 µs. Thư viện Rust khoảng 0,5 MB mỗi kiến trúc.

## Bàn phím và cài đặt

- Hàng phím số ở trên cùng, thấp hơn hàng chữ (với VNI đó cũng là các phím dấu); tắt được trong
  cài đặt, khi đó giữ q…p để gõ số. Dải gợi ý cũng tắt được.
- Giữ một phím chữ để gõ ký tự ở cùng chỗ trên bảng ?123 (hiện nhỏ ở góc phím); gõ một ký tự
  trên bảng ?123 thì tự quay về bảng chữ; giữ ?123 thì bảng ký tự ở lại (phím ABC có viền) đến khi
  bấm ABC.
- Kiểu gõ Telex hoặc VNI.

- Bật/tắt sửa lỗi gõ nhầm, và sửa cả từ không dấu.
- Chiều cao phím và cỡ chữ (70–150%); khoảng cách từ mép dưới màn hình đến
  hàng phím cuối (0–80 dp).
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
3. Giữ phím cách rồi vuốt sang bên để đổi Việt/Anh (tắt kiểu vuốt trong cài đặt thì có phím 🌐 cạnh ⇧).
   Ẩn bàn phím bằng nút ⌄ hoặc Back của Android. Phím ?123 ở cạnh Z, Shift ở góc dưới bên trái. Ô mật khẩu, số, email gõ thẳng; thanh địa chỉ (Chrome) gõ được tiếng Việt. Phím , và . rộng gấp gần
   rưỡi đến gấp đôi, phím cách hẹp lại.

Mã chịu giấy phép PolyForm Noncommercial của VIMEK: dùng và chia sẻ phi thương mại.
