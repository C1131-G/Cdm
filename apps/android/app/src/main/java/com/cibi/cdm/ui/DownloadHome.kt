@file:Suppress("ktlint:standard:function-naming")

package com.cibi.cdm.ui

import android.net.Uri
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Download
import androidx.compose.material.icons.rounded.FolderOpen
import androidx.compose.material.icons.rounded.Language
import androidx.compose.material.icons.rounded.Pause
import androidx.compose.material.icons.rounded.PlayArrow
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.AssistChip
import androidx.compose.material3.AssistChipDefaults
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.cibi.cdm.data.DownloadState
import com.cibi.cdm.data.DownloadTask
import com.cibi.cdm.data.TorrentEntry
import com.cibi.cdm.data.VideoDownload
import com.cibi.cdm.data.VideoDownloadStatus
import kotlin.math.roundToInt

private val Accent = Color(0xFF5856D6)
private val Good = Color(0xFF248A3D)

private enum class DownloadFilter(val label: String) {
    All("All"),
    Active("Active"),
    Done("Done"),
    Torrents("Torrents"),
    Video("Video")
}

private data class DownloadItem(
    val id: String,
    val name: String,
    val detail: String,
    val progress: Float,
    val speed: String,
    val kind: DownloadFilter = DownloadFilter.All,
    val complete: Boolean = false,
    val paused: Boolean = false,
    val queued: Boolean = false,
    val failed: Boolean = false,
    val active: Boolean = false,
    val taskId: Long? = null,
    val torrentId: Int? = null,
    val torrentFileId: Int? = null,
    val videoDownloadId: Long? = null,
    val filePath: String? = null
)

