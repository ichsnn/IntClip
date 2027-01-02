package dev.intclip.mobile

import android.annotation.SuppressLint
import android.content.Context
import android.os.Message
import android.webkit.CookieManager
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebSettings
import android.webkit.WebStorage
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature
import java.io.ByteArrayInputStream
import java.util.concurrent.Executor

/**
 * Isolated native Android WebView for the Privacy-First Media Browser:
 * - Zero Tauri IPC or engine session token exposed to untrusted web pages
 * - Third-party cookies, Safe Browsing telemetry, autofill & geolocation disabled
 * - `shouldInterceptRequest` blocks ad/tracker requests & sniffs unencrypted streams
 * - `onCreateWindow` / `shouldOverrideUrlLoading` block pop-ups & `intent://`/`market://` redirects
 * - Fail-closed `androidx.webkit.ProxyController` enforcement
 * - 1-tap `burnSession()` wipes cookies, WebStorage, and cache
 */
class IsolatedMediaBrowser(
    private val context: Context,
    private val webrtcGuardJs: String,
    private val streamSnifferJs: String,
    private val onEvaluateRequest: (url: String, resourceType: String) -> Boolean,
    private val onCheckNavigation: (url: String, isNewWindow: Boolean) -> Boolean,
    private val onStreamDetected: (url: String, contentType: String?, headers: Map<String, String>) -> Unit
) {
    private val webView = WebView(context)

    init {
        configureEphemeralPrivacy()
    }

    @SuppressLint("SetJavaScriptEnabled", "AddJavascriptInterface")
    private fun configureEphemeralPrivacy() {
        CookieManager.getInstance().setAcceptThirdPartyCookies(webView, false)
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = false
            databaseEnabled = false
            setGeolocationEnabled(false)
            @Suppress("DEPRECATION")
            saveFormData = false
            setSupportMultipleWindows(true)
            mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) {
                safeBrowsingEnabled = false
            }
        }
        webView.addJavascriptInterface(object {
            @JavascriptInterface
            fun postMessage(jsonPayload: String) {
                onStreamDetected(jsonPayload, null, emptyMap())
            }
        }, "IntClipStreamBridge")

        webView.webChromeClient = object : WebChromeClient() {
            override fun onCreateWindow(
                view: WebView?,
                isDialog: Boolean,
                isUserGesture: Boolean,
                resultMsg: Message?
            ): Boolean {
                // Pop-ups & pop-unders are always blocked in the Media Browser.
                onCheckNavigation("about:blank", true)
                return false
            }
        }

        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                val url = request?.url?.toString() ?: return true
                return !onCheckNavigation(url, false)
            }

            override fun shouldInterceptRequest(
                view: WebView?,
                request: WebResourceRequest?
            ): WebResourceResponse? {
                val url = request?.url?.toString() ?: return null
                val blocked = onEvaluateRequest(url, "other")
                if (blocked) {
                    return WebResourceResponse("text/plain", "utf-8", ByteArrayInputStream(ByteArray(0)))
                }
                if (url.contains(".m3u8", true) || url.endsWith(".mp4", true)) {
                    onStreamDetected(url, null, request.requestHeaders ?: emptyMap())
                }
                return super.shouldInterceptRequest(view, request)
            }

            override fun onPageFinished(view: WebView?, url: String?) {
                super.onPageFinished(view, url)
                view?.evaluateJavascript(webrtcGuardJs, null)
                view?.evaluateJavascript(streamSnifferJs, null)
            }
        }
    }

    fun applyFailClosedProxy(useProxy: Boolean, proxyUrl: String?): Boolean {
        if (!useProxy) {
            if (WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
                ProxyController.getInstance().clearProxyOverride(Executor { it.run() }, {})
            }
            return true
        }
        if (proxyUrl.isNullOrBlank() || !WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
            return false
        }
        val config = ProxyConfig.Builder().addProxyRule(proxyUrl).build()
        ProxyController.getInstance().setProxyOverride(config, Executor { it.run() }, {})
        return true
    }

    fun burnSession() {
        webView.stopLoading()
        webView.loadUrl("about:blank")
        webView.clearHistory()
        webView.clearFormData()
        webView.clearCache(true)
        CookieManager.getInstance().removeAllCookies(null)
        CookieManager.getInstance().flush()
        WebStorage.getInstance().deleteAllData()
    }
}
