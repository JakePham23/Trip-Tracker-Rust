import SwiftUI
import UIKit
import WebKit

@MainActor
final class WebViewStore: ObservableObject {
    @Published var isLoading = false
    @Published var estimatedProgress: Double = 0
    @Published var canGoBack = false
    @Published var loadErrorMessage: String?

    weak var webView: WKWebView?
    var onOpenServerSettings: (() -> Void)?

    func load(url: URL) {
        loadErrorMessage = nil
        webView?.load(URLRequest(url: url))
    }

    func reload() {
        loadErrorMessage = nil
        webView?.reload()
    }

    func goBack() {
        if webView?.canGoBack == true {
            webView?.goBack()
        }
    }
}

struct WebViewContainer: UIViewRepresentable {
    let initialURL: URL
    let allowedOriginHost: String?
    @ObservedObject var store: WebViewStore

    func makeCoordinator() -> Coordinator {
        Coordinator(parent: self, store: store)
    }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .default()
        config.allowsInlineMediaPlayback = true
        config.applicationNameForUserAgent = "TripTrackerIOS/1.0"

        let userContent = WKUserContentController()
        userContent.add(context.coordinator, name: "ttNative")
        config.userContentController = userContent

        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = context.coordinator
        webView.uiDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = true
        webView.scrollView.contentInsetAdjustmentBehavior = .automatic
        webView.isOpaque = false
        webView.backgroundColor = .systemBackground

        let refreshControl = UIRefreshControl()
        refreshControl.addTarget(
            context.coordinator,
            action: #selector(Coordinator.handlePullToRefresh(_:)),
            for: .valueChanged
        )
        webView.scrollView.refreshControl = refreshControl

        context.coordinator.observe(webView: webView)
        store.webView = webView
        webView.load(URLRequest(url: initialURL))
        return webView
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {
        context.coordinator.allowedHost = allowedOriginHost
    }

    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler {
        private let parent: WebViewContainer
        private let store: WebViewStore
        var allowedHost: String?
        private var progressObs: NSKeyValueObservation?
        private var loadingObs: NSKeyValueObservation?
        private var backObs: NSKeyValueObservation?

        init(parent: WebViewContainer, store: WebViewStore) {
            self.parent = parent
            self.store = store
            self.allowedHost = parent.allowedOriginHost
        }

        func observe(webView: WKWebView) {
            progressObs = webView.observe(\.estimatedProgress, options: [.new]) { [weak self] wv, _ in
                Task { @MainActor in
                    self?.store.estimatedProgress = wv.estimatedProgress
                }
            }
            loadingObs = webView.observe(\.isLoading, options: [.new]) { [weak self] wv, _ in
                Task { @MainActor in
                    self?.store.isLoading = wv.isLoading
                }
            }
            backObs = webView.observe(\.canGoBack, options: [.new]) { [weak self] wv, _ in
                Task { @MainActor in
                    self?.store.canGoBack = wv.canGoBack
                }
            }
        }

        @objc func handlePullToRefresh(_ sender: UIRefreshControl) {
            store.reload()
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.6) {
                sender.endRefreshing()
            }
        }

        func webView(_ webView: WKWebView, didStartProvisionalNavigation navigation: WKNavigation!) {
            Task { @MainActor in
                self.store.loadErrorMessage = nil
            }
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
            let nsErr = error as NSError
            if nsErr.code == NSURLErrorCancelled { return }
            Task { @MainActor in
                self.store.loadErrorMessage = error.localizedDescription
            }
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            let nsErr = error as NSError
            if nsErr.code == NSURLErrorCancelled { return }
            Task { @MainActor in
                self.store.loadErrorMessage = error.localizedDescription
            }
        }

