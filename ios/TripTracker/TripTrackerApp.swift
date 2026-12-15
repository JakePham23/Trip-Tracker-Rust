import SwiftUI

@main
struct TripTrackerApp: App {
    @StateObject private var config = AppConfig()
    @ObservedObject private var notificationManager = NotificationManager.shared

    init() {
        NotificationManager.shared.configure()
    }

    var body: some Scene {
        WindowGroup {
            ContentView(config: config, notificationManager: notificationManager)
                .onAppear {
                    NotificationManager.shared.requestAuthorization()
                }
        }
    }
}
