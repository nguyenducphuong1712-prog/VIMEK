# Changelog

## Chưa phát hành

- Thêm **Tự sửa lỗi gõ nhầm phím** (Gõ phím > Chính tả, bật sẵn; cần gói AI của bản x64): khi gõ xong một từ mà các phím không tạo thành âm tiết hợp lệ, VIMEK thử lại chuỗi phím với một lần trượt tay được gỡ (hai phím liền nhau bị đảo, một phím bị bấm thừa, hoặc thiếu một phím hay sót) và chọn chữ phổ biến nhất theo bảng tần suất âm tiết `syllables.json` có sẵn trong gói AI: `haongf` → `hoàng`, `hkoong` → `không`, `ddid` → `đi`, `ccuar` → `của`. Chỉ sửa khi phương án tốt nhất vượt rõ các phương án khác; chữ tiếng Anh có trong bảng (`over`, `notes`) và từ viết tắt không nguyên âm (`đc`) giữ nguyên. Không cần thêm từ điển. Trên 6.000 từ tiếng Việt phổ biến (Telex), sửa đúng khoảng 58% lỗi đảo phím và 62% lỗi thừa phím tính theo tần suất dùng, sửa sai ~0,1%; 3/4.911 từ tiếng Anh phổ biến bị đổi. Đánh giá lại được bằng `cargo run --release -p vimek-core --example typo_eval`.
- **AI tự thêm dấu, không cần bấm số** (bản x64, khi bật gợi ý AI): gõ liền không dấu rồi bấm Dấu cách, AI tự thay cụm bằng phương án đầu nếu đủ chắc; danh sách chọn bằng phím số không hiện nữa. Bấm Backspace ngay sau đó: chữ trở lại như đã gõ, VIMEK ghi "rút lại" vào lịch sử cá nhân, và chữ bạn gõ lại được học như một lần sửa (cơ chế học sẵn có của VIMEK). Cụm đã bị rút lại không tự đổi lần nữa. **Mức thận trọng** 0-10 (Gõ phím > Gợi ý dấu bằng AI, mặc định 5; 0 = danh sách như trước) là khoảng cách điểm tối thiểu giữa phương án đầu và phương án khác; cụm bạn từng chọn cần ít hơn. Đo trên 2.402 cụm 1-4 từ từ UD Vietnamese-VTB: mức 1 tự đổi 94% số cụm, đúng 84%; mức 5 tự đổi 75%, đúng 93%; mức 10 tự đổi 46%, đúng 99%. Nếu AI chưa trả lời kịp khi bấm Dấu cách (chờ tối đa 150 ms), kết quả vẫn được áp dụng khi tới nếu bạn chưa gõ tiếp.
- **Lật lại 1 tiếng** (chế độ AI tự thêm dấu): khi gõ từng tiếng có dấu cách, tiếng mà AI để nguyên vì chưa chắc được đọc lại cùng tiếng ngay sau (`ket noi` → `kết nối`); AI hỏi cả hai ngay trong lúc bạn gõ tiếng sau. Việc sửa lại tiếng trước cần chắc hơn một bậc. Đo trên 2.251 tiếng gõ từng tiếng ở mức 5: đúng 66,5% → 80,9%, sai 5,6% → 7,2%, để nguyên không dấu 27,9% → 12,0%. Backspace ngay sau đó trả lại cả hai như đã gõ.
- Model gợi ý chạy 1 luồng thay vì 4: đầu vào chỉ vài ký tự nên chia luồng tốn hơn lợi (300 cụm, 2 nhân: trung vị 51 ms thay vì 217 ms; kết quả giống hệt).
- **Đọc lại cả vế** (chế độ AI tự thêm dấu, bật sẵn, có công tắc trong Gõ phím > Gợi ý dấu bằng AI): khi bấm Dấu cách sau dấu chấm, phẩy, chấm phẩy, hai chấm, chấm hỏi hoặc chấm than, AI đọc lại mọi chữ trên màn hình từ dấu câu trước, kể cả chữ bạn tự gõ dấu hay đã sửa tay (đọc phần chữ đã bỏ dấu), và thay nếu chắc hơn một bậc. Vế dài: từ chữ thứ 16, mỗi Dấu cách đọc lại 16 chữ gần nhất cho đến dấu câu tiếp theo. Backspace ngay sau đó trả lại như trước. Gõ từng tiếng (2.251 tiếng, mức 5, cùng với lật lại 1 tiếng): đúng 80,7% → 84,6%, sai 7,2% → 6,3%, để nguyên 12,2% → 9,1%; lật lại 2-3 tiếng thay vì 1 chỉ thêm khoảng 1 điểm đúng và 0,4 điểm sai.
- **Giảm RAM của AI gợi ý khoảng một nửa** (đo trên 300 cụm: 828 MB → 405 MB trên Linux; gợi ý và điểm số giống hệt từng dòng): bảng cụm từ (`collocations.bin`, 450.000 cặp) lưu mỗi từ một lần và đánh số thay vì hai chuỗi riêng cho mỗi cặp trong năm bảng (417 MB → khoảng 100 MB); ONNX Runtime không giữ kế hoạch bộ nhớ cho từng độ dài đầu vào (−50 MB khi gõ); trên Linux/Android, bộ nhớ dùng lúc đọc JSON được trả lại hệ thống sau khi nạp (−70 MB).
- Build trên bản fork: workflow tải gói mô hình từ repo gốc (`SUGGEST_MODELS_REPO`), vẫn kiểm tra SHA-256.

## 1.15.0 (2026-12-05)

