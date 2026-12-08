# VIMEK Bàn phím (Android)

Bàn phím tiếng Việt gõ Telex dùng lõi bộ gõ của VIMEK (`crates/vimek-core`, Rust, qua JNI) và
tự sửa lỗi gõ bằng bảng tần suất âm tiết, không dùng AI:

- bấm nhầm phím bên cạnh trên cùng hàng (`ciar` → `của`, `hpangf` → `hoàng`);
- đảo hai phím liền nhau, thừa một phím, thiếu một phím hay sót.

Sửa khi kết thúc từ (dấu cách, dấu câu, Enter), chỉ khi các phím không tạo thành âm tiết hợp lệ và
có dấu hiệu gõ dấu Telex, chọn chữ phổ biến nhất theo `syllables.json` của gói mô hình VIMEK
(MIT). Trên 5.934 từ tiếng Việt phổ biến, với lỗi nhầm phím kề ngang mô phỏng ở mọi vị trí: sửa
đúng 49,9%, sửa sai 0,3% (theo tần suất dùng); không từ gõ đúng nào bị đổi; 12/4.911 từ tiếng Anh
phổ biến bị đổi. Từ không có dấu Telex (`nhung`, `toi`) gõ nhầm thì để nguyên.

Kích thước: thư viện Rust khoảng 0,5 MB mỗi kiến trúc, bảng tần suất 2 MB (nén trong APK).

## Build

Workflow `.github/workflows/android.yml` build APK (ký bằng khóa debug, để cài tay):
`cargo ndk` cho arm64-v8a, armeabi-v7a, x86_64; tải gói mô hình VIMEK, kiểm tra SHA-256, lấy
`syllables.json`; rồi `gradle assembleRelease`.

## Cài và dùng

1. Cài APK (cho phép cài từ nguồn không xác định).
2. Mở ứng dụng "VIMEK Bàn phím", bấm "Mở cài đặt bàn phím" và bật VIMEK, rồi "Chọn bàn phím".
3. Giữ phím cách hoặc bấm 🌐 để đổi Việt/Anh. Ô mật khẩu, số, email, địa chỉ web gõ thẳng.

Mã chịu giấy phép PolyForm Noncommercial của VIMEK: dùng và chia sẻ phi thương mại.