@Composable
fun DownloadTheme(content: @Composable () -> Unit) {
    val dark = isSystemInDarkTheme()
    val grouped = if (dark) Color.Black else Color(0xFFF2F2F7)
    val cell = if (dark) Color(0xFF1C1C1E) else Color.White
    val secondary = if (dark) Color(0xFF98989F) else Color(0xFF6E6E73)
    val fill = if (dark) Color(0xFF2C2C2E) else Color(0xFFE9E9EE)
    val scheme = if (dark) {
        darkColorScheme(
            primary = Color(0xFF7D7AFF),
            onPrimary = Color.White,
            primaryContainer = Color(0xFF26254F),
            onPrimaryContainer = Color(0xFFD9D8FF),
            background = grouped,
            onBackground = Color.White,
            surface = cell,
            onSurface = Color.White,
            surfaceVariant = fill,
            onSurfaceVariant = secondary,
            outline = Color(0xFF38383A)
        )
    } else {
        lightColorScheme(
            primary = Accent,
            onPrimary = Color.White,
            primaryContainer = Color(0xFFE6E6FA),
            onPrimaryContainer = Color(0xFF2E2C8F),
            background = grouped,
            onBackground = Color(0xFF111114),
            surface = cell,
            onSurface = Color(0xFF111114),
            surfaceVariant = fill,
            onSurfaceVariant = secondary,
            outline = Color(0xFFC6C6C8)
        )
    }
    MaterialTheme(
        colorScheme = scheme,
        typography = MaterialTheme.typography.copy(
            headlineLarge = MaterialTheme.typography.headlineLarge.copy(
                fontSize = 34.sp,
                lineHeight = 41.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = (-0.6).sp
            ),
            headlineSmall = MaterialTheme.typography.headlineSmall.copy(
                fontSize = 22.sp,
                lineHeight = 28.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = (-0.3).sp
            ),
            titleMedium = MaterialTheme.typography.titleMedium.copy(
                fontSize = 17.sp,
                lineHeight = 22.sp,
                fontWeight = FontWeight.SemiBold
            ),
            bodyMedium = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, lineHeight = 20.sp),
            labelMedium = MaterialTheme.typography.labelMedium.copy(fontSize = 13.sp)
        ),
        content = content
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun DownloadHome(
    sharedLink: String? = null,
    tasks: List<DownloadTask> = emptyList(),
    torrents: List<TorrentEntry> = emptyList(),
    videoDownloads: List<VideoDownload> = emptyList(),
    videoSitesEnabled: Boolean = false,
    videoEngineVersion: String = "not-included",
    ffmpegEngineVersion: String = "not-included",
    videoEngineUpdate: String? = null,
    message: String? = null,
    wifiOnlyInitial: Boolean = false,
    folderLabel: String = "App downloads",
    onAddUrl: (String, Boolean) -> Unit = { _, _ -> },
    onAddMagnet: (String, Boolean) -> Unit = { _, _ -> },
    onAddVideoUrl: (String, Boolean, Int) -> Unit = { _, _, _ -> },
    onAddTorrentFile: (Uri, Boolean) -> Unit = { _, _ -> },
    onPause: (Long) -> Unit = {},
    onResume: (Long) -> Unit = {},
    onCancel: (Long) -> Unit = {},
    onPauseTorrent: (Int) -> Unit = {},
    onResumeTorrent: (Int) -> Unit = {},
    onRemoveTorrent: (Int) -> Unit = {},
    onResumeVideo: (Long) -> Unit = {},
    onCancelVideo: (Long) -> Unit = {},
    onRemoveVideo: (Long) -> Unit = {},
    onPlayTorrent: (Int, Int) -> Unit = { _, _ -> },
    onWifiOnlyChange: (Boolean) -> Unit = {},
    onChooseFolder: () -> Unit = {},
    onCheckVideoEngineUpdate: () -> Unit = {},
    onPlayFile: (Long, String) -> Unit = { _, _ -> },
    onShareHandled: () -> Unit = {},
    onOpenBrowser: () -> Unit = {}
) {
    var selected by rememberSaveable { mutableStateOf(DownloadFilter.All) }
    var showAddSheet by rememberSaveable { mutableStateOf(false) }
    var showSettings by rememberSaveable { mutableStateOf(false) }
    var link by rememberSaveable { mutableStateOf("") }
    var wifiOnly by rememberSaveable { mutableStateOf(wifiOnlyInitial) }
    var videoMaxHeight by rememberSaveable { mutableStateOf(720) }
    var linkError by rememberSaveable { mutableStateOf<String?>(null) }

    LaunchedEffect(wifiOnlyInitial) { wifiOnly = wifiOnlyInitial }

    LaunchedEffect(sharedLink) {
        if (!sharedLink.isNullOrBlank()) {
            link = sharedLink
            showAddSheet = true
            onShareHandled()
        }
    }

    val downloadItems = tasks.map { task ->
        val size = task.sizeBytes?.let(::formatBytes) ?: "Size unknown"
        val detail = when (task.state) {
            DownloadState.RUNNING -> "${formatBytes(task.doneBytes)} of $size · ${formatRate(task.rateBytesPerSecond)}"
            DownloadState.QUEUED -> "Waiting in queue · $size"
            DownloadState.PAUSED -> "Paused · ${formatBytes(task.doneBytes)} of $size"
            DownloadState.COMPLETED -> "$size · Downloaded"
            DownloadState.FAILED -> task.error ?: "Download failed"
            DownloadState.CANCELLED -> "Cancelled"
        }
        DownloadItem(
            id = "http-${task.id}",
            name = task.name,
            detail = detail,
            progress = task.fraction,
            speed = formatRate(task.rateBytesPerSecond),
            kind = if (task.url.contains(".m3u8") ||
                task.url.contains(".mpd")
            ) {
                DownloadFilter.Video
            } else {
                DownloadFilter.All
            },
            complete = task.state == DownloadState.COMPLETED,
            paused = task.state == DownloadState.PAUSED,
            queued = task.state == DownloadState.QUEUED,
            failed = task.state == DownloadState.FAILED,
            active = task.state == DownloadState.RUNNING || task.state == DownloadState.QUEUED,
            taskId = task.id,
            filePath = when (task.state) {
                DownloadState.COMPLETED -> task.completedFile.absolutePath
                else -> task.partialFile.absolutePath
            }
        )
    }
    val torrentItems = torrents.map { torrent ->
        val state = when {
            torrent.finished -> "Complete · Seeding"
            torrent.paused -> "Paused"
            else -> "Torrent · ${formatBytes(torrent.progressBytes)} of ${formatBytes(torrent.totalBytes)}"
        }
        DownloadItem(
            id = "torrent-${torrent.id}",
            name = torrent.name,
            detail = state,
            progress = torrent.fraction,
            speed = "",
            kind = DownloadFilter.Torrents,
            complete = torrent.finished,
            paused = torrent.paused,
            active = !torrent.finished && !torrent.paused,
            torrentId = torrent.id,
            torrentFileId = torrent.playableFile?.index,
            filePath = torrent.playableFile?.path
        )
    }
    val videoItems = videoDownloads.map { video ->
        val paused = video.status == VideoDownloadStatus.PAUSED || video.status == VideoDownloadStatus.QUEUED
        DownloadItem(
            id = "video-${video.id}",
            name = video.name,
            detail = when (video.status) {
                VideoDownloadStatus.QUEUED -> "Waiting for Wi-Fi"
                VideoDownloadStatus.RUNNING -> "Video site · ${(video.progress * 100).toInt()}%"
                VideoDownloadStatus.PAUSED -> "Paused · ${(video.progress * 100).toInt()}%"
                VideoDownloadStatus.COMPLETED -> "Video · Downloaded"
                VideoDownloadStatus.FAILED -> video.error ?: "Video download failed"
                VideoDownloadStatus.CANCELLED -> "Cancelled"
            },
            progress = video.progress,
            speed = "",
            kind = DownloadFilter.Video,
            complete = video.status == VideoDownloadStatus.COMPLETED,
            paused = paused,
            queued = video.status == VideoDownloadStatus.QUEUED,
            failed = video.status == VideoDownloadStatus.FAILED || video.status == VideoDownloadStatus.CANCELLED,
            active = video.status == VideoDownloadStatus.RUNNING || video.status == VideoDownloadStatus.QUEUED,
            videoDownloadId = video.id,
            filePath = video.playbackRef
        )
    }
    val allItems = downloadItems + torrentItems + videoItems
    val visibleItems = allItems.filter { item ->
        when (selected) {
            DownloadFilter.All -> true
            DownloadFilter.Active -> item.active
            DownloadFilter.Done -> item.complete
            DownloadFilter.Torrents, DownloadFilter.Video -> item.kind == selected
        }
    }

    Scaffold(
        containerColor = MaterialTheme.colorScheme.background,
        floatingActionButton = {
            if (!showSettings) {
                FloatingActionButton(
                    onClick = { showAddSheet = true },
                    containerColor = MaterialTheme.colorScheme.primary,
                    contentColor = Color.White,
                    shape = CircleShape,
                    modifier = Modifier.size(56.dp)
                ) {
                    Icon(Icons.Rounded.Download, contentDescription = "Add download", modifier = Modifier.size(24.dp))
                }
            }
        }
    ) { insets ->
        Column(modifier = Modifier.fillMaxSize().padding(insets).padding(horizontal = 20.dp)) {
            if (showSettings) {
                SettingsScreen(
                    wifiOnly = wifiOnly,
                    folderLabel = folderLabel,
                    videoSitesEnabled = videoSitesEnabled,
                    videoEngineVersion = videoEngineVersion,
                    ffmpegEngineVersion = ffmpegEngineVersion,
                    videoEngineUpdate = videoEngineUpdate,
                    onWifiOnlyChange = {
                        wifiOnly = it
                        onWifiOnlyChange(it)
                    },
                    onChooseFolder = onChooseFolder,
                    onCheckVideoEngineUpdate = onCheckVideoEngineUpdate,
                    onBack = { showSettings = false }
                )
            } else {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                    horizontalArrangement = Arrangement.End,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    IconButton(onClick = onOpenBrowser) {
                        Icon(Icons.Rounded.Language, contentDescription = "Open browser", tint = Accent)
                    }
                    IconButton(onClick = { showSettings = true }) {
                        Icon(Icons.Rounded.Settings, contentDescription = "Settings", tint = Accent)
                    }
                }
                Text("Downloads", style = MaterialTheme.typography.headlineLarge)
                Text(
                    "Your files, all in one place.",
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodyMedium
                )
                if (message != null) {
                    Spacer(Modifier.height(8.dp))
                    Text(message, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall)
                }
                Spacer(Modifier.height(18.dp))
                Row(
                    modifier = Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(7.dp)
                ) {
                    DownloadFilter.entries.forEach { filter ->
                        val active = filter == selected
                        AssistChip(
                            onClick = { selected = filter },
                            label = { Text(filter.label) },
                            shape = CircleShape,
                            colors = AssistChipDefaults.assistChipColors(
                                containerColor = if (active) {
                                    MaterialTheme.colorScheme.primary
                                } else {
                                    MaterialTheme.colorScheme.surface
                                },
                                labelColor = if (active) Color.White else MaterialTheme.colorScheme.onSurfaceVariant
                            ),
                            border = null
                        )
                    }
                }
                val sectionTitle = when (selected) {
                    DownloadFilter.All, DownloadFilter.Active -> "IN PROGRESS"
                    DownloadFilter.Done -> "COMPLETED"
                    DownloadFilter.Torrents -> "TORRENTS"
                    DownloadFilter.Video -> "VIDEO DOWNLOADS"
                }
                Text(
                    sectionTitle,
                    modifier = Modifier.padding(top = 22.dp, bottom = 8.dp),
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    fontSize = 12.sp,
                    letterSpacing = 0.5.sp,
                    fontWeight = FontWeight.Medium
                )
                androidx.compose.foundation.lazy.LazyColumn(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    items(visibleItems.size, key = { visibleItems[it].id }) { index ->
                        val item = visibleItems[index]
                        DownloadCard(
                            item = item,
                            onTogglePause = {
                                item.taskId?.let { if (item.paused || item.queued) onResume(it) else onPause(it) }
                                item.torrentId?.let { if (item.paused) onResumeTorrent(it) else onPauseTorrent(it) }
                                item.videoDownloadId?.let { if (item.paused) onResumeVideo(it) else onCancelVideo(it) }
                            },
                            onRemove = {
                                item.taskId?.let(onCancel)
                                item.torrentId?.let(onRemoveTorrent)
                                item.videoDownloadId?.let(onRemoveVideo)
                            },
                            onOpen = {
                                when {
                                    item.torrentId != null && item.torrentFileId != null -> onPlayTorrent(
                                        item.torrentId,
                                        item.torrentFileId
                                    )
                                    item.taskId != null && item.filePath != null -> onPlayFile(
                                        item.taskId,
                                        item.filePath
                                    )
                                }
                            }
                        )
                    }
                    if (visibleItems.isEmpty()) {
                        item { EmptyDownloads(selected) }
                    }
                    item {
                        Spacer(Modifier.height(8.dp))
                        Text(
                            "Downloads are stored on this device.",
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            style = MaterialTheme.typography.bodySmall,
                            modifier = Modifier.padding(horizontal = 4.dp)
                        )
                    }
                }
            }
        }
    }

    if (showAddSheet) {
        AddDownloadSheet(
            link = link,
            error = linkError,
            wifiOnly = wifiOnly,
            folderLabel = folderLabel,
            videoSitesEnabled = videoSitesEnabled,
            videoMaxHeight = videoMaxHeight,
            onLinkChange = {
                link = it
                linkError = null
            },
            onVideoMaxHeightChange = { videoMaxHeight = it },
            onWifiOnlyChange = {
                wifiOnly = it
                onWifiOnlyChange(it)
            },
            onDismiss = {
                showAddSheet = false
                linkError = null
            },
            onAdd = {
                val normalized = link.trim()
                val valid =
                    normalized.startsWith("https://") || normalized.startsWith("http://") ||
                        normalized.startsWith("magnet:") ||
                        normalized.startsWith("content://")
                if (!valid) {
                    linkError = "Enter an http, https, or magnet link."
                } else {
                    when {
                        normalized.startsWith("magnet:") -> onAddMagnet(normalized, wifiOnly)
                        normalized.startsWith("content://") -> onAddTorrentFile(Uri.parse(normalized), wifiOnly)
                        else -> onAddUrl(normalized, wifiOnly)
                    }
                    selected = DownloadFilter.All
                    link = ""
                    showAddSheet = false
                    linkError = null
                }
            },
            onAddVideo = {
                val normalized = link.trim()
                if (normalized.startsWith("http://") || normalized.startsWith("https://")) {
                    onAddVideoUrl(normalized, wifiOnly, videoMaxHeight)
                    selected = DownloadFilter.Video
                    link = ""
                    showAddSheet = false
                    linkError = null
                } else {
                    linkError = "Enter an http or https video page link."
                }
            }
        )
    }
}