- Tích hợp **Continual Evolution v2** & định dạng **`VMCL v4`** (`collocations.bin` đồng bộ với `OmniIME v8`, bảo toàn bảng xác suất Kneser-Ney / `b_prior` / `plain_hash_stats` và bổ sung ID ảo OOV `ext_vocab` mở từ vựng ngoài kho):
  - Học 1-shot và tự sửa sai cục bộ trong `vimek-core` & `vimek-onnx` (`record_override`, `retract_choice`, đồng bộ từ vựng OOV chuẩn hóa NFC qua hỗn hợp Dirichlet, tiêm ứng viên ghim trước beam mà không phá dấu câu cuối cụm).
  - Nâng cấp thống kê ẩn danh **Schema 2** (`vimek-insights` + `vimek-windows`, cập nhật `TERMS_VERSION = 2`) tính đa dạng người dùng `N_eff` với lọc sybil/tai nạn, kết hợp bộ điều phối thích ứng `auto-cycle` trong `vi-restore-llm`.

## 1.14.0 (2026-12-05)

- Nâng cấp bộ gợi ý AI lên **OmniIME v8** (`suggest-models-7`: `ds-boundary-v5` F1 `99.47%` gỡ ràng buộc âm đầu giả `gi-` và chặn tách nhầm nguyên âm đôi, `ds-tagger-v8-sfcrf` 12 tầng với `SF-CRF` `sf_rank=16` + curriculum 5 góc nhìn bổ sung cụm ngắn độc lập `short_span`, và `ds-syllable-lm-v8` 6 tầng / `max_len=128` / 32k từ vựng kèm bảng thống kê nhị phân `collocations.bin` định dạng `VMCL v3` tích hợp xác suất hậu nghiệm thực nghiệm Kneser-Ney + cân bằng đa tầng `b_prior` + neo tỷ lệ chữ cái chỉ định `[A-Z]` theo kho chuẩn, đóng gói INT8 ~92 MB) đồng bộ tuyệt đối `1:1` trong lõi Rust `vimek-onnx` hoàn toàn không gắn cứng danh sách từ:
  - Mở rộng giải mã mạng âm tiết theo cực đại biên Viterbi hai chiều kết hợp tìm kiếm `A*` có hạn ngạch tiền tố, lọc giao thoa tích Đề-các hai âm tiết và giữ nguyên dấu câu cuối cụm (`?!.,;:`) để bao phủ tự nhiên cả cụm danh/động từ cụ thể đời thường, câu hỏi cảm thán ngắn (`muitoi?` → `múi tỏi?`, `toichua?` → `tội chưa?`), cụm đa nghĩa hai chế độ (`daden` → `đã đến` / `da đen`, `camonvidaden` → `cảm ơn vì đã đến` / `cảm ơn vì da đen`, `cungco` → `củng cố`), danh từ chỉ định đơn và đối xứng (`conga` → `cổng a`, `divaoconga` → `đi vào cổng a`, `congacanhcongb` → `cổng a cạnh cổng b`), lẫn câu dài pha tiếng Anh hoặc nuốt phụ âm đôi (`vietiep` → `viết tiếp`, `captionayduocvietmakhongcantelexhayvni` → `caption này được viết mà không cần telex hay vni`).
  - Cải thiện vượt bậc trên tập đoạn văn ngoài miền `external` (`14,000` câu: `EM@1 = 68.41%`, `+4.33%` so với v7; `EM@3 = 75.41%`, `+4.69%`; `word_acc = 97.84%`, `CER = 0.77%`), đạt `EM@1 = 84.8%` (`elastic_recall = 92.4%`) trên cụm gõ có ngữ cảnh, `EM@1 = 81.0%` (`elastic_recall = 91.0%`) trên cụm pha tiếng Anh & danh từ chỉ định, và nâng cấp chấm điểm lịch sử cá nhân cục bộ theo độ phủ tiền tố/hậu tố con.

## 1.13.0 (2026-12-05)

- Nâng cấp bộ gợi ý AI lên **OmniIME v7** (`suggest-models-6`: `ds-boundary-v4` F1 `99.50%`, `ds-tagger-v7-sfcrf` 12 tầng kết hợp trường ngẫu nhiên song tuyến cấp âm tiết `SF-CRF` `sf_rank=16` + đầu dự đoán viết hoa danh từ chỉ định đạt độ chính xác ký tự `98.13%`, và `ds-syllable-lm-v7` 6 tầng / `max_len=128` / 32k từ vựng giữ chữ cái chỉ định `[A-Z]` cùng bảng kết hợp từ nhị phân `collocations.bin` thế hệ `VMCL v2`, đóng gói lai INT8/FP16 ~85 MB) đồng bộ `1:1` trong lõi Rust `vimek-onnx` hoàn toàn không hardcode danh sách từ:
  - Giải quyết đồng thời các tổ hợp đa nghĩa hai chế độ ngữ cảnh (`daden` → `đã đến`, `camonvidaden` → `cảm ơn vì đã đến`, `cungco` → `củng cố`), tách và định danh chính xác chữ cái sau danh từ đơn lẫn song song (`conga` → `cổng a`, `divaoconga` → `đi vào cổng a`, `congacanhcongb` → `cổng a cạnh cổng b`), cùng khôi phục câu dài pha tiếng Anh hoặc nuốt phụ âm ranh giới (`vietiep` → `viết tiếp`, `captionayduocvietmakhongcantelexhayvni` → `caption này được viết mà không cần telex hay vni`).
  - Đạt `EM@1 = 83.6%` (`elastic_recall = 92.4%`) trên cụm gõ theo ngữ cảnh, `EM@1 = 80.3%` (`elastic_recall = 91.7%`) trên cụm pha tiếng Anh & danh từ chỉ định, và `EM@1 = 68.22%` (`word_acc = 97.59%`, `CER = 0.86%`) trên toàn đoạn văn bản dài không khoảng trắng, đồng thời chạy suy luận batch đơn lần trong `vimek-onnx`.

