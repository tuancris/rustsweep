<p align="center"><img src="packaging/icons/rustsweep.png" alt="" width="96"></p>

<h1 align="center">RustSweep</h1>

<p align="center">
  Ứng dụng dọn ổ đĩa native cho Windows và macOS. Một file khoảng 1 MB, không dùng WebView, tốn khoảng 5 MB RAM.<br>
  Mọi thứ đã xóa đều khôi phục được trong 7 ngày.
</p>

<p align="center">
  <a href="https://github.com/tuancris/rustsweep/releases/latest"><b>Tải bản mới nhất</b></a> ·
  <a href="README.md">English</a> ·
  <a href="CHANGELOG.md">Nhật ký thay đổi</a>
</p>

<p align="center"><img src="docs/screenshots/1-clean.png" alt="Màn hình Dọn rác" width="820"></p>

## Điểm khác biệt

- **Native thật sự.** Win32 trên Windows, AppKit trên macOS, viết bằng Rust. Không Electron, không Tauri, không có trình duyệt chạy ngầm.
- **Nhanh.** Quét song song trên mọi nhân CPU. Trên máy lập trình viên, màn Dọn rác tìm khoảng 10 GB rác trong chưa tới 1 giây.
- **An toàn.** Những gì không phải cache tự tạo lại được sẽ chuyển vào **Thùng khôi phục** trên cùng ổ đĩa. Việc chuyển chỉ là đổi tên nên thư mục 50 GB cũng biến mất tức thì, và bạn lấy lại được trong 7 ngày.
- **Giải thích rõ ràng.** Mỗi dòng ghi rõ là gì, vì sao bị phát hiện và độ chắc chắn. Mục rủi ro không bao giờ được chọn sẵn.
- **Có CLI.** Cùng lõi với giao diện, có `--json` để script và AI agent chạy thử trước khi xóa.

## Cài đặt

| Nền tảng | File |
| --- | --- |
| Windows 10/11 · bản cài x64 | `rustsweep-windows-x64-setup.exe` |
| Windows 10/11 · bản portable x64 | `rustsweep-windows-x64.exe` |
| macOS 11+ · Apple silicon và Intel | `rustsweep-macos-universal.dmg` |

**Windows.** Bản cài đặt cho riêng người dùng hiện tại, không cần quyền admin, có tiếng Anh và tiếng Việt. File chưa được ký số nên SmartScreen có thể cảnh báo lần đầu: chọn **More info → Run anyway**.

**macOS.** Mở DMG, kéo **RustSweep** vào **Applications**. App chưa notarize, nên lần đầu hãy chuột phải và chọn **Open**, hoặc cho phép trong **System Settings → Privacy & Security**.

Mỗi lần mở, RustSweep kiểm tra GitHub Releases và báo khi có bản mới. Trên Windows, app tự tải bản cập nhật, đối chiếu SHA-256 với GitHub rồi cài đè.

## Các màn hình

| Màn hình | Chức năng |
| --- | --- |
| **Dọn rác** | File tạm, cache trình duyệt (giữ đăng nhập và lịch sử), cache app, cache lập trình (npm, Yarn, pip, uv, Cargo, Gradle, Go, NuGet, Bun), cache shader, báo cáo lỗi, log, Thùng rác |
| **Dự án code** | Thư mục build tạo lại được: `node_modules`, `target`, `.venv`, `build`, `.next`, `Pods`, `DerivedData`… Chỉ tính khi có file dự án tương ứng bên cạnh |
| **Ứng dụng** | App đã cài, dung lượng, ngày cài, lần dùng cuối, nút gỡ cài đặt |
| **File thừa** | Thư mục do app đã gỡ để lại, không thay đổi trong 60 ngày. Không chọn sẵn |
| **Dung lượng ổ** | Xem thư mục nào chiếm chỗ trên từng ổ |
| **Thùng khôi phục** | Hoàn tác mọi thứ RustSweep đã chuyển đi |

Giao diện theo ngôn ngữ hệ thống. Đặt `RUSTSWEEP_LANG=en` hoặc `vi` để đổi.

## An toàn

- Cache tự tạo lại được: chuyển đi tức thì rồi xóa hẳn ở chế độ nền.
- Mọi thứ khác: vào Thùng khôi phục 7 ngày.
- Từ chối gốc ổ đĩa, `C:\Windows`, `Program Files`, `/System`, `/Library`, Documents, Desktop, Pictures và các thư mục tương tự. Không đi theo junction hoặc symlink.

## Dòng lệnh

```text
rustsweep scan [--json]
rustsweep clean [--yes] [--only ID,ID]
rustsweep projects [PATH...] [--older-than DAYS] [--yes]
rustsweep apps | leftovers [--json]
rustsweep disk PATH [--top N]
rustsweep bin [list | restore ID | empty --yes]
```

Không có `--yes` thì không xóa gì cả.

## Build từ mã nguồn

```sh
cargo test --locked
cargo run --locked
```

Xem chi tiết trong [README tiếng Anh](README.md#build-from-source).

## Giấy phép

[MIT](LICENSE)
