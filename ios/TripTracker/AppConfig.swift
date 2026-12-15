import Foundation

@MainActor
final class AppConfig: ObservableObject {
    private static let serverURLKey = "tt.ios.serverBaseURL"
    private static let defaultURL = "https://trip-tracker.site"

    static let systemNotifyEmail = "papham069@gmail.com"

    @Published var serverBaseURL: String {
        didSet {
            UserDefaults.standard.set(serverBaseURL, forKey: Self.serverURLKey)
        }
    }

    init() {
        let saved = UserDefaults.standard.string(forKey: Self.serverURLKey) ?? Self.defaultURL
        self.serverBaseURL = Self.normalizeURL(saved) ?? Self.defaultURL
    }

    var baseURL: URL {
        URL(string: serverBaseURL) ?? URL(string: Self.defaultURL)!
    }

    var tripsURL: URL {
        url(forPath: "/trips")
    }

    func url(forPath path: String) -> URL {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        if let parsed = URL(string: trimmed),
           let scheme = parsed.scheme?.lowercased(),
           (scheme == "http" || scheme == "https"),
           parsed.host != nil {
            return parsed
        }
        let cleanPath = trimmed.hasPrefix("/") ? trimmed : "/\(trimmed)"
        return URL(string: serverBaseURL + cleanPath) ?? tripsURL
    }

    static func normalizeURL(_ raw: String) -> String? {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              let components = URLComponents(string: trimmed),
              let scheme = components.scheme?.lowercased(),
              (scheme == "http" || scheme == "https"),
              let host = components.host,
              !host.isEmpty else {
            return nil
        }
        var out = "\(scheme)://\(host)"
        if let port = components.port {
            out += ":\(port)"
        }
        return out
    }

    func pingServer(candidate: String) async -> Result<String, Error> {
        guard let normalized = Self.normalizeURL(candidate),
              let healthURL = URL(string: "\(normalized)/api/health/live") else {
            return .failure(NSError(
                domain: "TripTracker",
                code: 400,
                userInfo: [NSLocalizedDescriptionKey: "URL không hợp lệ. Chỉ hỗ trợ http:// hoặc https://"]
            ))
        }
        var request = URLRequest(url: healthURL)
        request.timeoutInterval = 5
        do {
            let (_, response) = try await URLSession.shared.data(for: request)
            guard let http = response as? HTTPURLResponse else {
                return .failure(NSError(
                    domain: "TripTracker",
                    code: 500,
                    userInfo: [NSLocalizedDescriptionKey: "Phản hồi không phải HTTP."]
                ))
            }
            if (200...299).contains(http.statusCode) {
                return .success("Kết nối thành công (HTTP \(http.statusCode))")
            }
            return .failure(NSError(
                domain: "TripTracker",
                code: http.statusCode,
                userInfo: [NSLocalizedDescriptionKey: "Máy chủ trả về HTTP \(http.statusCode)"]
            ))
        } catch {
            return .failure(error)
        }
    }
}