## 1.12.1 (2026-12-05)

- Sửa: cửa sổ Bảng điều khiển chỉ hiện một khung đen trên máy không có driver OpenGL dùng được (card màn hình chưa cài driver, máy ảo, Remote Desktop). Cửa sổ giờ vẽ bằng DirectX 12 (tự dùng bộ vẽ phần mềm của Windows khi không có GPU), lùi về OpenGL nếu DirectX 12 không chạy, và báo lỗi bằng hộp thoại thay vì thoát im lặng khi cả hai đều không được.

## 1.12.0 (2026-12-04)

- Nâng cấp bộ gợi ý AI lên **OmniIME v6** (`suggest-models-5`: `ds-boundary-v3`, `ds-tagger-v3-crf` và mô hình ngôn ngữ âm tiết chưng cất tri thức `ds-syllable-lm-v6` 5 tầng / 32k từ vựng kèm bảng kết hợp từ `collocations.bin` trích xuất toàn kho dữ liệu, lượng tử hóa lai INT8/FP16 gọn nhẹ ~83 MB) và làm mới lõi suy luận `vimek-onnx` hoàn toàn không hardcode danh sách từ:
  - Khôi phục tự nhiên các từ ghép phụ thuộc âm vị (`cungco` → `củng cố`, `phapphong` → `phấp phỏng`), cụm nhãn đối xứng trên mọi danh từ (`congacanhcongb` → `cổng a cạnh cổng b`, `truongacanhtruongb` → `trường a cạnh trường b`), câu dài pha tiếng Anh bị nuốt phụ âm đôi ở ranh giới từ (`captionayduocvietmakhongcantelexhayvni` → `caption này được viết mà không cần telex hay vni`), cùng đầy đủ từ vựng hội thoại không kiểm duyệt, phương ngữ Nam Bộ (`zậy`, `trển`, `bển`), âm tiết `qu + y` (`quỳnh`, `quýt`) và viết tắt (`đc`, `đm`, `sđt`).
  - Rút ngắn độ trễ gợi ý CPU trung vị xuống ~11–15 ms trên 4 luồng và giữ đồng bộ thứ tự ứng viên 1:1 giữa Rust `vimek-onnx` với nhánh huấn luyện Python.
- Sửa: giữ nguyên các từ viết tắt chỉ có phụ âm bắt đầu bằng `đ` hoặc có dấu phụ âm (như `ddc` → `đc`, `ddk` → `đk`, `ddt` → `đt`, `dds` → `đs`) khi đang bật kiểm tra chính tả thay vì tự khôi phục về dạng gốc; từ sai chính tả có nguyên âm vẫn khôi phục bình thường.
- Sửa: khắc phục trường hợp thanh địa chỉ trình duyệt vẫn lặp chữ (`mú` → `muú`, `mussic` → `muusic`) khi UIA thiếu `TextPattern`/đang rỗng hoặc tiêu điểm mới chuyển vào thanh địa chỉ sau khi bấm chuột, Alt+Tab, mở tab mới hay nhấn `Ctrl+L`.

## 1.11.0 (2026-12-04)

- Thêm bản **VIMEK đầy đủ tính năng cho macOS** (`crates/vimek-macos`, `crates/vimek-macos-ime`) chia sẻ chung lõi gõ `vimek-core`, gợi ý AI `vimek-onnx`, thống kê ẩn danh `vimek-insights` và Bảng điều khiển 6 trang (`crates/vimek-desktop`) với Windows:
  - Hỗ trợ song song hai chế độ: móc phím toàn cục `CGEventTap` làm mặc định (biểu tượng V/E trên thanh menu, phím chuyển `Control + Option` / `Control + Shift` / tuỳ chỉnh, chế độ Game, nhớ chế độ theo ứng dụng, danh sách ứng dụng luôn gõ tiếng Anh có chọn trực tiếp `.app`, sửa lỗi tự hoàn thành thanh địa chỉ Safari/Chrome/Edge/Arc/Firefox và Spotlight/Raycast, chỉ gõ khi dùng bàn phím tiếng Anh) cùng tuỳ chọn tích hợp **InputMethodKit** chuẩn macOS (`VIMEK-IME.app` cài vào `~/Library/Input Methods/` không cần quyền quản trị, gạch chân từ đang gõ, lấy toạ độ con trỏ trực tiếp, tự lùi về móc phím).
  - Gợi ý dấu AI chạy cục bộ qua ONNX Runtime (`libonnxruntime.dylib`, kèm sẵn trên bản Apple Silicon `arm64`) với cửa sổ ứng viên nổi `NSPanel` không cướp tiêu điểm, hỗ trợ bấm chuột / `1–5` / `F1–F5` / `PgUp` / `PgDn` / `Esc`, học thói quen trên máy và chặn tuyệt đối ở ô mật khẩu (`IsSecureEventInputEnabled` + `AXSecureTextField`) cùng dấu nhắc mật khẩu trong terminal.
  - Khởi động cùng macOS qua LaunchAgent, chia sẻ thống kê ẩn danh mã hoá cục bộ bằng khoá Keychain + CommonCrypto, tự cập nhật từ GitHub Releases kiểm tra SHA-256, cùng script build/đóng gói `.dmg` & `.zip` tách riêng `arm64` và `x64` (tạm kích hoạt CI macOS thủ công qua `workflow_dispatch` trước khi phát hành gói macOS chính thức).

