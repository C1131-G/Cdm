@file:Suppress("ktlint:standard:function-naming")

package com.cibi.cdm.ui

import android.graphics.Bitmap
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.webkit.CookieManager
import android.webkit.SslErrorHandler
import android.webkit.WebChromeClient
import android.webkit.WebResourceError
import android.webkit.WebResourceRequest
import android.webkit.WebSettings
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ArrowBack
import androidx.compose.material.icons.rounded.ArrowForward
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Download
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material.icons.rounded.Search
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import com.cibi.cdm.data.VideoSiteEngineFactory
import com.cibi.cdm.data.VideoSiteInfo
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private val MediaExtensions = setOf("m3u8", "mpd", "mp4", "m4v", "webm", "mov", "mkv")
private val QualityChoices = listOf(360, 480, 720, 1080, 1440, 2160)

private data class DetectedVideo(val url: String, val info: VideoSiteInfo)

@Composable
fun BrowserScreen(
    videoSitesEnabled: Boolean,
    initialUrl: String,
    onAddDirectDownload: (String) -> Unit,
    onAddVideo: (String, Int) -> Unit,
    onClose: () -> Unit
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val observedMedia = remember { mutableStateListOf<String>() }
    val capturedMedia = remember { ConcurrentHashMap.newKeySet<String>() }
    var webView by remember { mutableStateOf<WebView?>(null) }
    var address by remember(initialUrl) { mutableStateOf(initialUrl) }
    var currentUrl by remember { mutableStateOf("") }
    var pageTitle by remember { mutableStateOf("") }
    var pageLoaded by remember { mutableStateOf(false) }
    var loading by remember { mutableStateOf(false) }
    var pageError by remember { mutableStateOf<String?>(null) }
    var detecting by remember { mutableStateOf(false) }
    var detectionToken by remember { mutableIntStateOf(0) }
    var detectionMessage by remember { mutableStateOf<String?>(null) }
    var detected by remember { mutableStateOf<DetectedVideo?>(null) }
    var maxHeight by remember { mutableStateOf(720) }

    fun navigate(input: String) {
        val target = normalizeBrowserAddress(input)
        if (target == null) {
            pageError = "Enter a website address or search phrase."
            return
        }
        pageError = null
        detectionToken += 1
        detecting = false
        detectionMessage = null
        detected = null
        observedMedia.clear()
        capturedMedia.clear()
        currentUrl = target
        address = target
        pageLoaded = false
        loading = true
        webView?.loadUrl(target)
    }

    fun inspectPage() {
        val page = currentUrl.takeIf(::isWebUrl) ?: return
        val candidates = (listOf(page) + observedMedia.toList()).distinct().take(3)
        val token = ++detectionToken
        detectionMessage = null
        detected = null
        detecting = true
        scope.launch {
            try {
                val result = withContext(Dispatchers.IO) {
                    val engine = VideoSiteEngineFactory.createOrNull()
                    if (engine == null) return@withContext null
                    candidates.firstNotNullOfOrNull { candidate ->
                        try {
                            DetectedVideo(candidate, engine.inspect(context, candidate))
                        } catch (cancelled: CancellationException) {
                            throw cancelled
                        } catch (_: Exception) {
                            null
                        }
                    }
                }
                if (token == detectionToken) {
                    if (result == null) {
                        detectionMessage = if (videoSitesEnabled) {
                            "Couldn't detect a downloadable video. The site may be unsupported, " +
                                "require sign-in, or use protected media."
                        } else {
                            "Video detection is available in the Cdm Video build. " +
                                "You can still download direct file links."
                        }
                    } else {
                        detected = result
                        val available = result.info.availableHeights
                        val allowed = QualityChoices.filter { target -> available.any { it >= target } }
                        maxHeight = allowed.lastOrNull() ?: available.maxOrNull() ?: 720
                    }
                }
            } finally {
                if (token == detectionToken) detecting = false
            }
        }
    }

    BackHandler(enabled = webView?.canGoBack() == true) { webView?.goBack() }

    Column(Modifier.fillMaxSize().safeDrawingPadding().padding(horizontal = 16.dp)) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(top = 8.dp, bottom = 4.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(onClick = onClose) {
                Icon(Icons.Rounded.Close, contentDescription = "Close browser")
            }
            Column(Modifier.weight(1f)) {
                Text("Browser", style = MaterialTheme.typography.titleMedium)
                Text(
                    pageTitle.ifBlank { "Browse a website" },
                    maxLines = 1,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodySmall
                )
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            OutlinedTextField(
                value = address,
                onValueChange = { address = it },
                modifier = Modifier.weight(1f),
                singleLine = true,
                label = { Text("Address or search") },
                shape = RoundedCornerShape(15.dp),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Go),
                keyboardActions = KeyboardActions(onGo = { navigate(address) })
            )
            IconButton(onClick = { navigate(address) }, enabled = address.isNotBlank()) {
                Icon(Icons.Rounded.Search, contentDescription = "Go to address")
            }
        }
        Row(
            modifier = Modifier.fillMaxWidth().padding(vertical = 2.dp),
            verticalAlignment = Alignment.CenterVertically
        ) {
            IconButton(onClick = { webView?.goBack() }, enabled = webView?.canGoBack() == true) {
                Icon(Icons.Rounded.ArrowBack, contentDescription = "Back")
            }
            IconButton(onClick = { webView?.goForward() }, enabled = webView?.canGoForward() == true) {
                Icon(Icons.Rounded.ArrowForward, contentDescription = "Forward")
            }
            IconButton(onClick = { webView?.reload() }, enabled = currentUrl.isNotBlank()) {
                Icon(Icons.Rounded.Refresh, contentDescription = "Reload")
            }
            Spacer(Modifier.weight(1f))
            Button(
                onClick = ::inspectPage,
                enabled = currentUrl.isNotBlank() && !loading && !detecting,
                shape = CircleShape
            ) {
                if (detecting) {
                    CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                    Text("Checking", modifier = Modifier.padding(start = 8.dp))
                } else {
                    Icon(Icons.Rounded.Download, contentDescription = null)
                    Text("Find video", modifier = Modifier.padding(start = 7.dp))
                }
            }
        }
        if (loading) LinearProgressIndicator(Modifier.fillMaxWidth())
        Box(Modifier.weight(1f).fillMaxWidth().padding(vertical = 8.dp)) {
            AndroidView(
                // WebView paints outside its bounds, over the toolbar, unless clipped.
                modifier = Modifier.fillMaxSize().clipToBounds(),
                onRelease = { view ->
                    view.stopLoading()
                    view.destroy()
                },
                factory = { viewContext ->
                    WebView(viewContext).apply {
                        settings.javaScriptEnabled = true
                        settings.domStorageEnabled = true
                        settings.allowFileAccess = false
                        settings.allowContentAccess = false
                        settings.javaScriptCanOpenWindowsAutomatically = false
                        settings.setSupportMultipleWindows(false)
                        settings.mixedContentMode = WebSettings.MIXED_CONTENT_NEVER_ALLOW
                        if (android.os.Build.VERSION.SDK_INT >= 26) settings.safeBrowsingEnabled = true
                        CookieManager.getInstance().setAcceptCookie(true)
                        webChromeClient = object : WebChromeClient() {
                            override fun onReceivedTitle(view: WebView?, title: String?) {
                                pageTitle = title.orEmpty()
                            }
                        }
                        webViewClient = object : WebViewClient() {
                            override fun shouldOverrideUrlLoading(
                                view: WebView?,
                                request: WebResourceRequest
                            ): Boolean = request.url.scheme !in setOf("http", "https")

                            override fun onPageStarted(view: WebView?, url: String?, favicon: Bitmap?) {
                                loading = true
                                pageLoaded = false
                                detectionToken += 1
                                detecting = false
                                pageError = null
                                detectionMessage = null
                                detected = null
                                observedMedia.clear()
                                capturedMedia.clear()
                                url?.let {
                                    currentUrl = it
                                    address = it
                                }
                            }

                            override fun onPageFinished(view: WebView?, url: String?) {
                                loading = false
                                pageLoaded = true
                                view?.url?.let {
                                    currentUrl = it
                                    address = it
                                }
                            }

                            override fun onReceivedError(
                                view: WebView?,
                                request: WebResourceRequest,
                                error: WebResourceError
                            ) {
                                if (request.isForMainFrame) {
                                    loading = false
                                    pageError = "Couldn't load this page. Check the address or your connection."
                                }
                            }

                            override fun onReceivedSslError(
                                view: WebView?,
                                handler: SslErrorHandler,
                                error: android.net.http.SslError
                            ) {
                                handler.cancel()
                                loading = false
                                pageError = "This site's secure connection couldn't be verified."
                            }

                            override fun shouldInterceptRequest(
                                view: WebView?,
                                request: WebResourceRequest
                            ): android.webkit.WebResourceResponse? {
                                val url = request.url.toString()
                                val extension = request.url.lastPathSegment?.substringAfterLast('.', "")?.lowercase()
                                if (extension in MediaExtensions && isWebUrl(url) && capturedMedia.size < 8 &&
                                    capturedMedia.add(url)
                                ) {
                                    Handler(Looper.getMainLooper()).post {
                                        if (url !in observedMedia && observedMedia.size < 8) observedMedia.add(url)
                                    }
                                }
                                return null
                            }
                        }
                        setDownloadListener { url, _, _, _, _ ->
                            if (isWebUrl(url)) {
                                onAddDirectDownload(url)
                            } else {
                                pageError = "This download link isn't a supported web address."
                            }
                        }
                        webView = this
                        if (isWebUrl(initialUrl)) navigate(initialUrl)
                    }
                }
            )
            if (!pageLoaded && currentUrl.isBlank()) {
                Surface(
                    modifier = Modifier.fillMaxSize(),
                    color = MaterialTheme.colorScheme.background
                ) {
                    Column(
                        modifier = Modifier.fillMaxSize().padding(28.dp),
                        verticalArrangement = Arrangement.Center,
                        horizontalAlignment = Alignment.CenterHorizontally
                    ) {
                        Icon(
                            Icons.Rounded.Search,
                            contentDescription = null,
                            tint = MaterialTheme.colorScheme.primary,
                            modifier = Modifier.size(34.dp)
                        )
                        Spacer(Modifier.height(14.dp))
                        Text("Open a video page", style = MaterialTheme.typography.titleMedium)
                        Text(
                            "Play the video, then tap Find video. " +
                                "Cdm checks whether the page exposes a downloadable stream.",
                            modifier = Modifier.padding(top = 6.dp),
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            style = MaterialTheme.typography.bodyMedium
                        )
                    }
                }
            }
        }
        pageError?.let { BrowserNotice(it, isError = true) }
        detected?.let { match ->
            val choices = QualityChoices.filter { target -> match.info.availableHeights.any { it >= target } }
                .ifEmpty { listOf(match.info.availableHeights.maxOrNull() ?: 720) }
            Surface(
                modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
                color = MaterialTheme.colorScheme.surface,
                shape = RoundedCornerShape(20.dp)
            ) {
                Column(Modifier.padding(horizontal = 16.dp, vertical = 12.dp)) {
                    Text(match.info.title, style = MaterialTheme.typography.titleMedium, maxLines = 2)
                    Text(
                        "Only download videos you own or have permission to save.",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall
                    )
                    Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.padding(top = 8.dp)) {
                        choices.forEach { choice ->
                            AssistChip(
                                onClick = { maxHeight = choice },
                                label = { Text("${choice}p") },
                                shape = CircleShape,
                                colors = AssistChipDefaults.assistChipColors(
                                    containerColor = if (maxHeight ==
                                        choice
                                    ) {
                                        MaterialTheme.colorScheme.primary
                                    } else {
                                        MaterialTheme.colorScheme.surfaceVariant
                                    },
                                    labelColor = if (maxHeight ==
                                        choice
                                    ) {
                                        MaterialTheme.colorScheme.onPrimary
                                    } else {
                                        MaterialTheme.colorScheme.onSurfaceVariant
                                    }
                                ),
                                border = null
                            )
                        }
                    }
                    Button(
                        onClick = { onAddVideo(match.url, maxHeight) },
                        modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                        shape = RoundedCornerShape(14.dp)
                    ) {
                        Icon(Icons.Rounded.Download, contentDescription = null)
                        Text(
                            "Download video",
                            modifier = Modifier.padding(start = 8.dp),
                            fontWeight = FontWeight.SemiBold
                        )
                    }
                }
            }
        }
        detectionMessage?.let { BrowserNotice(it, isError = true) }
        if (!videoSitesEnabled) {
            Text(
                "Video detection needs the Cdm Video build. Direct download links still work.",
                modifier = Modifier.fillMaxWidth().padding(bottom = 10.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodySmall
            )
        }
    }
}

@Composable
private fun BrowserNotice(message: String, isError: Boolean) {
    Surface(
        modifier = Modifier.fillMaxWidth().padding(bottom = 8.dp),
        color = if (isError) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.surface,
        shape = RoundedCornerShape(16.dp)
    ) {
        Text(
            message,
            modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
            color = if (isError) MaterialTheme.colorScheme.onErrorContainer else MaterialTheme.colorScheme.onSurface,
            style = MaterialTheme.typography.bodySmall
        )
    }
}

private fun normalizeBrowserAddress(input: String): String? {
    val text = input.trim()
    if (text.isBlank()) return null
    val address = when {
        text.contains(' ') -> "https://www.google.com/search?q=${Uri.encode(text)}"
        text.startsWith("http://", ignoreCase = true) || text.startsWith("https://", ignoreCase = true) -> text
        else -> "https://$text"
    }
    return address.takeIf(::isWebUrl)
}

private fun isWebUrl(value: String): Boolean {
    val uri = runCatching { Uri.parse(value) }.getOrNull() ?: return false
    return uri.scheme in setOf("http", "https") && !uri.host.isNullOrBlank()
}
