# Hướng dẫn build & cài tạm thời TripTracker lên iPhone bằng Xcode

Dự án iOS nằm tại `ios/TripTracker.xcodeproj`, sử dụng SwiftUI + `WKWebView` thuần hệ thống (không phụ thuộc SPM/CocoaPods), tương thích tài khoản Apple ID miễn phí (Personal Team, hiệu lực 7 ngày).

## 1. Cấu hình Gmail thông báo hệ thống (`papham069@gmail.com`)

Trong file `.env` ở thư mục gốc dự án (tạo từ `.env.example`, **không commit lên git**):

```env
MAIL_DRIVER=smtp
SMTP_HOST=smtp.gmail.com
SMTP_PORT=587
SMTP_TLS_MODE=starttls
SMTP_USER=papham069@gmail.com
SMTP_PASS=<App Password 16 ký tự từ Google Account>
SMTP_FROM="TripTracker <papham069@gmail.com>"
SYSTEM_NOTIFY_EMAIL=papham069@gmail.com
SYSTEM_NOTIFY_EMAIL_ENABLED=true
SYSTEM_NOTIFY_COPY_ALL=false
VAPID_SUBJECT=mailto:papham069@gmail.com
```

Nếu chưa đặt `SMTP_PASS`, máy chủ sẽ tự động ghi email ra `data/mail-outbox/*.json` để kiểm tra mà không gây lỗi.

## 2. Khởi chạy máy chủ Trip-Tracker trên máy Mac

Lấy địa chỉ IP LAN của máy Mac (cùng mạng Wi-Fi với iPhone):

```bash
ipconfig getifaddr en0
```

Chạy web server (lắng nghe `0.0.0.0:3000`):

```bash
PORT=3000 ./scripts/run.sh build
PORT=3000 ./scripts/run.sh migrate
PORT=3000 ./scripts/run.sh start
```

## 3. Build & cài lên iPhone từ Xcode (miễn phí, tạm thời 7 ngày)

1. Mở `ios/TripTracker.xcodeproj` bằng Xcode.
2. Chọn target **TripTracker** -> tab **Signing & Capabilities**:
   - Bật **Automatically manage signing**.
   - Chọn **Team** là tài khoản Apple ID cá nhân của bạn.
   - Đổi **Bundle Identifier** (ví dụ `com.triptracker.ios.<ten-cua-ban>`) nếu bị trùng.
3. Cắm iPhone qua cáp USB (hoặc bật Wireless Debugging) và chọn iPhone ở thanh thiết bị phía trên Xcode.
4. Nhấn **Run (`Cmd + R`)** để Xcode biên dịch và cài app lên iPhone.
5. Lần đầu mở app trên iPhone, vào **Cài đặt > Cài đặt chung > Quản lý VPN & Thiết bị** -> chọn tài khoản Apple ID của bạn -> **Tin cậy**.
6. Mặc định app iOS kết nối thẳng tới **`https://trip-tracker.site`**. Nếu muốn trỏ về máy Mac cục bộ để test, mở menu `☰` ở góc trên bên phải -> **Cài đặt máy chủ iOS** (hoặc nút **Đổi máy chủ** nếu chưa kết nối) -> nhập `http://<IP_LAN_MAC>:3000` -> **Kiểm tra kết nối** -> **Lưu & Tải lại**.

> Lưu ý: Với Apple ID miễn phí (Personal Team), chứng chỉ tạm thời có hiệu lực 7 ngày và không hỗ trợ APNs push khi app bị tắt hẳn. Hệ thống vẫn gửi thông báo đầy đủ qua email `papham069@gmail.com` và banner iOS cục bộ khi app đang mở qua SSE `/api/notifications/stream`.