## 1.10.1 (2026-12-04)

- Sửa: củng cố cơ chế nhận diện thanh địa chỉ trình duyệt (giữ nguyên ngữ cảnh trang web khi dùng `Ctrl+L`/`Ctrl+E`/`Ctrl+K` trong trình soạn thảo, không xoá nhầm giữa URL khi thiếu thông tin con trỏ UIA, và tránh dò UIA thừa khi không bật sửa lỗi trình duyệt).
- Sửa: TSF IME (`VIMEK-IME64.dll` / `VIMEK-IME32.dll`) giờ chấp nhận kết nối Named Pipe từ các bản đóng gói `VIMEK64.exe` và `VIMEK32.exe` (thay vì chỉ `VIMEK.exe`), đồng thời loại trừ `VIMEK64.exe` / `VIMEK32.exe` cùng `VIMEK.exe` trong chia sẻ thống kê sử dụng ẩn danh.

## 1.10.0 (2026-12-04)

- Sửa: gõ trên thanh địa chỉ trình duyệt (Chrome, Edge, Brave, Firefox…) bị lặp chữ khi có gợi ý tự hoàn thành (như `dd` thành `dđ`), thay thế cách chèn ký tự ẩn trước đây bằng xoá phần gợi ý được chọn đúng ngữ cảnh thanh địa chỉ để không ảnh hưởng tới các ô nhập liệu trên trang web.
- Gói Windows x64 và quy trình đóng gói tự động giờ kèm sẵn bộ trọng số gợi ý AI thế hệ mới **OmniIME v5 Max** (`suggest-models-4`: `ds-boundary-v3` nhận biết ngữ cảnh có dấu và viết tắt thông dụng, `ds-tagger-v3-crf` 12 tầng kèm ma trận chuyển tiếp nội âm tiết CRF $30 \times 30$, và mô hình ngôn ngữ âm tiết `ds-syllable-lm-v5` 8 tầng / 32k từ vựng hội thoại đa lĩnh vực kèm token `<mid>`), cải thiện rõ độ chính xác tách từ, gắn dấu cho các cụm đa nghĩa (`dùng ở đây` / `đứng ở đấy`) lẫn văn phong chat hàng ngày.

## 1.9.1 (2026-12-04)

- Sửa: nút **Chuyển sang VIMEK IME** báo lỗi `0x80070057` (`E_INVALIDARG`) khi kích hoạt hồ sơ TSF mà thiếu cờ phạm vi phiên (`TF_IPPMF_FORSESSION`).
- Sửa: tránh hiện lại bảng gợi ý AI cũ khi lật trang sau lúc bảng đã ẩn hoặc ngữ cảnh gõ đã thay đổi.

## 1.9.0 (2026-12-04)

- Thêm tuỳ chọn **Kiểu Telex** (`Telex`, `Telex đơn giản 1`, `Telex đơn giản 2`) ngay dưới mục Kiểu gõ trong **Cài đặt > Chung** và menu khay hệ thống khi đang chọn `Telex` hoặc `Telex + AI` (giữ nguyên biến thể đã chọn khi bật/tắt AI).
- Sửa: trong kiểu gõ Telex chuẩn, bấm hai lần liên tiếp phím ngoặc (`[[`, `]]`, `{{`, `}}`) giờ trả lại đúng một ký tự ngoặc gốc (`[`, `]`, `{`, `}`) thay vì xoá ký tự thừa, đồng thời hỗ trợ gõ tiếp bình thường (`[[[` → `[[`).
- Chuyển mã tệp: mục **Cài đặt > Chuyển mã** bổ sung chuyển mã trực tiếp tệp văn bản (`.txt`, `.rtf`, `.csv`, `.srt`, `.md`, `.html`…), hỗ trợ kéo thả tệp vào cửa sổ, nhận dạng UTF-8/UTF-16 và các bảng mã TCVN3, VNI Windows, CP1258, giữ nguyên định dạng RTF và cho phép lưu kết quả thành tệp.
- Gõ tắt: hỗ trợ nhập tệp gõ tắt từ **EVKey**, **UniKey**, **OpenKey**, **GoTiengViet** và danh sách `tắt=nội dung` (tự nhận dạng định dạng và mã hoá UTF-8/UTF-16), đồng thời mở rộng gõ tắt cho cả chữ tắt chứa ký tự đặc biệt và chữ số (như `/-`, `/wb`, `/in41`, `/cta1`).
- Nâng cấp toàn diện bộ gợi ý AI thế hệ mới (OmniIME v5) và thanh ứng viên co giãn thông minh:
  - Huấn luyện bộ model hội thoại mới trên văn bản đa lĩnh vực kết hợp bình luận thực tế (giữ nguyên từ lóng, từ mượn và viết tắt chat như `ko`, `đc`, `vs`, `ok`, `ib`, `rep`...), bổ sung nhận diện ngữ cảnh có dấu, ma trận chuyển tiếp nội âm tiết CRF $30 \times 30$, chuẩn hóa biên xác suất IPF, token giữa câu `<mid>`, tỉa nhánh phân đoạn nhanh và bộ xếp hạng đa đặc trưng phát hiện mắt xích yếu.
  - Danh sách ứng viên co giãn động `0..32` ứng viên theo độ mơ hồ thực tế (tự động ẩn gợi ý rác khi câu đã rõ nghĩa như `xinchao` → chỉ hiện `xin chào`, ẩn hoàn toàn trên từ tiếng Anh/chuỗi vô nghĩa, và mở rộng nhiều trang cho các âm tiết/cụm đa nghĩa như `dung`, `dungoday`). Khi có nhiều hơn 5 gợi ý, dùng phím `PgDn` / `PgUp` để lật trang trực tiếp trên thanh gợi ý.
  - Học thói quen gõ liên tục ngay trên máy (**Cài đặt > Chung > Học thói quen gõ trên máy**, bật mặc định khi dùng gợi ý AI): kết hợp học mạnh khi chọn ứng viên (kèm hạ trọng số ứng viên đầu bị bỏ qua) và học nhẹ từ vựng/cụm 2–3 từ có dấu người dùng gõ xong, lưu cục bộ tại `%LOCALAPPDATA%\VIMEK\suggest-history.json` và tự động chặn tuyệt đối ở ô mật khẩu lẫn cửa sổ terminal.

