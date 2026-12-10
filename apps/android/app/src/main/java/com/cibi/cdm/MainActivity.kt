package com.cibi.cdm

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.ContextCompat
import com.cibi.cdm.data.DownloadState
import com.cibi.cdm.data.DownloadTask
import com.cibi.cdm.ui.BrowserActivity
import com.cibi.cdm.ui.DownloadHome

class MainActivity : ComponentActivity() {
    private val repository get() = (application as CdmApplication).repository
    private var sharedLink by mutableStateOf<String?>(null)
    private var wifiOnly by mutableStateOf(false)
    private var folderLabel by mutableStateOf("App downloads")

    private val folderPicker = registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
        if (uri != null) {
            val access = Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
            runCatching { contentResolver.takePersistableUriPermission(uri, access) }
            val displayName =
                uri.lastPathSegment?.substringAfterLast(':')?.ifBlank { "Selected folder" } ?: "Selected folder"
            repository.setDownloadTree(uri, displayName)
            folderLabel = displayName
        }
    }

    private val notificationPermission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        sharedLink = readSharedLink(intent)
        wifiOnly = repository.wifiOnly
        folderLabel = repository.downloadFolderLabel
        CoreForegroundService.start(this)
        if (Build.VERSION.SDK_INT >= 33 &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }

        setContent {
            val tasks by repository.tasks.collectAsState()
            val torrents by repository.torrents.collectAsState()
            val videoDownloads by repository.videoDownloads.collectAsState()
            val videoEngineUpdate by repository.videoEngineUpdate.collectAsState()
            val message by repository.message.collectAsState()
            DownloadHome(
                sharedLink = sharedLink,
                tasks = tasks,
                torrents = torrents,
                videoDownloads = videoDownloads,
                videoSitesEnabled = BuildConfig.VIDEO_SITE_SUPPORT,
                videoEngineVersion = BuildConfig.YTDLP_ANDROID_VERSION,
                ffmpegEngineVersion = BuildConfig.FFMPEG_ANDROID_VERSION,
                videoEngineUpdate = videoEngineUpdate,
                message = message,
                wifiOnlyInitial = wifiOnly,
                folderLabel = folderLabel,
                onAddUrl = { url, wifi -> repository.addUrl(url, wifi) },
                onAddMagnet = repository::addMagnet,
                onAddVideoUrl = repository::addVideoSite,
                onAddTorrentFile = repository::addTorrentFile,
                onPause = { id -> tasks.firstOrNull { it.id == id }?.let(repository::pause) },
                onResume = { id -> tasks.firstOrNull { it.id == id }?.let(repository::resume) },
                onCancel = { id -> tasks.firstOrNull { it.id == id }?.let(repository::cancel) },
                onPauseTorrent = { id -> torrents.firstOrNull { it.id == id }?.let(repository::pauseTorrent) },
                onResumeTorrent = { id -> torrents.firstOrNull { it.id == id }?.let(repository::resumeTorrent) },
                onRemoveTorrent = { id -> torrents.firstOrNull { it.id == id }?.let(repository::removeTorrent) },
                onResumeVideo = repository::resumeVideo,
                onCancelVideo = repository::cancelVideo,
                onRemoveVideo = repository::removeVideo,
                onPlayTorrent = { torrentId, fileId ->
                    repository.openTorrent(torrentId, fileId) { streamUrl ->
                        if (streamUrl != null) {
                            runOnUiThread {
                                startActivity(Intent(this, PlayerActivity::class.java).setData(Uri.parse(streamUrl)))
                            }
                        }
                    }
                },
                onWifiOnlyChange = { enabled ->
                    wifiOnly = enabled
                    repository.setWifiOnly(enabled)
                    startService(
                        Intent(
                            this,
                            CoreForegroundService::class.java
                        ).setAction(CoreForegroundService.ACTION_UPDATE_NETWORK_POLICY)
                    )
                },
                onChooseFolder = { folderPicker.launch(null) },
                onCheckVideoEngineUpdate = repository::checkVideoEngineUpdate,
                onPlayFile = ::openDownload,
                onShareHandled = { sharedLink = null },
                onOpenBrowser = { startActivity(Intent(this, BrowserActivity::class.java)) }
            )
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        sharedLink = readSharedLink(intent)
    }

    private fun openDownload(id: Long, fallbackPath: String) {
        val task = repository.tasks.value.firstOrNull { it.id == id }
        val uri = task?.let(repository::playbackUri)
            ?: repository.videoPlaybackRef(id)?.let(Uri::parse)
            ?: if (fallbackPath.startsWith(
                    "content://"
                )
            ) {
                Uri.parse(fallbackPath)
            } else {
                Uri.fromFile(java.io.File(fallbackPath))
            }
        startActivity(
            Intent(this, PlayerActivity::class.java)
                .setData(uri)
                .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        )
    }

    private fun readSharedLink(intent: Intent?): String? = when (intent?.action) {
        Intent.ACTION_SEND -> intent.getStringExtra(Intent.EXTRA_TEXT)
        Intent.ACTION_VIEW -> intent.dataString
        else -> null
    }
}
