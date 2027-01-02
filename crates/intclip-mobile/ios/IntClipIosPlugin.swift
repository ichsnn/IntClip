import Foundation
import Security
import WebKit
import AVFoundation

/// iOS Swift plugin counterpart blueprint mapping the shared IntClip Mobile
/// boundaries to iOS Keychain, isolated ephemeral WKWebView + WKContentRuleList,
/// AVFoundation muxing, and BGProcessingTask / URLSession background execution.
@available(iOS 15.0, *)
final class IntClipIosPlugin: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler {
    private let keychainService = "dev.intclip.mobile.proxy"
    private let dataStore = WKWebsiteDataStore.nonPersistent()
    private var isolatedWebView: WKWebView?

    // MARK: - Keychain SecretStore
    func saveProxyCredentials(username: String, password: String) -> Bool {
        guard let data = "\(username)\n\(password)".data(using: .utf8) else { return false }
        let query: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: keychainService,
            kSecAttrAccount as String: "proxyAuth"
        ]
        SecItemDelete(query as CFDictionary)
        var attrs = query
        attrs[kSecValueData as String] = data
        attrs[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        return SecItemAdd(attrs as CFDictionary, nil) == errSecSuccess
    }

    // MARK: - Isolated Privacy Media Browser (WKWebView + WKContentRuleList)
    func buildIsolatedBrowser(
        contentRuleListJson: String,
        webrtcGuardJs: String,
        streamSnifferJs: String,
        useProxy: Bool,
        proxyHost: String?,
        proxyPort: Int?
    ) throws -> WKWebView {
        if useProxy {
            if #available(iOS 17.0, *), let host = proxyHost, let port = proxyPort, port > 0 {
                let endpoint = NWEndpoint.hostPort(
                    host: NWEndpoint.Host(host),
                    port: NWEndpoint.Port(integerLiteral: UInt16(port))
                )
                dataStore.proxyConfigurations = [ProxyConfiguration(httpConnectProxy: endpoint)]
            } else {
                // Fail-closed on iOS < 17 when proxy mode is enabled.
                throw NSError(domain: "IntClip", code: 403, userInfo: [
                    NSLocalizedDescriptionKey: "WebView proxy enforcement requires iOS 17+."
                ])
            }
        }

        let controller = WKUserContentController()
        controller.add(self, name: "intclipStreamBridge")
        controller.addUserScript(WKUserScript(source: webrtcGuardJs, injectionTime: .atDocumentEnd, forMainFrameOnly: false))
        controller.addUserScript(WKUserScript(source: streamSnifferJs, injectionTime: .atDocumentEnd, forMainFrameOnly: false))

        WKContentRuleListStore.default().compileContentRuleList(
            forIdentifier: "IntClipShields",
            encodedContentRuleList: contentRuleListJson
        ) { ruleList, _ in
            if let ruleList = ruleList {
                DispatchQueue.main.async { controller.add(ruleList) }
            }
        }

        let config = WKWebViewConfiguration()
        config.websiteDataStore = dataStore
        config.userContentController = controller
        let webView = WKWebView(frame: .zero, configuration: config)
        webView.navigationDelegate = self
        webView.uiDelegate = self
        self.isolatedWebView = webView
        return webView
    }

    func burnSession() {
        isolatedWebView?.stopLoading()
        isolatedWebView?.load(URLRequest(url: URL(string: "about:blank")!))
        dataStore.removeData(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes(), modifiedSince: .distantPast) {}
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        // Forward detected stream JSON to Rust MobileBrowserState.
    }
}
