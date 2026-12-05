# tafiql — Tiếng Việt

app-title = tafiql
shell-subtitle = Ứng dụng khách PostgreSQL gốc — Windowed Fetch, mở tức thì.
language-toggle = Chuyển sang tiếng Anh

## Connection Profiles

profiles-heading = Connection Profile
profiles-empty = Chưa có profile nào. Điền biểu mẫu bên dưới rồi lưu.
profile-new = Mới
profile-form-heading = Profile
field-name = Tên
field-host = Máy chủ
field-port = Cổng
field-user = Người dùng
field-database = Cơ sở dữ liệu
field-password = Mật khẩu
field-sslmode = Chế độ SSL
field-read-only = Profile chỉ đọc
password-placeholder = Lưu trong keyring của hệ điều hành
password-placeholder-stored = Đã lưu trong keyring — gõ để thay
sslmode-disable = disable
sslmode-prefer = prefer
sslmode-require = require
action-save = Lưu
action-connect = Kết nối
action-disconnect = Ngắt kết nối
profile-saved = Đã lưu profile. Mật khẩu nằm trong keyring của hệ điều hành, không bao giờ nằm trong tệp profile.
error-name-required = Hãy đặt tên cho profile.
error-host-required = Nhập tên hoặc địa chỉ máy chủ.
error-port-invalid = Cổng phải là số từ 1 đến 65535.
error-store = Không lưu được profile: { $detail }

## Connection status

status-disconnected = Chưa kết nối
status-connecting = Đang kết nối tới { $profile }…
status-connected = Đã kết nối tới { $profile }
status-connected-read-only = Đã kết nối tới { $profile } — chỉ đọc
error-unreachable = Không kết nối được tới { $host }:{ $port }. Kiểm tra máy chủ có đang chạy và máy chủ, cổng có đúng không. ({ $detail })
error-auth = Xác thực thất bại cho người dùng “{ $user }”. Kiểm tra tên người dùng và mật khẩu. ({ $detail })
error-unknown-db = Cơ sở dữ liệu “{ $database }” không tồn tại trên máy chủ này. Kiểm tra lại tên.
error-tls = Bắt tay TLS thất bại. Thử chế độ SSL khác. ({ $detail })
error-connect-other = Không kết nối được: { $detail }

## Editor and results

editor-placeholder = Gõ câu SELECT rồi nhấn Ctrl+Enter để chạy.
action-run = Chạy
run-hint = Ctrl+Enter
result-idle = Chạy một truy vấn để xem các dòng ở đây.
error-not-connected = Hãy kết nối tới một profile trước khi chạy truy vấn.
error-read-only-dml = Đây là profile chỉ đọc nên câu lệnh sửa dữ liệu bị từ chối. Tắt “Profile chỉ đọc” để sửa dữ liệu.
error-read-only-ddl = Đây là profile chỉ đọc nên câu lệnh đổi cấu trúc bị từ chối. Tắt “Profile chỉ đọc” để thay đổi.
error-position = ở dòng { $line }, cột { $column }
error-hint = Gợi ý: { $hint }
error-connection-lost = Mất kết nối. Hãy kết nối lại để tiếp tục. ({ $detail })
error-raw = { $text }
error-transaction-control = Chưa hỗ trợ BEGIN, COMMIT và ROLLBACK: mỗi câu lệnh tự chạy và tự commit.
error-password-missing = Máy chủ cần mật khẩu cho người dùng “{ $user }” nhưng profile này chưa lưu mật khẩu. Hãy gõ vào ô Mật khẩu rồi kết nối lại.
result-row-count = { $count } dòng
result-elapsed = { $ms } ms
result-truncated-notice = Đang hiện { $count } dòng đầu. Để cuộn hết mọi dòng, hãy sắp cả bảng theo khoá chính: SELECT * FROM bảng ORDER BY khoá.
result-row-estimate = ≈ { $count } dòng
result-fetch-error = Không tải được dòng: { $detail }
grid-local-time = Giờ địa phương: { $time }
viewer-subtitle = { $type } · dòng { $row }
viewer-json = JSON
viewer-hex = Hex
viewer-text = Văn bản
viewer-copy = Sao chép
viewer-null = NULL — ô này không có giá trị.
viewer-empty = Chuỗi rỗng.
viewer-clipped = Đang hiện { $count } ký tự đầu. Sao chép sẽ lấy toàn bộ giá trị.
action-copy-all = Sao chép tất cả
result-copied = Đã sao chép
error-multiple-statements = Editor đang có nhiều câu lệnh. Hãy chạy từng câu một.

## Status bar

status-bar-connected = { $profile } · { $user }@{ $host }:{ $port }
status-bar-failed = Kết nối thất bại
status-read-only = chỉ đọc
status-affected = { $count } dòng bị ảnh hưởng
status-executed = Đã thực thi câu lệnh