@Composable
private fun EmptyDownloads(filter: DownloadFilter) {
    Surface(
        color = MaterialTheme.colorScheme.surface,
        shape = RoundedCornerShape(22.dp),
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(
            modifier = Modifier.padding(horizontal = 22.dp, vertical = 26.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            Icon(Icons.Rounded.Download, contentDescription = null, tint = Accent, modifier = Modifier.size(28.dp))
            Spacer(Modifier.height(10.dp))
            Text(
                if (filter ==
                    DownloadFilter.Done
                ) {
                    "Nothing finished yet"
                } else {
                    "No downloads here"
                },
                style = MaterialTheme.typography.titleMedium
            )
            Text(
                "Tap + or share a link to add one.",
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                style = MaterialTheme.typography.bodyMedium
            )
        }
    }
}

@Composable
private fun DownloadCard(item: DownloadItem, onTogglePause: () -> Unit, onRemove: () -> Unit, onOpen: () -> Unit) {
    Surface(
        color = MaterialTheme.colorScheme.surface,
        shape = RoundedCornerShape(22.dp),
        modifier = Modifier.fillMaxWidth().clickable(enabled = item.filePath != null, onClick = onOpen)
    ) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    modifier = Modifier.size(
                        42.dp
                    ).clip(RoundedCornerShape(13.dp)).background(MaterialTheme.colorScheme.primaryContainer),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        if (item.complete) Icons.Rounded.CheckCircle else Icons.Rounded.Download,
                        contentDescription = null,
                        tint = if (item.complete) Good else Accent,
                        modifier = Modifier.size(21.dp)
                    )
                }
                Column(Modifier.weight(1f).padding(start = 12.dp)) {
                    Text(item.name, style = MaterialTheme.typography.titleMedium, maxLines = 1)
                    Text(
                        item.detail,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall,
                        maxLines = 2
                    )
                }
                val removeOrCancel = item.complete || item.failed || (item.videoDownloadId != null && !item.paused)
                IconButton(onClick = if (removeOrCancel) onRemove else onTogglePause) {
                    Icon(
                        when {
                            removeOrCancel -> Icons.Rounded.Close
                            item.paused -> Icons.Rounded.PlayArrow
                            else -> Icons.Rounded.Pause
                        },
                        contentDescription = when {
                            item.complete || item.failed -> "Remove download"
                            item.videoDownloadId != null && !item.paused -> "Cancel video download"
                            item.paused -> "Resume download"
                            else -> "Pause download"
                        },
                        tint = MaterialTheme.colorScheme.onSurfaceVariant
                    )
                }
            }
            Spacer(Modifier.height(12.dp))
            LinearProgressIndicator(
                progress = { item.progress },
                modifier = Modifier.fillMaxWidth().height(4.dp).clip(CircleShape),
                color = if (item.complete) Good else Accent,
                trackColor = MaterialTheme.colorScheme.surfaceVariant
            )
            Row(
                modifier = Modifier.fillMaxWidth().padding(top = 8.dp),
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    when {
                        item.complete -> "Complete"
                        item.queued -> "Queued"
                        item.paused -> "Paused · ${(item.progress * 100).toInt()}%"
                        else -> "${(item.progress * 100).toInt()}%"
                    },
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.labelMedium
                )
                Text(
                    if (item.paused) "Paused" else item.speed,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.labelMedium
                )
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun AddDownloadSheet(
    link: String,
    error: String?,
    wifiOnly: Boolean,
    folderLabel: String,
    videoSitesEnabled: Boolean,
    videoMaxHeight: Int,
    onLinkChange: (String) -> Unit,
    onVideoMaxHeightChange: (Int) -> Unit,
    onWifiOnlyChange: (Boolean) -> Unit,
    onDismiss: () -> Unit,
    onAdd: () -> Unit,
    onAddVideo: () -> Unit
) {
    ModalBottomSheet(onDismissRequest = onDismiss, containerColor = MaterialTheme.colorScheme.background) {
        Column(
            modifier = Modifier.fillMaxWidth().padding(horizontal = 20.dp).padding(bottom = 18.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                TextButton(onClick = onDismiss) { Text("Cancel", fontWeight = FontWeight.Normal) }
                Text("New download", style = MaterialTheme.typography.titleMedium, modifier = Modifier.weight(1f))
                Spacer(Modifier.size(64.dp))
            }
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text("Paste a link", style = MaterialTheme.typography.headlineSmall)
                Text(
                    "Direct files, magnets, and supported video links.",
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    style = MaterialTheme.typography.bodyMedium
                )
            }
            OutlinedTextField(
                value = link,
                onValueChange = onLinkChange,
                modifier = Modifier.fillMaxWidth(),
                minLines = 2,
                maxLines = 4,
                label = { Text("Link") },
                placeholder = { Text("https://example.com/file.zip") },
                isError = error != null,
                supportingText = error?.let { message -> ({ Text(message) }) },
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { onAdd() }),
                shape = RoundedCornerShape(14.dp)
            )
            if (videoSitesEnabled) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        "Max quality",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodyMedium
                    )
                    listOf(480, 720, 1080).forEach { height ->
                        AssistChip(
                            onClick = { onVideoMaxHeightChange(height) },
                            label = { Text("${height}p") },
                            shape = CircleShape,
                            colors = AssistChipDefaults.assistChipColors(
                                containerColor = if (videoMaxHeight ==
                                    height
                                ) {
                                    MaterialTheme.colorScheme.primary
                                } else {
                                    MaterialTheme.colorScheme.surface
                                },
                                labelColor = if (videoMaxHeight ==
                                    height
                                ) {
                                    Color.White
                                } else {
                                    MaterialTheme.colorScheme.onSurfaceVariant
                                }
                            ),
                            border = null
                        )
                    }
                }
            }
            Surface(
                color = MaterialTheme.colorScheme.surface,
                shape = RoundedCornerShape(18.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column {
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 11.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Icon(Icons.Rounded.FolderOpen, contentDescription = null, tint = Accent)
                        Column(Modifier.weight(1f).padding(start = 12.dp)) {
                            Text("Save location", style = MaterialTheme.typography.bodyMedium)
                            Text(
                                folderLabel,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                style = MaterialTheme.typography.bodySmall
                            )
                        }
                    }
                    androidx.compose.material3.HorizontalDivider(color = MaterialTheme.colorScheme.outline)
                    Row(
                        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Column(Modifier.weight(1f)) {
                            Text("Wi-Fi only", style = MaterialTheme.typography.bodyMedium)
                            Text(
                                "Wait for Wi-Fi before downloading",
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                                style = MaterialTheme.typography.bodySmall
                            )
                        }
                        Switch(checked = wifiOnly, onCheckedChange = onWifiOnlyChange)
                    }
                }
            }
            Button(
                onClick = onAdd,
                enabled = link.isNotBlank(),
                modifier = Modifier.fillMaxWidth().height(52.dp),
                shape = RoundedCornerShape(16.dp),
                colors = ButtonDefaults.buttonColors(containerColor = Accent)
            ) { Text("Add to downloads", style = MaterialTheme.typography.labelLarge) }
            if (videoSitesEnabled) {
                TextButton(onClick = onAddVideo, modifier = Modifier.fillMaxWidth()) {
                    Text("Download video site link")
                }
            }
        }
    }
}

