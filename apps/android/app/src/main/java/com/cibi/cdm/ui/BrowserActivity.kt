package com.cibi.cdm.ui

import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import com.cibi.cdm.BuildConfig
import com.cibi.cdm.CdmApplication

class BrowserActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val repository = (application as CdmApplication).repository
        setContent {
            DownloadTheme {
                BrowserScreen(
                    videoSitesEnabled = BuildConfig.VIDEO_SITE_SUPPORT,
                    initialUrl = intent.getStringExtra(EXTRA_URL).orEmpty(),
                    onAddDirectDownload = { url ->
                        repository.addUrl(url, repository.wifiOnly)
                        finish()
                    },
                    onAddVideo = { url, maxHeight ->
                        repository.addVideoSite(url, repository.wifiOnly, maxHeight)
                        finish()
                    },
                    onClose = ::finish
                )
            }
        }
    }

    companion object {
        const val EXTRA_URL = "com.cibi.cdm.browser.URL"

        fun intent(context: android.content.Context, url: String? = null): Intent =
            Intent(context, BrowserActivity::class.java).apply {
                if (!url.isNullOrBlank()) putExtra(EXTRA_URL, url)
            }
    }
}