## 1.8.0 (2026-12-04)

- Tuỳ chọn tích hợp **IME (Windows Text Services Framework — TSF)** trong **Cài đặt > Gõ phím > Tích hợp IME (TSF)** (`VIMEK-IME64.dll` và `VIMEK-IME32.dll` cho WOW64), vẫn giữ bộ gõ móc phím chuẩn làm mặc định:
  - Hỗ trợ soạn thảo trực tiếp tại con trỏ (gạch chân từ đang gõ tuỳ chọn) và giao tiếp qua Named Pipe theo phiên với `VIMEK.exe`.
  - Lấy chính xác vị trí ô gõ / con trỏ trong ứng dụng và khung chat game hỗ trợ IME/IMM32 (`GetTextExt`, `ImmGetCandidateWindow`, `ImmGetCompositionWindow`) để đặt và di chuyển bảng gợi ý AI bám sát ô nhập liệu.
  - Tự động nhường phím khi TSF đang gắn vào ứng dụng hiện tại và tự lùi về bộ gõ thường nếu ứng dụng UWP/AppContainer hoặc game anti-cheat chặn DLL chưa ký số (hiển thị trạng thái ký số và hướng dẫn rõ ràng trong Bảng điều khiển).
- Sửa: gợi ý AI vẫn hiện khi gõ mật khẩu trong terminal (như Windows Terminal, PowerShell, CMD hoặc terminal tích hợp trong IDE). VIMEK giờ nhận diện terminal qua UI Automation, chặn ngay khi thấy dấu nhắc mật khẩu (kể cả khi chữ gõ được hiển thị lại sau dấu nhắc như `Password: ...`), khi chữ bị ẩn/che thành `*`/`•` hoặc không đọc được từ terminal, đồng thời chỉ hiện gợi ý khi xác nhận được chữ vừa gõ thực sự hiển thị bình thường; chia sẻ dữ liệu ẩn danh cũng không thu thập trong terminal vì dấu nhắc mật khẩu có thể xuất hiện trễ sau khi bấm Enter.
- Trang web giới thiệu: dựng sẵn hai phiên bản tĩnh song ngữ (tiếng Việt tại `/` và tiếng Anh tại `/en/`, cùng trang quyền riêng tư tương ứng), bổ sung phần tính năng đầy đủ (chế độ Game W/A/S/D, kiểm tra chính tả, đa bảng mã, gõ tắt), mục hỏi đáp (FAQ) và siêu dữ liệu SEO (`sitemap.xml`, `robots.txt`, `llms.txt`, JSON-LD, ảnh xem trước Open Graph).

## 1.7.2 (2026-12-03)

- Sửa: trong game, thỉnh thoảng phím W bị "kẹt": bấm W ra `w` thay vì `ư`, khung chat bị coi là đã đóng, phải Alt+Tab ra vào mới hết. VIMEK giờ hỏi Windows xem phím có thật đang được giữ không, nên một lần nhả phím bị lỡ không còn làm kẹt phím đó nữa.
- Sửa: gợi ý AI trong game hiện chậm. VIMEK không còn hỏi game qua UI Automation (game trả lời rất chậm hoặc không trả lời), nên gợi ý hiện ngay khi model có kết quả.

## 1.7.1 (2026-12-03)

