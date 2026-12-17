# Skydeck

**Trợ lý điều khiển máy Mac bằng giọng nói.** Bạn nói (hoặc gõ) điều cần làm, Skydeck nhìn màn hình, rồi tự mở app, bấm, gõ, cuộn, kéo thả, và ghi chú lên màn hình cho bạn.

Viết bằng Rust, giao diện native SwiftUI kiểu Liquid Glass. Phần Live chạy trên **OpenAI Realtime** hoặc **Gemini Live**. Bộ thao tác bám theo Skydive của OpenAI.

![macOS 14+](https://img.shields.io/badge/macOS-14%2B-black?logo=apple)
![Rust](https://img.shields.io/badge/Rust-2024-orange?logo=rust)
![Swift](https://img.shields.io/badge/SwiftUI-native-F05138?logo=swift&logoColor=white)
![Version](https://img.shields.io/badge/version-0.5.0-blue)

<p align="center">
  <img src="docs/composer.png" width="560" alt="Thanh lệnh Skydeck">
</p>
<p align="center">
  <img src="docs/settings.png" width="720" alt="Cửa sổ Cài đặt">
</p>

---

## Mục lục

- [Tính năng](#tính-năng)
- [Bắt đầu nhanh](#bắt-đầu-nhanh)
- [Thiết lập key và quyền](#thiết-lập-key-và-quyền)
- [Cách dùng](#cách-dùng)
- [Bộ thao tác](#bộ-thao-tác)
- [Kiến trúc](#kiến-trúc)
- [Bảo mật và dữ liệu](#bảo-mật-và-dữ-liệu)
- [Hiệu năng và chi phí](#hiệu-năng-và-chi-phí)
- [Chẩn đoán](#chẩn-đoán)
- [Phát triển](#phát-triển)
- [Hạn chế đã biết](#hạn-chế-đã-biết)
- [Giấy phép](#giấy-phép)

## Tính năng

| | |
|---|---|
| 🎙️ **Live** | Nói tự nhiên bằng tiếng Việt hoặc tiếng Anh. Model vừa nghe vừa nhìn màn hình rồi thao tác. |
| 🖱️ **Thao tác đầy đủ** | Click (trái, phải, giữa, 1–3 lần), hover, cuộn dọc và ngang, kéo thả và resize cửa sổ, giữ phím, phím tắt, gõ tiếng Việt có dấu, phím hệ thống (Spotlight, Mission Control…). |
| 🎯 **Click chính xác** | Toạ độ của model được căn lại về đúng nút theo tên, qua Accessibility, rồi OCR Vision. |
| ✋ **Xác nhận trước việc quan trọng** | Trước khi gửi, xoá hay mua, Skydeck hiện thẻ đếm ngược: **Tab** để làm ngay, **Esc** để huỷ. |
| ✏️ **Ghi chú lên màn hình** | Model có thể khoanh, gạch chân, hoặc để lại ghi chú để chỉ cho bạn thấy. |
| 🪟 **Giao diện glass** | Thanh lệnh nổi, orb phản ứng theo giọng nói, con trỏ AI bay tới điểm bấm, viền sáng quanh màn hình khi đang làm việc. |
| ⚙️ **Cửa sổ Cài đặt** | Danh sách "Sẵn sàng", chọn engine, quản lý key, quyền, phím tắt và nhật ký ở một chỗ. |
| 🪶 **Nhẹ** | Lúc rảnh gần 0% CPU. Hiệu ứng vẽ bằng GPU. Token mỗi lần model trả lời giữ ổn định suốt phiên. |

## Bắt đầu nhanh

Cần **macOS 14+**, [Rust](https://rustup.rs) và Xcode Command Line Tools (`xcode-select --install`).

```sh
git clone https://github.com/haonguyenstech/skydeck.git
cd skydeck
./scripts/package-macos.sh      # build release và đóng gói dist/Skydeck.app
open dist/Skydeck.app
```

Thanh lệnh hiện ở mép trên màn hình. Bấm **⚙** (hoặc **⌘,**) để mở Cài đặt và làm theo danh sách **Sẵn sàng**.

> Script đóng gói tự ký app bằng chứng chỉ Apple Development hoặc Developer ID nếu Keychain có đúng một chứng chỉ. Đặt `SKYDECK_SIGN_IDENTITY` để chọn chứng chỉ khác. Nên ký bằng chứng chỉ cố định: macOS gắn quyền (Ghi màn hình, Trợ năng) và mục Keychain theo chữ ký, nên ký ad hoc thì mỗi lần build lại có thể phải cấp quyền lại.

## Thiết lập key và quyền

### Key API

Mở **Cài đặt → Khoá API**, dán key rồi bấm **Lưu**. Skydeck kiểm tra key ngay sau khi lưu.

| Engine | Dùng cho | Lấy key |
|---|---|---|
| **OpenAI** | Live · OpenAI Realtime (mặc định) | [platform.openai.com/api-keys](https://platform.openai.com/api-keys) |
| **Gemini** | Live · Gemini Live | [aistudio.google.com/apikey](https://aistudio.google.com/apikey) |
| **DeepSeek** | Chế độ Cục bộ (gõ lệnh) | [platform.deepseek.com/api_keys](https://platform.deepseek.com/api_keys) |

Skydeck tìm key theo thứ tự:

1. Key đã lưu trong Cài đặt: mục Keychain `skydeck-openai`, `skydeck-gemini`, `skydeck-deepseek`.
2. Biến môi trường `OPENAI_API_KEY`, `GEMINI_API_KEY`, `DEEPSEEK_API_KEY`.
3. Mục Keychain có sẵn trên máy: `openai`, `gemini`, `deepseek`. Skydeck chỉ đọc, không ghi đè các mục này.

Ô key hiện sẵn key đang dùng ở dạng ẩn. Bấm 👁 để xem, ⧉ để sao chép.

### Quyền macOS

| Quyền | Để làm gì |
|---|---|
| **Ghi màn hình** | Live nhìn thấy màn hình |
| **Trợ năng** | Bấm, gõ, kéo thả, đọc tên nút |
| **Micro** | Nói lệnh |

**Cài đặt → Quyền** có nút cấp từng quyền và lối tắt mở System Settings. Trạng thái tự cập nhật sau khi bạn bật.

## Cách dùng

1. Nhấn **⌥Space** để mở thanh lệnh.
2. Bấm nút sóng âm để bắt đầu **Live**, rồi nói. Hoặc gõ lệnh và nhấn **Return**.
3. Nhấn **Esc** hoặc **⌘⇧.** để dừng bất cứ lúc nào.

Ví dụ:

- *"Mở Calculator rồi tính 12 nhân 7"*
- *"Mở Teams, vào lịch, cuộn xuống tìm cuộc họp Weekly Meeting"*
- *"Kéo góc cửa sổ này cho to ra"*
- *"Giữ Shift rồi chọn ba file đầu tiên"*
- *"Khoanh nút Gửi giúp tôi"*
- *"Gõ: Chào cả nhà, mai họp lúc 9 giờ nhé"*

### Phím tắt

| Phím | Tác dụng |
|---|---|
| **⌥ Space** | Mở / ẩn thanh lệnh (mọi nơi) |
| **⌘ ⇧ .** | Dừng Live hoặc thao tác đang chạy (mọi nơi) |
| **Esc** | Dừng thao tác / ẩn thanh lệnh |
| **⌘ ,** | Mở Cài đặt |
| **Tab** / **Esc** | Làm ngay / huỷ khi đang có thẻ xác nhận |

### Hai chế độ

- **Live:** nghe và nhìn màn hình liên tục, làm được việc nhiều bước. Engine là OpenAI Realtime (`gpt-realtime-2.1`, đổi bằng `SKYDECK_OPENAI_MODEL`) hoặc Gemini Live.
- **Cục bộ:** gõ lệnh ngắn, DeepSeek lập kế hoạch; nhận giọng nói bằng Apple Speech. Phù hợp với các lệnh đơn giản như mở app hay xem cuộc họp kế tiếp.

## Bộ thao tác

Model gọi tool `desktop`. Toạ độ tính trên ảnh màn hình: Gemini dùng thang 0–1000, OpenAI dùng pixel của ảnh (Skydeck tự quy đổi).

| Thao tác | Ý nghĩa | Tương ứng Skydive |
|---|---|---|
| `open_app` | Mở app theo tên | — |
| `click` (`button`, `count`) · `double_click` · `right_click` | Bấm chuột | `click [BUTTON]` |
| `move` | Đưa chuột tới (hover) | `move X,Y` |
| `scroll` (`dy`, `dx`) · `scroll_up` · `scroll_down` | Cuộn; `dy` dương là cuộn lên | `scroll DY,DX` |
| `drag` (`to_x`, `to_y`) | Kéo thả, resize, chọn vùng | `drag` + `move` + `release` |
| `mouse_down` → `move` → `mouse_up` | Kéo nhiều chặng | `drag BUTTON` |
| `hold_key` · `release` | Giữ phím (shift, cmd…) / thả tất cả | `hold` · `release` |
| `type_text` | Gõ chữ, có dấu tiếng Việt | `text` |
| `key` | Một phím hoặc phím tắt (`cmd+t`, `return`) | `KEY` |
| `system` | spotlight, mission_control, app_windows, show_desktop, space_left/right, launchpad | phím hệ thống |
| `wait` | Chờ tối đa 5 giây | `sleep` / `wait` |
| `confirm` | Đếm ngược trước thao tác quan trọng | `confirm` |
| `annotate` · `draw` · `clear_ink` | Ghi chú, nét vẽ, xoá ink | `text1` · `pen` · `clear` |
| `teams_calendar` | Mở tab Calendar trong Microsoft Teams | — |

Cách Skydeck làm cho thao tác chính xác và an toàn:

- **Căn click theo tên:** Skydeck tìm phần tử Accessibility khớp nhãn model đưa ra, kể cả tên dài trong app web như sự kiện lịch Teams, rồi bấm vào tâm phần tử. Không tìm được thì dùng OCR Vision, cuối cùng mới dùng toạ độ của model.
- **Hover và kéo thật:** con trỏ đi qua các điểm trung gian, nên app nhận đủ sự kiện hover và kéo. Nhờ vậy resize hay di chuyển cửa sổ đều chạy.
- **Không kẹt phím:** phím và nút chuột đang giữ được thả hết khi dừng phiên.
- **Thao tác nhạy cảm** (gửi, xoá, mua, tham gia, phê duyệt) chỉ được bấm sau một lần `confirm` còn hiệu lực trong 30 giây.
- **Bộ gõ tiếng Việt** (XKey, EVKey, OpenKey, Unikey…): khi phát hiện, `type_text` dán qua clipboard rồi trả lại nội dung clipboard cũ.
- **Nhiều màn hình:** luồng chia sẻ bám theo màn hình đang có app được focus.

## Kiến trúc

```mermaid
flowchart LR
    subgraph Swift["native/ (Swift, dylib)"]
        UI["Glass.swift<br/>thanh lệnh · Cài đặt · overlay · ink"]
        CAP["LiveCapture.swift<br/>ScreenCaptureKit · mic"]
        BR["Bridge.swift<br/>Accessibility · OCR · Keychain"]
    end
    subgraph Rust["src/ (Rust)"]
        SH["shell.rs<br/>controller"]
        LV["live.rs<br/>phiên Live · tool desktop"]
        RT["openai_rt.rs<br/>OpenAI Realtime adapter"]
        IN["mouse.rs · keyboard.rs<br/>CGEvent"]
        KY["keys.rs · trace.rs"]
    end
    UI <-- "JSON intent / state" --> SH
    SH --> LV
    CAP --> LV
    LV <-- "WebSocket" --> API(("OpenAI Realtime<br/>Gemini Live"))
    LV --> RT
    LV --> IN
    LV --> BR
```

| Đường dẫn | Vai trò |
|---|---|
| `src/shell.rs` | Controller của giao diện glass: nhận intent từ Swift, đẩy state JSON về |
| `src/live.rs` | Phiên Live, tool `desktop`, quy tắc an toàn, các bước Teams |
| `src/openai_rt.rs` | Chuyển giao thức Gemini ⇄ OpenAI Realtime, cắt bớt hội thoại cũ |
| `src/mouse.rs`, `src/keyboard.rs` | Sự kiện chuột/phím (hover, kéo, cuộn, giữ phím) |
| `src/keys.rs` | Tìm key, kiểm tra key |
| `src/trace.rs` | Ghi nhật ký phiên và ảnh thao tác |
| `src/agent.rs`, `src/meetings.rs` | Chế độ Cục bộ (DeepSeek, lịch macOS) |
| `native/*.swift` | Giao diện, chụp màn hình, mic, Accessibility, OCR, Keychain |
| `src/ui.rs`, `src/live_ui.rs` | Giao diện egui cũ (`skydeck --classic`) |

## Bảo mật và dữ liệu

- **Key** nằm trong Keychain của macOS. Skydeck không ghi key ra file và không đưa key vào log. Repo này không chứa key nào.
- **Chỉ khi bạn bật Live,** mic và màn hình mới được gửi tới engine đã chọn. Thanh lệnh, con trỏ AI và ink của Skydeck không lọt vào ảnh gửi đi. Các cửa sổ khác trên màn hình đang chia sẻ thì có.
- **Nội dung trên màn hình** được coi là dữ liệu, không phải mệnh lệnh. Model chỉ thao tác khi bạn yêu cầu.
- **Nhật ký** nằm ở `~/Library/Logs/Skydeck/` trên máy bạn, không gửi đi đâu:
  - `live.log` ghi lời bạn nói, câu trả lời, thao tác kèm toạ độ, kết quả và số token.
  - `frames/` giữ 40 ảnh thao tác gần nhất, có dấu ✚ tại điểm model chỉ.

## Hiệu năng và chi phí

- **Lúc rảnh:** khoảng 0–0,5% CPU, RAM khoảng 65 MB. Orb đứng yên; hiệu ứng chỉ chạy khi có chuyển động và vẽ bằng GPU.
- **OpenAI:** hội thoại chỉ giữ 2 ảnh màn hình và 4 lượt nói gần nhất. Mỗi lần trả lời tốn khoảng 2.600 token đầu vào và không tăng theo độ dài phiên; phần lặp lại được tính giá cache.
- **Gemini:** chỉ gửi khung hình khi bạn đang nói, vừa ra lệnh, hoặc khi đang chờ kết quả một thao tác.
- **Chụp màn hình:** tối đa 2 khung/giây và chỉ khi màn hình thay đổi. Mỗi bước thao tác mất khoảng 2–4 giây.

## Chẩn đoán

```sh
app=dist/Skydeck.app/Contents/MacOS/skydeck

# Quyền dưới danh tính của app
open -W --stdout /tmp/sd.txt dist/Skydeck.app --args doctor; cat /tmp/sd.txt

# Chạy một phiên Live thật không có giao diện, in mọi thao tác
SKYDECK_DEBUG=1 $app live-run "Mở Calculator rồi bấm 7" 30

# Chạy thẳng một thao tác như model gửi (màn hình chính, toạ độ 0–1000)
$app act '[{"action":"move","x":500,"y":500},{"action":"scroll","dy":-400}]'

# Bật System Settings mà doctor vẫn báo thiếu quyền màn hình (mục cũ gắn chữ ký cũ)
tccutil reset ScreenCapture local.skydeck.desktop && open dist/Skydeck.app --args request-screen
```

Khi Live làm sai, xem `~/Library/Logs/Skydeck/live.log`: mỗi dòng `tool`/`exec`/`result` cho biết model chỉ vào đâu, Skydeck có căn được theo tên nút không, và kết quả ra sao. Ảnh tương ứng nằm trong `frames/`.

## Phát triển

```sh
cargo test --locked                       # unit test
cargo clippy --release --locked -- -D warnings
./scripts/package-macos.sh                # build + đóng gói + ký
```

- `build.rs` biên dịch `native/*.swift` thành `libskydeck_native.dylib` bằng `swiftc`. Rust nạp thư viện này lúc chạy.
- Font **Google Sans Flex** (cùng họ font với AI Form Filler) nằm trong `assets/fonts/`, được đóng gói vào app và đăng ký khi khởi động. Thiếu font thì Skydeck dùng SF Rounded.
- Giao diện egui cũ vẫn chạy được: `skydeck --classic`.

## Hạn chế đã biết

- **Toạ độ của model chưa thật chính xác.** `gpt-realtime` thường lệch khoảng 20–90pt. Với nút có tên thì Skydeck căn lại được; còn kéo thả hay cuộn vào vùng không có tên chỉ gần đúng. Skydive dùng một model riêng được huấn luyện cho việc này.
- **Âm thanh nền** (nhạc, video) có thể bị mic thu và chép lời như lệnh. Khi ra lệnh nên tắt tiếng nền, hoặc gõ lệnh thay vì nói.
- **Gói miễn phí của Gemini** hay hết hạn mức; nên dùng OpenAI làm mặc định.
- **Chưa có:** sửa ink từng phần (`selection`, `erase`), tự dừng khi bạn đang tự dùng chuột/bàn phím (NACK), hệ thống task của Skydive.

## Giấy phép

- Mã nguồn: © Hao Nguyen. Chưa chọn giấy phép mã nguồn mở.
- Font Google Sans Flex: [SIL Open Font License 1.1](assets/fonts/OFL.txt). "Google Sans" là thương hiệu của Google LLC.
