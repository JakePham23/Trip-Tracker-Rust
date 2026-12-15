import SwiftUI

struct ServerSettingsSheet: View {
    @ObservedObject var config: AppConfig
    let onApply: (URL) -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var draftURL: String = ""
    @State private var statusMessage: String?
    @State private var isTesting = false

    var body: some View {
        NavigationStack {
            Form {
                Section("Địa chỉ máy chủ TripTracker") {
                    TextField("https://trip-tracker.site", text: $draftURL)
                        .keyboardType(.URL)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()

                    Button {
                        Task {
                            isTesting = true
                            statusMessage = nil
                            let res = await config.pingServer(candidate: draftURL)
                            isTesting = false
                            switch res {
                            case .success(let msg):
                                statusMessage = msg
                            case .failure(let err):
                                statusMessage = "Lỗi: \(err.localizedDescription)"
                            }
                        }
                    } label: {
                        HStack {
                            Text("Kiểm tra kết nối (/api/health/live)")
                            Spacer()
                            if isTesting {
                                ProgressView()
                            }
                        }
                    }
                    .disabled(isTesting)

                    if let statusMessage {
                        Text(statusMessage)
                            .font(.footnote)
                            .foregroundStyle(statusMessage.hasPrefix("Lỗi") ? .red : .green)
                    }
                }

                Section("Gợi ý nhanh") {
                    Button("Production (https://trip-tracker.site)") {
                        draftURL = "https://trip-tracker.site"
                    }
                    Button("Simulator cục bộ (http://localhost:3000)") {
                        draftURL = "http://localhost:3000"
                    }
                    Text("Trên iPhone thật cùng Wi-Fi với máy Mac, hãy nhập IP LAN của máy Mac (ví dụ: http://192.168.1.15:3000).")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }

                Section("Thông báo hệ thống") {
                    LabeledContent("Email hệ thống", value: AppConfig.systemNotifyEmail)
                    Text("Các thông báo nhắc lịch và kiểm tra hệ thống từ máy chủ được cấu hình gửi qua \(AppConfig.systemNotifyEmail). Khi app đang mở, thông báo thời gian thực cũng hiển thị dưới dạng banner iOS.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            .navigationTitle("Cài đặt máy chủ")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Đóng") { dismiss() }
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Lưu & Tải lại") {
                        if let normalized = AppConfig.normalizeURL(draftURL) {
                            config.serverBaseURL = normalized
                            onApply(config.tripsURL)
                            dismiss()
                        } else {
                            statusMessage = "Lỗi: URL phải bắt đầu bằng http:// hoặc https://"
                        }
                    }
                }
            }
            .onAppear {
                draftURL = config.serverBaseURL
            }
        }
    }
}
