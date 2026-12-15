import SwiftUI

struct ContentView: View {
    @ObservedObject var config: AppConfig
    @ObservedObject var notificationManager: NotificationManager
    @StateObject private var webStore = WebViewStore()
    @State private var showSettings = false

    var body: some View {
        ZStack(alignment: .top) {
            WebViewContainer(
                initialURL: config.tripsURL,
                allowedOriginHost: config.baseURL.host,
                store: webStore
            )
            .ignoresSafeArea(.container, edges: .bottom)

            if webStore.isLoading && webStore.estimatedProgress < 0.99 {
                ProgressView(value: webStore.estimatedProgress)
                    .progressViewStyle(.linear)
                    .tint(Color.accentColor)
            }

            if let errorMessage = webStore.loadErrorMessage {
                VStack(spacing: 14) {
                    Image(systemName: "wifi.exclamationmark")
                        .font(.system(size: 38, weight: .semibold))
                        .foregroundStyle(.orange)
                    Text("Không thể kết nối TripTracker")
                        .font(.headline)
                    Text("Máy chủ hiện tại: \(config.serverBaseURL)\n\(errorMessage)")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    Text("Nếu chạy trên iPhone thật, hãy đảm bảo máy Mac đang bật server (`./scripts/run.sh start`) và nhập đúng IP LAN của máy Mac.")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                    HStack(spacing: 12) {
                        Button("Thử lại") {
                            webStore.load(url: config.tripsURL)
                        }
                        .buttonStyle(.borderedProminent)

                        Button("Đổi máy chủ") {
                            showSettings = true
                        }
                        .buttonStyle(.bordered)
                    }
                }
                .padding(24)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(.regularMaterial)
            }
        }
        .onAppear {
            webStore.onOpenServerSettings = {
                showSettings = true
            }
        }
        .onChange(of: notificationManager.pendingDeepLinkPath) { newPath in
            guard let path = newPath, !path.isEmpty else { return }
            webStore.load(url: config.url(forPath: path))
            notificationManager.pendingDeepLinkPath = nil
        }
        .sheet(isPresented: $showSettings) {
            ServerSettingsSheet(config: config) { newTripsURL in
                webStore.load(url: newTripsURL)
            }
        }
    }
}