        func webView(
            _ webView: WKWebView,
            decidePolicyFor navigationAction: WKNavigationAction,
            decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
        ) {
            guard let url = navigationAction.request.url else {
                decisionHandler(.cancel)
                return
            }

            let scheme = (url.scheme ?? "").lowercased()
            if scheme == "mailto" || scheme == "tel" || scheme == "sms" {
                UIApplication.shared.open(url)
                decisionHandler(.cancel)
                return
            }

            guard scheme == "http" || scheme == "https" || scheme == "about" else {
                decisionHandler(.cancel)
                return
            }

            if scheme == "about" {
                decisionHandler(.allow)
                return
            }

            if let allowedHost, let targetHost = url.host,
               targetHost.caseInsensitiveCompare(allowedHost) == .orderedSame {
                decisionHandler(.allow)
                return
            }

            if navigationAction.navigationType == .linkActivated {
                UIApplication.shared.open(url)
                decisionHandler(.cancel)
                return
            }

            decisionHandler(.cancel)
        }

        func webView(
            _ webView: WKWebView,
            createWebViewWith configuration: WKWebViewConfiguration,
            for navigationAction: WKNavigationAction,
            windowFeatures: WKWindowFeatures
        ) -> WKWebView? {
            if let url = navigationAction.request.url {
                if let allowedHost, let targetHost = url.host,
                   targetHost.caseInsensitiveCompare(allowedHost) == .orderedSame {
                    webView.load(navigationAction.request)
                } else {
                    UIApplication.shared.open(url)
                }
            }
            return nil
        }

        func webView(
            _ webView: WKWebView,
            runJavaScriptAlertPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping () -> Void
        ) {
            let alert = UIAlertController(title: "TripTracker", message: message, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in completionHandler() })
            topViewController()?.present(alert, animated: true) ?? completionHandler()
        }

        func webView(
            _ webView: WKWebView,
            runJavaScriptConfirmPanelWithMessage message: String,
            initiatedByFrame frame: WKFrameInfo,
            completionHandler: @escaping (Bool) -> Void
        ) {
            let alert = UIAlertController(title: "TripTracker", message: message, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: "Hủy", style: .cancel) { _ in completionHandler(false) })
            alert.addAction(UIAlertAction(title: "Đồng ý", style: .default) { _ in completionHandler(true) })
            topViewController()?.present(alert, animated: true) ?? completionHandler(false)
        }

        func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
            guard message.name == "ttNative",
                  let dict = message.body as? [String: Any],
                  let action = dict["action"] as? String else {
                return
            }

            Task { @MainActor in
                switch action {
                case "haptic":
                    let style = (dict["style"] as? String) ?? "light"
                    if style == "selection" {
                        UISelectionFeedbackGenerator().selectionChanged()
                    } else if style == "success" {
                        UINotificationFeedbackGenerator().notificationOccurred(.success)
                    } else {
                        UIImpactFeedbackGenerator(style: .light).impactOccurred()
                    }
                case "share":
                    let title = (dict["title"] as? String) ?? "TripTracker"
                    let urlStr = (dict["url"] as? String) ?? ""
                    var items: [Any] = [title]
                    if let url = URL(string: urlStr) {
                        items.append(url)
                    }
                    let vc = UIActivityViewController(activityItems: items, applicationActivities: nil)
                    if let top = self.topViewController() {
                        vc.popoverPresentationController?.sourceView = top.view
                        top.present(vc, animated: true)
                    }
                case "localNotification":
                    let title = (dict["title"] as? String) ?? "TripTracker"
                    let body = (dict["body"] as? String) ?? ""
                    let url = dict["url"] as? String
                    NotificationManager.shared.scheduleLocalNotification(title: title, body: body, url: url)
                case "openServerSettings":
                    self.store.onOpenServerSettings?()
                default:
                    break
                }
            }
        }

        private func topViewController() -> UIViewController? {
            let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
            let keyWindow = scenes.flatMap(\.windows).first(where: \.isKeyWindow)
            var top = keyWindow?.rootViewController
            while let presented = top?.presentedViewController {
                top = presented
            }
            return top
        }
    }
}