- Sửa: trên máy thiếu Microsoft Visual C++ Redistributable (x64) hoặc có bản quá cũ, gợi ý AI không bao giờ hiện dù bảng điều khiển vẫn báo "Sẵn sàng". Gói x64 giờ kèm sẵn các tệp Visual C++ mà ONNX Runtime cần (`msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, `vcruntime140_1.dll`) cạnh VIMEK, nên không phải tự cài nữa. Khi model vẫn không chạy được, mục "Trạng thái" hiện "Lỗi" kèm lý do thay vì "Sẵn sàng".

## 1.7.0 (2026-12-03)

- Kiểu gõ gộp lại thành năm lựa chọn, ở Cài đặt > Chung và menu khay: AI, Telex + AI, VNI + AI, Telex, VNI. Kiểu gõ "AI" mới cho gõ không dấu như bàn phím tiếng Anh, AI gợi ý chữ có dấu (`xinchao` → `xin chào`, phím 1-5 chọn). Công tắc "Gợi ý dấu bằng AI" riêng được bỏ vì đã nằm trong kiểu gõ; cài đặt cũ vẫn đọc được (đang bật gợi ý thì hiện là Telex + AI hoặc VNI + AI). Simple Telex 1 và 2 không còn trong danh sách; ai đang dùng vẫn gõ như cũ cho đến khi chọn kiểu khác.
- Sửa: trong League of Legends và các game MOBA, bấm chuột phải để di chuyển lúc đang chat làm VIMEK tưởng chat đã đóng, nên gợi ý AI không hiện và trạng thái chat bị đảo sau khi gửi tin. Giờ chỉ bấm chuột trái mới coi là rời khung chat.

## 1.6.0 (2026-12-03)

- Chế độ game (Cài đặt > Ứng dụng > Chế độ game): bật sẵn cho các game phổ biến (League of Legends, Valorant, CS2, Dota 2, PUBG, Fortnite, Genshin Impact, FC Online, Đột Kích, Roblox…; tắt được bằng công tắc "Tự nhận các game phổ biến"), game khác thì thêm tên tệp (ví dụ `game.exe`) vào danh sách. Trong game, phím chữ bạn bấm luôn đến thẳng game nên W/A/S/D di chuyển bình thường, còn VIMEK sửa chữ ngay sau phím nên khung chat trong game vẫn gõ tiếng Việt như cũ (`w` → `ư`, `dduwowngf` → `đường`). Giữ phím để chạy hay bấm Esc thì phím đi thẳng, không bị đổi chữ. Gợi ý AI chạy trong khung chat của game: VIMEK coi chat là đang mở sau khi bấm Enter (hoặc `/` như trong Roblox, Minecraft), và đóng khi bấm Enter gửi tin, Esc, bấm chuột hoặc giữ phím; lúc đang chơi không có gợi ý nên các phím số vẫn của game. Bảng gợi ý hiện cạnh con trỏ chuột; game chạy toàn màn hình độc quyền (Fullscreen) có thể che mất bảng, khi đó hãy chọn chế độ Không viền (Borderless) hoặc Cửa sổ.

## 1.5.0 (2026-12-03)

- Gợi ý AI hỗ trợ kiểu gõ VNI với bảng mã Unicode: F1–F5 chọn gợi ý, các phím số vẫn dùng để gõ dấu như bình thường. Bảng gợi ý hiển thị phím chọn tương ứng; Telex tiếp tục dùng phím 1–5.

## 1.4.0 (2026-12-03)

- Tự cập nhật: VIMEK kiểm tra GitHub mỗi ngày một lần, có bản mới thì báo ở khay hệ thống và trong Cài đặt > Thông tin. Bấm "Cập nhật ngay" là VIMEK tải gói, kiểm tra SHA-256, thay file rồi tự mở lại; có lỗi thì giữ nguyên bản cũ. Tắt việc kiểm tra bằng công tắc "Tự kiểm tra bản mới mỗi ngày".
- Model gợi ý AI chuyển sang giấy phép PolyForm Noncommercial 1.0.0 (chỉ dùng cho mục đích phi thương mại), giống mã nguồn VIMEK; kèm ghi nguồn dữ liệu huấn luyện WanJuan-Vietnamese (CC BY 4.0). Bản model đã nhận trước đây theo MIT vẫn giữ MIT. Tệp giấy phép trong gói đổi tên thành `suggest/licenses/vimek-models.txt`.

## 1.3.0 (2026-12-03)

- Chia sẻ dữ liệu ẩn danh (tự chọn) để cải thiện gợi ý AI. Khi bật gợi ý AI, VIMEK hỏi bạn có muốn chia sẻ không; mặc định là không. Nếu đồng ý, VIMEK đếm trên máy từ và cụm từ hay dùng, lỗi gõ hay sửa, gợi ý bạn chọn và thói quen gõ, rồi mỗi ngày gửi một gói thống kê. Không bao giờ gửi đoạn văn bạn gõ, mật khẩu, số, email, địa chỉ web hay tên ứng dụng. Trong Cài đặt > Chung có thêm mục "Chia sẻ dữ liệu ẩn danh" để bật hoặc tắt, xem gói sắp gửi và xoá dữ liệu đã gửi. Chi tiết: [docs/data-sharing.md](docs/data-sharing.md) và [chính sách quyền riêng tư](https://dinhgia2106.github.io/VIMEK/privacy.html).

## 1.2.0 (2026-12-03)

- Gói x64 không còn kèm server gợi ý bằng Python: gợi ý chỉ chạy ngay trong VIMEK (Rust + ONNX Runtime). Gói nhỏ hơn, không còn Python, NumPy hay PyInstaller.
- Bảng điều khiển cho biết gợi ý AI có chạy được không: "Sẵn sàng", hoặc tên các tệp model/ONNX Runtime bị thiếu cạnh VIMEK; bản x86 ghi rõ là không kèm model.
- Gợi ý AI không chạy trong ô nhập mật khẩu: những gì gõ vào đó không được gửi cho model, không hiện gợi ý và không được ghi vào lịch sử học. Ô mật khẩu Win32 được nhận ra ngay khi gõ; ô mật khẩu trong trình duyệt và ứng dụng hiện đại được nhận ra qua UI Automation.

## 1.1.1 (2026-12-03)

- Gợi ý AI: dấu câu gõ liền trong cụm không còn làm mất cụm: `xinchao,toilaGia` → `xin chào, tôi là Gia` (model tự thêm dấu cách sau dấu câu và giữ chữ hoa).

## 1.1.0 (2026-12-03)

- Gợi ý AI: chọn một gợi ý xong VIMEK tự gõ thêm dấu cách để gõ tiếp; nếu phím ngay sau đó là dấu câu (`.` `,` `;` `:` `!` `?` `)`…) thì dấu câu thay vào chỗ dấu cách đó (`xin chào.` thay vì `xin chào .`). Lỡ bấm Space ngay sau khi chọn thì không bị thành hai dấu cách.
- Gợi ý AI: "Việt Nam" được viết hoa trong ô gợi ý và khi gõ vào (`yeuvietnam` → `yêu Việt Nam`).
- Gợi ý AI: sửa lỗi model nhận chữ `w` thành `ww`. Với Telex, `w` đứng đầu là `ư` nên muốn có chữ `w` phải gõ `ww`; nay model đọc đúng chữ trên màn hình khi cụm chưa có dấu.

## 1.0.0 (2026-12-03)

- Gợi ý dấu bằng AI chạy thẳng trong VIMEK (Rust + ONNX Runtime 1.24), không cần server Python: gõ liền không dấu, không cách (`xinchao` → `xin chào`, `homnaytroidepqua` → `hôm nay trời đẹp quá`), mỗi gợi ý vài chục mili giây. Bản x64 kèm ONNX Runtime và bộ model OmniIME mới (boundary v2, tagger large, mô hình ngôn ngữ âm tiết); server Python đi kèm chỉ còn là đường dự phòng khi backend native không khởi động được.
- Bộ model gợi ý mới thay cho bộ cũ (`suggest-models-2`). Gói x64 lớn hơn vì có thêm mô hình ngôn ngữ và ONNX Runtime.
- Phiên bản 1.0.0: từ bản này VIMEK tăng số theo SemVer cho bản ổn định (xem CONTRIBUTING).

## 0.3.0 (2026-12-02)

- Windows: VIMEK được viết lại hoàn toàn bằng Rust, độc lập, không còn dùng mã nguồn OpenKey. Engine gõ mới (`crates/vimek-core`) được viết từ quy tắc chính tả tiếng Việt và [đặc tả hành vi](docs/spec/engine.md), không dịch từ mã nguồn khác.
- Windows: một tệp `VIMEK.exe` duy nhất. Phần chạy thường trú (hook bàn phím, khay hệ thống) rất nhẹ; bảng điều khiển là cửa sổ riêng, mở khi cần.
- Windows: bảng điều khiển mới, thống nhất, theo giao diện sáng/tối của hệ thống, gồm các trang Chung, Gõ phím, Gõ tắt, Chuyển mã, Ứng dụng, Thông tin. Bỏ các hộp thoại cũ Nâng cao, Gõ tắt, Chuyển mã, Giới thiệu.
- Gõ: Telex, VNI, Simple Telex 1 và 2; bỏ dấu tự do; kiểm tra chính tả và tự khôi phục phím khi gõ tiếng Anh (`windows`, `what`…); đặt dấu kiểu cũ hoặc mới; Quick Telex, phụ âm đầu/cuối nhanh; tự viết hoa đầu câu; Esc khôi phục chữ vừa gõ; Backspace qua dấu cách sửa tiếp được từ trước đó.
- Bảng mã: Unicode, Unicode tổ hợp, CP1258, TCVN3, VNI Windows; chuyển mã thêm VIQR, đổi hoa thường và bỏ dấu. Phím tắt chuyển mã clipboard.
- Gõ tắt với nhập/xuất tệp văn bản; danh sách ứng dụng luôn gõ tiếng Anh; nhớ chế độ theo ứng dụng; phím chuyển Ctrl+Alt, Ctrl+Shift hoặc tuỳ chỉnh.
- Cài đặt lưu ở `%APPDATA%\VIMEK\settings.json`. Tệp hỏng được giữ lại thành `settings.json.bak`. Cài đặt của bản 0.2 không được chuyển sang.
- VIMEK chỉ còn bản Windows: ngừng bản macOS và Linux, gỡ khỏi mã nguồn, CI và website.
- Toàn bộ dự án chuyển sang giấy phép PolyForm Noncommercial 1.0.0 (công khai mã nguồn, chỉ dùng cho mục đích phi thương mại); không còn mã OpenKey nên không còn GPL-3.0.

## 0.2.0 (2026-11-26)

- Windows x64: kèm sẵn server gợi ý dấu bằng AI (thư mục `suggest`). VIMEK tự chạy server khi bật Gợi ý dấu bằng AI và tắt khi tắt gợi ý hoặc thoát; không cần cài Python hay tự chạy vi-restore-llm. Model chạy trên máy bằng onnxruntime. Nếu cổng 8765 đã có server, VIMEK dùng server đó. Bản x86 chưa có server kèm theo.
- Đánh số phiên bản theo SemVer thay cho chuỗi `0.1.0-alpha.N`: thêm tính năng tăng số giữa, chỉ sửa lỗi tăng số cuối (xem CONTRIBUTING).

## 0.1.0-alpha.13

- Space không còn tự nhận gợi ý số 1: chỉ gõ dấu cách; chọn gợi ý bằng phím 1-5.
- Gợi ý dấu bằng AI nhận cả cụm gõ liền không dấu cách (`homnaytroidepqua` -> `hôm nay trời đẹp quá`): server tách từ rồi thêm dấu, phím số thay cả cụm. VIMEK gửi kèm các phím đã bấm vì engine Telex có thể hiểu nhầm chữ trong cụm gõ liền là dấu.

## 0.1.0-alpha.12

- Gợi ý dấu bằng AI chỉ áp dụng cho từ đang gõ (từ đầu câu hoặc sau dấu cách); các từ trước không bị sửa, và từ đã gõ dấu bằng Telex không được gợi ý.
- Ô gợi ý tìm vị trí con trỏ qua UI Automation trước (trình duyệt, Office), việc tìm chạy ở luồng nền.
- Khuyến nghị model `ds-tagger-prefix` cho chế độ này.

## 0.1.0-alpha.11

- Windows: thêm nút bật/tắt Gợi ý dấu bằng AI (thử nghiệm) ngay trên bảng điều khiển, dưới Phím chuyển Việt/Anh; vẫn có trong menu tray.
- Website: ảnh bảng điều khiển mới và giới thiệu gợi ý dấu bằng AI.

## 0.1.0-alpha.10

- Windows: thêm gợi ý dấu bằng AI (thử nghiệm, tắt mặc định), chạy song song với Telex: Space nhận gợi ý 1, phím 1-5 chọn gợi ý, Esc giữ chữ đã gõ. Model chạy ở server cục bộ của vi-restore-llm.

## 0.1.0-alpha.9

- Tăng chiều cao chữ V/E ở tray Windows khoảng 42%, giữ viền trắng và nền trong suốt.
- Mặc định dùng một chế độ Việt/Anh chung cho các ứng dụng trên Windows; vẫn có thể bật nhớ chế độ riêng trong Nâng cao.
- Thêm chế độ chẩn đoán trạng thái gõ và cập nhật tray, không ghi nội dung phím gõ.

## 0.1.0-alpha.8

- Giới hạn thời gian chờ IME trên Windows; xử lý phím chuyển Việt/Anh trước khi hỏi trạng thái IME của ứng dụng.
- Đưa cập nhật cửa sổ và lưu chế độ ra khỏi callback bàn phím; gộp các yêu cầu cập nhật tray liên tiếp và gửi lại trạng thái sau khi đổi chế độ.
- Không áp dụng mẹo sửa gợi ý trình duyệt cho cửa sổ Unity, gồm Goose Goose Duck.
- Xử lý phím thật có thông tin bổ sung từ driver bàn phím; bỏ qua các sự kiện phím được phần mềm gửi vào.

## 0.1.0-alpha.7

- Sửa đồng bộ chế độ Việt/Anh và biểu tượng tray trên Windows; thử lại khi Shell chưa sẵn sàng và khôi phục từ trạng thái hiện tại khi Explorer khởi động lại.
- Đưa cập nhật tray ra khỏi callback bàn phím để phím chuyển không phải chờ Explorer.
- Sửa nhớ chế độ theo ứng dụng lấy nhầm bit bảng mã; giữ chế độ khi taskbar hoặc cửa sổ VIMEK nhận focus.

## 0.1.0-alpha.6

- Thêm bản Linux với engine IBus, Unicode, Telex, VNI và hai biến thể Simple Telex.
- Giao diện cài đặt GTK theo sáng/tối hệ thống, biểu tượng V/E viền mảnh, lựa chọn Ctrl+Alt hoặc Ctrl+Shift và âm thanh khi chuyển chế độ.
- Giữ riêng trạng thái ô nhập liệu, xử lý preedit và Backspace, giữ chữ khi đổi focus và bỏ qua trường mật khẩu.
- Thêm gói `.deb` amd64, hướng dẫn Linux, kiểm thử IBus/GTK và nút tải trên website.

## 0.1.0-alpha.5

- Thu gọn bảng điều khiển trên Windows và macOS: bỏ tên ngôn ngữ lặp lại ở đầu cửa sổ, đưa biểu tượng V/E viền mảnh sang bên phải, cùng hàng với VIMEK.

## 0.1.0-alpha.4

- Bấm nút phím chuyển trên Windows để đổi giữa Ctrl+Alt và Ctrl+Shift, áp dụng ngay và giữ lựa chọn âm thanh.
- Thay hai tùy chọn chính tả và nhớ chế độ theo ứng dụng trong bảng điều khiển bằng Chạy với quyền Admin và Khởi động cùng Windows. Hai tùy chọn cũ vẫn có trong Nâng cao.
- Dùng chung cấu hình hệ thống giữa bảng điều khiển và Nâng cao; hủy UAC không đóng VIMEK.
- Sửa khởi động cùng Windows với đường dẫn chứa dấu cách hoặc ký tự tiếng Việt.

## 0.1.0-alpha.3

- Sửa tab Thông tin bị cắt nội dung và nút Giấy phép & nguồn gốc do dùng đơn vị kích thước khác với cửa sổ Nâng cao.
- Hiển thị đầy đủ tên nút và giữ các tùy chọn trong tab nằm trong vùng hiển thị.

## 0.1.0-alpha.2

- Sửa vùng Điều khiển trong Nâng cao bị trắng và che các tùy chọn kiểu gõ, bảng mã, phím chuyển, âm thanh và chế độ Việt/Anh.
- Sửa khung nhóm tùy chọn trong Chuyển mã, kể cả sau khi cửa sổ vẽ lại hoặc đổi giao diện sáng/tối.
- README tiếng Anh và tiếng Việt; landing page có nút tải cho Windows và macOS.
- Sửa hiển thị dấu tiếng Việt trên website bằng font đi kèm.

## 0.1.0 — Alpha

- Telex, VNI và hai biến thể Simple Telex.
- Bảng điều khiển tự theo chế độ sáng/tối của hệ điều hành.
- Cửa sổ Nâng cao, Gõ tắt, Chuyển mã và Giới thiệu dùng cùng chế độ sáng/tối.
- Sửa lỗi các tùy chọn trong Nâng cao bị mất sau khi chuyển tab hoặc vẽ lại cửa sổ.
- Biểu tượng V/E trong suốt, hỗ trợ DPI cao và Retina.
- Phím chuyển Ctrl+Alt trên Windows, Control+Option trên macOS.
- Giữ một phím và bấm phím còn lại để chuyển Việt/Anh nhiều lần.
- Âm thanh hệ thống khi chuyển thủ công, với tùy chọn tắt âm thanh.
- Kiểm tra chính tả, gõ tắt, nhớ chế độ theo ứng dụng và chuyển mã văn bản.