@Composable
private fun SettingsScreen(
    wifiOnly: Boolean,
    folderLabel: String,
    videoSitesEnabled: Boolean,
    videoEngineVersion: String,
    ffmpegEngineVersion: String,
    videoEngineUpdate: String?,
    onWifiOnlyChange: (Boolean) -> Unit,
    onChooseFolder: () -> Unit,
    onCheckVideoEngineUpdate: () -> Unit,
    onBack: () -> Unit
) {
    Column(modifier = Modifier.fillMaxSize()) {
        Row(
            modifier = Modifier.fillMaxWidth().height(48.dp),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically
        ) {
            TextButton(onClick = onBack) { Text("Downloads", fontWeight = FontWeight.Normal) }
            Text("Settings", style = MaterialTheme.typography.titleMedium)
            Spacer(Modifier.size(82.dp))
        }
        Spacer(Modifier.height(8.dp))
        Text("Settings", style = MaterialTheme.typography.headlineLarge)
        Text(
            "Make downloads work your way.",
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodyMedium
        )
        Text(
            "DOWNLOADS",
            modifier = Modifier.padding(top = 24.dp, bottom = 8.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            fontSize = 12.sp,
            letterSpacing = 0.5.sp,
            fontWeight = FontWeight.Medium
        )
        Surface(
            color = MaterialTheme.colorScheme.surface,
            shape = RoundedCornerShape(22.dp),
            modifier = Modifier.fillMaxWidth()
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 12.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Column(Modifier.weight(1f)) {
                    Text("Wi-Fi only", style = MaterialTheme.typography.bodyLarge)
                    Text(
                        "Use mobile data only when this is off.",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall
                    )
                }
                Switch(checked = wifiOnly, onCheckedChange = onWifiOnlyChange)
            }
        }
        Text(
            "STORAGE",
            modifier = Modifier.padding(top = 24.dp, bottom = 8.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            fontSize = 12.sp,
            letterSpacing = 0.5.sp,
            fontWeight = FontWeight.Medium
        )
        Surface(
            color = MaterialTheme.colorScheme.surface,
            shape = RoundedCornerShape(22.dp),
            modifier = Modifier.fillMaxWidth().clickable(onClick = onChooseFolder)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 15.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Icon(Icons.Rounded.FolderOpen, contentDescription = null, tint = Accent)
                Column(Modifier.weight(1f).padding(start = 12.dp)) {
                    Text("Download folder", style = MaterialTheme.typography.bodyLarge)
                    Text(
                        folderLabel,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall
                    )
                }
            }
        }
        if (videoSitesEnabled) {
            Text(
                "VIDEO SITES",
                modifier = Modifier.padding(top = 24.dp, bottom = 8.dp),
                color = MaterialTheme.colorScheme.onSurfaceVariant,
                fontSize = 12.sp,
                letterSpacing = 0.5.sp,
                fontWeight = FontWeight.Medium
            )
            Surface(
                color = MaterialTheme.colorScheme.surface,
                shape = RoundedCornerShape(22.dp),
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(Modifier.padding(horizontal = 16.dp, vertical = 14.dp)) {
                    Text(
                        "yt-dlp $videoEngineVersion · FFmpeg $ffmpegEngineVersion",
                        style = MaterialTheme.typography.bodyLarge
                    )
                    Text(
                        "Update bundled video tools with a Cdm Video app update.",
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                        style = MaterialTheme.typography.bodySmall
                    )
                    TextButton(onClick = onCheckVideoEngineUpdate, modifier = Modifier.align(Alignment.End)) {
                        Text("Check for updates")
                    }
                    if (videoEngineUpdate != null) {
                        Text(
                            videoEngineUpdate,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                            style = MaterialTheme.typography.bodySmall
                        )
                    }
                }
            }
        }
        var openSourceNotices by remember { mutableStateOf<String?>(null) }
        val context = LocalContext.current
        TextButton(
            onClick = {
                val assets = context.assets
                val notices = listOf(
                    "opensource/THIRD-PARTY-NOTICES.txt",
                    "opensource/ytdlp/LICENSE.txt",
                    "opensource/ytdlp/THIRD-PARTY-NOTICES.txt"
                )
                    .mapNotNull { path ->
                        runCatching { assets.open(path).bufferedReader().use { it.readText() } }.getOrNull()
                    }
                    .distinct()
                val ffmpegNotices = runCatching {
                    val rawResources = Class.forName("com.cibi.cdm.R\$raw")
                    rawResources.declaredFields
                        .filter { it.name.startsWith("license") || it.name == "source" }
                        .sortedBy { it.name }
                        .mapNotNull { field ->
                            runCatching {
                                val text = context.resources.openRawResource(field.getInt(null)).bufferedReader().use {
                                    it.readText()
                                }
                                "${field.name}\n\n$text"
                            }.getOrNull()
                        }
                }.getOrDefault(emptyList())
                openSourceNotices = (notices + ffmpegNotices).joinToString("\n\n")
            },
            modifier = Modifier.padding(top = 12.dp)
        ) { Text("Open-source licenses") }
        openSourceNotices?.let { notices ->
            AlertDialog(
                onDismissRequest = { openSourceNotices = null },
                title = { Text("Open-source licenses") },
                text = {
                    Text(
                        notices.ifBlank {
                            "License notices are available in the app assets and Cdm source repository."
                        },
                        modifier = Modifier.heightIn(max = 420.dp).verticalScroll(rememberScrollState()),
                        style = MaterialTheme.typography.bodySmall
                    )
                },
                confirmButton = { TextButton(onClick = { openSourceNotices = null }) { Text("Done") } }
            )
        }
        Text(
            "Downloads run in the background and save to your selected folder.",
            modifier = Modifier.padding(top = 18.dp, start = 4.dp, end = 4.dp),
            color = MaterialTheme.colorScheme.onSurfaceVariant,
            style = MaterialTheme.typography.bodySmall
        )
    }
}

private fun formatBytes(bytes: Long): String {
    if (bytes < 0) return "Unknown size"
    val units = listOf("B", "KB", "MB", "GB", "TB")
    var value = bytes.toDouble()
    var unit = 0
    while (value >= 1024 && unit < units.lastIndex) {
        value /= 1024
        unit++
    }
    return if (unit == 0) "$bytes ${units[unit]}" else "%.1f %s".format(value, units[unit])
}

private fun formatRate(bytesPerSecond: Double): String =
    if (bytesPerSecond <= 0) "—" else "${formatBytes(bytesPerSecond.roundToInt().toLong())}/s"
