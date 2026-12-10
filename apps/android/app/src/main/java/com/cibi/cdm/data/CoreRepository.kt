package com.cibi.cdm.data

import android.content.Context
import android.net.Uri
import android.os.Environment
import android.util.Log
import androidx.documentfile.provider.DocumentFile
import com.cibi.cdm.BuildConfig
import com.cibi.cdm.bridge.NativeCore
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

class CoreRepository(context: Context) {
    private val appContext = context.applicationContext
    private val preferences = appContext.getSharedPreferences("cdm-android", Context.MODE_PRIVATE)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private val startMutex = Mutex()
    private val _tasks = MutableStateFlow<List<DownloadTask>>(emptyList())
    private val _torrents = MutableStateFlow<List<TorrentEntry>>(emptyList())
    private val _videoDownloads = MutableStateFlow<List<VideoDownload>>(loadVideoDownloads())
    private val _videoEngineUpdate = MutableStateFlow<String?>(null)
    private val _message = MutableStateFlow<String?>(null)
    private val _ready = MutableStateFlow(false)
    private val rates = ConcurrentHashMap<Long, Double>()
    private val torrentSourcesById = ConcurrentHashMap<Int, String>()
    private val videoJobs = ConcurrentHashMap<Long, VideoSiteJob>()
    private val startingVideoIds = ConcurrentHashMap.newKeySet<Long>()
    private val cancelledVideoIds = ConcurrentHashMap.newKeySet<Long>()
    private val wifiPausedVideoIds = ConcurrentHashMap.newKeySet<Long>()
    private val nextVideoId = AtomicLong(System.currentTimeMillis())
    val tasks = _tasks.asStateFlow()
    val torrents = _torrents.asStateFlow()
    val videoDownloads = _videoDownloads.asStateFlow()
    val videoEngineUpdate = _videoEngineUpdate.asStateFlow()
    val message = _message.asStateFlow()
    val ready = _ready.asStateFlow()
    private var eventJob: Job? = null

    val outputDirectory: String
        get() = appContext.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)?.absolutePath
            ?: appContext.filesDir.resolve("downloads").absolutePath

    val wifiOnly: Boolean
        get() = preferences.getBoolean(KEY_WIFI_ONLY, false)

    val downloadFolderLabel: String
        get() = preferences.getString(KEY_DOWNLOAD_TREE_LABEL, null) ?: "App downloads"

    suspend fun start() {
        startMutex.withLock {
            if (_ready.value) return@withLock
            try {
                val dataDir = appContext.filesDir.resolve("engine").apply { mkdirs() }
                val result = withContext(Dispatchers.IO) {
                    NativeCore.nativeStart(dataDir.absolutePath, outputDirectory)
                }
                requireOk(result)
                _ready.value = true
                restoreTorrentSources()
                refreshTasks()
                refreshTorrents()
                eventJob?.cancel()
                eventJob = scope.launch {
                    while (true) {
                        val event = NativeCore.nativeNextEvent(1500)
                        if (event.isNotBlank()) handleEvent(event)
                        refreshTorrents()
                    }
                }
            } catch (error: Exception) {
                Log.e("CdmCore", "Could not start the download engine", error)
                _message.value = error.message ?: "Could not start the download engine."
            }
        }
    }

    fun addUrl(url: String, wifiOnly: Boolean, filename: String? = null) {
        scope.launch {
            runCatching {
                checkReady()
                val trimmedUrl = url.trim()
                if (Uri.parse(trimmedUrl).lastPathSegment?.endsWith(".torrent", ignoreCase = true) == true) {
                    addTorrentSource(JSONObject().put("type", "url").put("url", trimmedUrl), wifiOnly)
                    return@runCatching
                }
                val pausedForNetwork = wifiOnly && !isWifiConnected()
                val add = JSONObject()
                    .put("url", trimmedUrl)
                    .put("dest_dir", outputDirectory)
                    .put("filename", filename ?: JSONObject.NULL)
                    .put("paused", pausedForNetwork)
                add.put("type", "add")
                val added = request(add).getJSONObject("value")
                if (pausedForNetwork) recordPausedTask(added.getLong("id"))
                refreshTasks()
                _message.value = null
            }.onFailure { _message.value = it.message ?: "Could not add this link." }
        }
    }

    fun addVideoSite(url: String, wifiOnly: Boolean, maxHeight: Int) {
        val id = nextVideoId.incrementAndGet()
        val title = Uri.parse(url).host?.removePrefix("www.") ?: "Video download"
        val status = if (wifiOnly && !isWifiConnected()) VideoDownloadStatus.QUEUED else VideoDownloadStatus.RUNNING
        updateVideoDownload(VideoDownload(id, url.trim(), title, status, 0f, maxHeight.coerceIn(360, 2160)))
        if (status == VideoDownloadStatus.QUEUED) {
            _message.value = "Video download queued until Wi-Fi is available."
        } else {
            startVideoSiteDownload(id)
        }
    }

    fun resumeVideo(id: Long) {
        val download = _videoDownloads.value.firstOrNull { it.id == id } ?: return
        if (wifiOnly && !isWifiConnected()) {
            _message.value = "Wi-Fi only is on. This video will stay queued until Wi-Fi is available."
            return
        }
        cancelledVideoIds.remove(id)
        wifiPausedVideoIds.remove(id)
        updateVideoDownload(download.copy(status = VideoDownloadStatus.QUEUED, error = null))
        startVideoSiteDownload(id)
    }

    fun cancelVideo(id: Long) {
        wifiPausedVideoIds.remove(id)
        cancelledVideoIds.add(id)
        videoJobs.remove(id)?.cancel()
        _videoDownloads.value.firstOrNull { it.id == id }?.let { download ->
            updateVideoDownload(download.copy(status = VideoDownloadStatus.CANCELLED, error = null))
        }
    }

    fun removeVideo(id: Long) {
        cancelledVideoIds.add(id)
        videoJobs.remove(id)?.cancel()
        _videoDownloads.value = _videoDownloads.value.filterNot { it.id == id }
        persistVideoDownloads()
    }

    fun videoPlaybackRef(id: Long): String? = _videoDownloads.value.firstOrNull { it.id == id }?.playbackRef

    fun checkVideoEngineUpdate() {
        if (!BuildConfig.VIDEO_SITE_SUPPORT) return
        scope.launch {
            _videoEngineUpdate.value = "Checking for video-tool updates…"
            runCatching {
                val latestYtDlp = fetchLatestMavenVersion("yt-dlp-android")
                val latestFfmpeg = fetchLatestMavenVersion("ffmpeg-kit-full")
                val updates = buildList {
                    if (compareVersions(latestYtDlp, BuildConfig.YTDLP_ANDROID_VERSION) > 0) add("yt-dlp $latestYtDlp")
                    if (compareVersions(latestFfmpeg, BuildConfig.FFMPEG_ANDROID_VERSION) >
                        0
                    ) {
                        add("FFmpeg $latestFfmpeg")
                    }
                }
                if (updates.isEmpty()) {
                    "Video tools are current (yt-dlp ${BuildConfig.YTDLP_ANDROID_VERSION}, " +
                        "FFmpeg ${BuildConfig.FFMPEG_ANDROID_VERSION})."
                } else {
                    "${updates.joinToString()} available. Install the latest Cdm Video app to update the bundled tools."
                }
            }.onSuccess { _videoEngineUpdate.value = it }
                .onFailure { _videoEngineUpdate.value = it.message ?: "Could not check for updates." }
        }
    }

    private fun fetchLatestMavenVersion(artifact: String): String {
        val url = java.net.URL(
            "https://repo.maven.apache.org/maven2/dev/ffmpegkit-maintained/$artifact/maven-metadata.xml"
        )
        val connection = (url.openConnection() as java.net.HttpURLConnection).apply {
            connectTimeout = 8_000
            readTimeout = 8_000
            setRequestProperty("User-Agent", "Cdm-Android/${BuildConfig.VERSION_NAME}")
        }
        return try {
            val metadata = connection.inputStream.bufferedReader().use { it.readText() }
            Regex("<(?:latest|release)>([^<]+)</(?:latest|release)>").find(metadata)?.groupValues?.get(1)
                ?: error("Maven metadata for $artifact did not include a release version.")
        } finally {
            connection.disconnect()
        }
    }

    private fun compareVersions(left: String, right: String): Int {
        val leftParts = left.split('.').map { it.toIntOrNull() ?: 0 }
        val rightParts = right.split('.').map { it.toIntOrNull() ?: 0 }
        for (index in 0 until maxOf(leftParts.size, rightParts.size)) {
            val comparison = leftParts.getOrElse(index) { 0 }.compareTo(rightParts.getOrElse(index) { 0 })
            if (comparison != 0) return comparison
        }
        return 0
    }

    private fun startVideoSiteDownload(id: Long) {
        if (!startingVideoIds.add(id)) return
        scope.launch {
            val previous = _videoDownloads.value.firstOrNull { it.id == id }
            if (previous == null) {
                startingVideoIds.remove(id)
                return@launch
            }
            runCatching {
                check(BuildConfig.VIDEO_SITE_SUPPORT) { "Video-site downloads are not included in this Cdm build." }
                val engine = VideoSiteEngineFactory.createOrNull()
                    ?: error("The video-site engine is not available in this build.")
                val folder = File(outputDirectory, "video-$id").apply { mkdirs() }
                val template = File(folder, "%(title)s [%(id)s].%(ext)s")
                val job = engine.start(appContext, previous.url, template, previous.maxHeight) { progress, line ->
                    if (id in cancelledVideoIds || id in wifiPausedVideoIds) return@start
                    val current = _videoDownloads.value.firstOrNull { it.id == id } ?: return@start
                    val name = line.substringAfter("Destination:", "").trim().takeIf(String::isNotEmpty)
                        ?.let { File(it).name }
                        ?: current.name
                    updateVideoDownload(
                        current.copy(name = name, progress = progress, status = VideoDownloadStatus.RUNNING)
                    )
                }
                videoJobs[id] = job
                if (id in wifiPausedVideoIds || id in cancelledVideoIds) {
                    videoJobs.remove(id, job)
                    job.cancel()
                    throw java.util.concurrent.CancellationException("Video download paused before start.")
                }
                updateVideoDownload(previous.copy(status = VideoDownloadStatus.RUNNING, error = null))
                val success = job.awaitSuccess()
                videoJobs.remove(id, job)
                val file = folder.listFiles()?.filter(File::isFile)?.maxByOrNull(File::lastModified)
                check(success && file != null) { "yt-dlp could not download a playable file." }
                if (preferences.getString(KEY_DOWNLOAD_TREE_URI, null) != null) {
                    exportCompletedFile(id, file)
                }
                val playback = preferences.getString("file-uri-$id", null) ?: file.absolutePath
                val completed = _videoDownloads.value.firstOrNull { it.id == id } ?: previous
                updateVideoDownload(
                    completed.copy(
                        name = file.name,
                        progress = 1f,
                        status = VideoDownloadStatus.COMPLETED,
                        playbackRef = playback,
                        error = null
                    )
                )
            }.onFailure { error ->
                videoJobs.remove(id)
                val wasCancelled = cancelledVideoIds.remove(id)
                val wasWifiPaused = wifiPausedVideoIds.remove(id)
                val current = _videoDownloads.value.firstOrNull { it.id == id }
                if ((wasCancelled || wasWifiPaused) && current == null) return@onFailure
                val download = current ?: previous
                val status = when {
                    wasWifiPaused -> VideoDownloadStatus.QUEUED
                    wasCancelled || download.status == VideoDownloadStatus.CANCELLED -> VideoDownloadStatus.CANCELLED
                    else -> VideoDownloadStatus.FAILED
                }
                updateVideoDownload(
                    download.copy(
                        status = status,
                        error = if (status ==
                            VideoDownloadStatus.FAILED
                        ) {
                            error.cause?.message ?: error.message ?: "Video download failed."
                        } else {
                            null
                        }
                    )
                )
            }.also {
                startingVideoIds.remove(id)
                val current = _videoDownloads.value.firstOrNull { it.id == id }
                if (current?.status == VideoDownloadStatus.QUEUED && (!wifiOnly || isWifiConnected())) {
                    startVideoSiteDownload(id)
                }
            }
        }
    }

    private fun updateVideoDownload(download: VideoDownload) {
        _videoDownloads.value =
            (_videoDownloads.value.filterNot { it.id == download.id } + download).sortedByDescending { it.id }
        persistVideoDownloads()
    }

    private fun loadVideoDownloads(): List<VideoDownload> = runCatching {
        val saved = preferences.getString(KEY_VIDEO_DOWNLOADS, null) ?: return emptyList()
        val json = JSONArray(saved)
        buildList(json.length()) {
            for (index in 0 until json.length()) {
                val item = json.getJSONObject(index)
                val oldStatus = VideoDownloadStatus.valueOf(item.getString("status"))
                add(
                    VideoDownload(
                        id = item.getLong("id"),
                        url = item.getString("url"),
                        name = item.getString("name"),
                        status = if (oldStatus ==
                            VideoDownloadStatus.RUNNING
                        ) {
                            VideoDownloadStatus.PAUSED
                        } else {
                            oldStatus
                        },
                        progress = item.optDouble("progress").toFloat(),
                        maxHeight = item.optInt("maxHeight", 1080),
                        playbackRef = item.optString("playbackRef").takeUnless { it == "null" || it.isBlank() },
                        error = item.optString("error").takeUnless { it == "null" || it.isBlank() }
                    )
                )
            }
        }
    }.getOrDefault(emptyList())

    private fun persistVideoDownloads() {
        val json = JSONArray()
        _videoDownloads.value.forEach { item ->
            json.put(
                JSONObject()
                    .put("id", item.id)
                    .put("url", item.url)
                    .put("name", item.name)
                    .put("status", item.status.name)
                    .put("progress", item.progress)
                    .put("maxHeight", item.maxHeight)
                    .put("playbackRef", item.playbackRef ?: JSONObject.NULL)
                    .put("error", item.error ?: JSONObject.NULL)
            )
        }
        preferences.edit().putString(KEY_VIDEO_DOWNLOADS, json.toString()).apply()
    }

    fun addMagnet(uri: String, wifiOnly: Boolean) {
        scope.launch {
            runCatching {
                checkReady()
                val source = JSONObject().put("type", "magnet").put("uri", uri)
                addTorrentSource(source, wifiOnly)
            }.onFailure { _message.value = it.message ?: "Could not add this magnet." }
        }
    }

    fun addTorrentFile(uri: Uri, wifiOnly: Boolean) {
        scope.launch {
            runCatching {
                checkReady()
                val bytes = withContext(Dispatchers.IO) {
                    appContext.contentResolver.openInputStream(uri)?.use { stream -> stream.readBytes() }
                        ?: error("Could not read this torrent file.")
                }
                require(bytes.size <= 8 * 1024 * 1024) { "Torrent file is larger than the 8 MB limit." }
                val metadata = appContext.filesDir.resolve("torrent-metadata").apply { mkdirs() }
                val torrentFile = metadata.resolve("${java.util.UUID.randomUUID()}.torrent")
                withContext(Dispatchers.IO) { torrentFile.writeBytes(bytes) }
                addTorrentSource(JSONObject().put("type", "file").put("path", torrentFile.absolutePath), wifiOnly)
            }.onFailure { _message.value = it.message ?: "Could not open this torrent file." }
        }
    }

    fun pause(task: DownloadTask) {
        val manual = preferences.getStringSet(KEY_USER_PAUSED, emptySet()).orEmpty().toMutableSet()
        manual.add(task.id.toString())
        preferences.edit().putStringSet(KEY_USER_PAUSED, manual).apply()
        val automatic = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toMutableSet()
        automatic.remove(task.id.toString())
        preferences.edit().putStringSet(KEY_NETWORK_PAUSED, automatic).apply()
        command("pause", task.id)
    }

    fun resume(task: DownloadTask) {
        if (wifiOnly && !isWifiConnected()) {
            val manual = preferences.getStringSet(KEY_USER_PAUSED, emptySet()).orEmpty().toMutableSet()
            manual.add(task.id.toString())
            preferences.edit().putStringSet(KEY_USER_PAUSED, manual).apply()
            val automatic = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toMutableSet()
            automatic.remove(task.id.toString())
            preferences.edit().putStringSet(KEY_NETWORK_PAUSED, automatic).apply()
            _message.value = "Wi-Fi only is on. This download will stay paused until Wi-Fi is available."
            return
        }
        val manual = preferences.getStringSet(KEY_USER_PAUSED, emptySet()).orEmpty().toMutableSet()
        manual.remove(task.id.toString())
        preferences.edit().putStringSet(KEY_USER_PAUSED, manual).apply()
        val automatic = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toMutableSet()
        automatic.remove(task.id.toString())
        preferences.edit().putStringSet(KEY_NETWORK_PAUSED, automatic).apply()
        command("resume", task.id)
    }

    fun cancel(task: DownloadTask, deleteFiles: Boolean = false) {
        scope.launch {
            runCatching {
                val body = JSONObject().put("type", "cancel").put("id", task.id).put("delete_files", deleteFiles)
                request(body)
                refreshTasks()
            }.onFailure { _message.value = it.message }
        }
    }

    fun pauseTorrent(torrent: TorrentEntry) = torrentCommand("pause", torrent.id)

    fun resumeTorrent(torrent: TorrentEntry) = torrentCommand("resume", torrent.id)

    fun removeTorrent(torrent: TorrentEntry) {
        scope.launch {
            runCatching {
                torrentRequest(JSONObject().put("type", "remove").put("id", torrent.id).put("delete_files", false))
                torrentSourcesById.remove(torrent.id)?.let(::forgetTorrentSource)
                refreshTorrents()
            }.onFailure { _message.value = it.message ?: "Could not remove this torrent." }
        }
    }

    fun openTorrent(torrentId: Int, fileId: Int, onStreamReady: (String?) -> Unit) {
        scope.launch {
            runCatching {
                checkReady()
                val result = JSONObject(NativeCore.nativeTorrentStream(torrentId, fileId))
                requireOk(result)
                result.getJSONObject("value").getString("url")
            }.onSuccess(onStreamReady).onFailure {
                _message.value = it.message ?: "Could not open this torrent file."
                onStreamReady(null)
            }
        }
    }

    fun setWifiOnly(enabled: Boolean) {
        preferences.edit().putBoolean(KEY_WIFI_ONLY, enabled).apply()
        if (enabled) {
            onWifiAvailabilityChanged(isWifiConnected())
        } else {
            scope.launch {
                val pausedTasks = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toSet()
                _tasks.value.filter {
                    it.id.toString() in pausedTasks && it.state == DownloadState.PAUSED
                }.forEach { task ->
                    runCatching { request(JSONObject().put("type", "resume").put("id", task.id)) }
                }
                val pausedTorrents = preferences.getStringSet(KEY_NETWORK_PAUSED_TORRENTS, emptySet()).orEmpty().toSet()
                _videoDownloads.value.filter {
                    it.status == VideoDownloadStatus.QUEUED
                }.forEach { startVideoSiteDownload(it.id) }
                preferences.edit().remove(KEY_NETWORK_PAUSED).remove(KEY_NETWORK_PAUSED_TORRENTS).apply()
                _torrents.value.filter { it.id.toString() in pausedTorrents && it.paused }.forEach { torrent ->
                    runCatching { torrentRequest(JSONObject().put("type", "resume").put("id", torrent.id)) }
                }
                refreshTasks()
                refreshTorrents()
            }
        }
    }

    private fun recordPausedTorrent(id: Int) {
        val paused = preferences.getStringSet(KEY_NETWORK_PAUSED_TORRENTS, emptySet()).orEmpty().toMutableSet()
        paused.add(id.toString())
        preferences.edit().putStringSet(KEY_NETWORK_PAUSED_TORRENTS, paused).apply()
    }

    private suspend fun addTorrentSource(source: JSONObject, wifiOnlyForNew: Boolean) {
        val command = JSONObject()
            .put("type", "add")
            .put("source", source)
            .put("output_dir", outputDirectory)
            .put("download_limit_bps", JSONObject.NULL)
        val added = torrentRequest(command).getJSONObject("value").getJSONObject("torrent")
        val id = added.getInt("id")
        val sourceJson = source.toString()
        torrentSourcesById[id] = sourceJson
        rememberTorrentSource(sourceJson)
        if (wifiOnlyForNew && !isWifiConnected()) {
            torrentRequest(JSONObject().put("type", "pause").put("id", id))
            recordPausedTorrent(id)
        }
        refreshTorrents()
        _message.value =
            if (wifiOnlyForNew && !isWifiConnected()) "Torrent added paused until Wi-Fi is available." else null
    }

    private suspend fun restoreTorrentSources() {
        val saved = preferences.getStringSet(KEY_TORRENT_SOURCES, emptySet()).orEmpty().toList().sorted()
        for (sourceJson in saved) {
            runCatching {
                val source = JSONObject(sourceJson)
                val command = JSONObject()
                    .put("type", "add")
                    .put("source", source)
                    .put("output_dir", outputDirectory)
                    .put("download_limit_bps", JSONObject.NULL)
                val added = torrentRequest(command).getJSONObject("value").getJSONObject("torrent")
                val id = added.getInt("id")
                torrentSourcesById[id] = sourceJson
                if (wifiOnly && !isWifiConnected()) {
                    torrentRequest(JSONObject().put("type", "pause").put("id", id))
                    recordPausedTorrent(id)
                }
            }.onFailure { _message.value = it.message ?: "Could not restore a saved torrent." }
        }
    }

    private fun rememberTorrentSource(sourceJson: String) {
        val saved = preferences.getStringSet(KEY_TORRENT_SOURCES, emptySet()).orEmpty().toMutableSet()
        saved.add(sourceJson)
        preferences.edit().putStringSet(KEY_TORRENT_SOURCES, saved).apply()
    }

    private fun forgetTorrentSource(sourceJson: String) {
        val saved = preferences.getStringSet(KEY_TORRENT_SOURCES, emptySet()).orEmpty().toMutableSet()
        saved.remove(sourceJson)
        preferences.edit().putStringSet(KEY_TORRENT_SOURCES, saved).apply()
    }

    private fun recordPausedTask(id: Long) {
        val paused = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toMutableSet()
        paused.add(id.toString())
        preferences.edit().putStringSet(KEY_NETWORK_PAUSED, paused).apply()
    }

    fun setDownloadTree(uri: Uri, displayName: String) {
        preferences.edit()
            .putString(KEY_DOWNLOAD_TREE_URI, uri.toString())
            .putString(KEY_DOWNLOAD_TREE_LABEL, displayName)
            .apply()
    }

    fun playbackUri(task: DownloadTask): Uri? {
        val saved = preferences.getString("file-uri-${task.id}", null)
        if (saved != null) return Uri.parse(saved)
        val file = when {
            task.state == DownloadState.COMPLETED && task.completedFile.exists() -> task.completedFile
            task.partialFile.exists() -> task.partialFile
            else -> return null
        }
        return Uri.fromFile(file)
    }

    fun onWifiAvailabilityChanged(wifiAvailable: Boolean) {
        scope.launch {
            if (!wifiOnly) return@launch
            val pausedForNetwork = preferences.getStringSet(KEY_NETWORK_PAUSED, emptySet()).orEmpty().toMutableSet()
            if (wifiAvailable) {
                val manual = preferences.getStringSet(KEY_USER_PAUSED, emptySet()).orEmpty()
                val resumable = _tasks.value.filter {
                    it.id.toString() in pausedForNetwork &&
                        it.id.toString() !in manual &&
                        it.state == DownloadState.PAUSED
                }
                resumable.forEach { task ->
                    runCatching { request(JSONObject().put("type", "resume").put("id", task.id)) }
                    pausedForNetwork.remove(task.id.toString())
                }
                if (BuildConfig.VIDEO_SITE_SUPPORT) {
                    _videoDownloads.value.filter {
                        it.status == VideoDownloadStatus.QUEUED
                    }.forEach { startVideoSiteDownload(it.id) }
                }
            } else {
                val pausable = _tasks.value.filter { it.state == DownloadState.RUNNING }
                pausable.forEach { task ->
                    val paused = runCatching { request(JSONObject().put("type", "pause").put("id", task.id)) }.isSuccess
                    if (paused) pausedForNetwork.add(task.id.toString())
                }
                if (BuildConfig.VIDEO_SITE_SUPPORT) {
                    _videoDownloads.value.filter { it.status == VideoDownloadStatus.RUNNING }.forEach { video ->
                        wifiPausedVideoIds.add(video.id)
                        updateVideoDownload(video.copy(status = VideoDownloadStatus.QUEUED))
                        videoJobs.remove(video.id)?.cancel()
                    }
                }
            }
            preferences.edit().putStringSet(KEY_NETWORK_PAUSED, pausedForNetwork).apply()
            val pausedTorrents = preferences.getStringSet(
                KEY_NETWORK_PAUSED_TORRENTS,
                emptySet()
            ).orEmpty().toMutableSet()
            if (wifiAvailable) {
                _torrents.value.filter { it.id.toString() in pausedTorrents && it.paused }.forEach { torrent ->
                    runCatching { torrentRequest(JSONObject().put("type", "resume").put("id", torrent.id)) }
                    pausedTorrents.remove(torrent.id.toString())
                }
            } else {
                _torrents.value.filter { !it.paused && !it.finished }.forEach { torrent ->
                    val paused = runCatching {
                        torrentRequest(JSONObject().put("type", "pause").put("id", torrent.id))
                    }.isSuccess
                    if (paused) pausedTorrents.add(torrent.id.toString())
                }
            }
            preferences.edit().putStringSet(KEY_NETWORK_PAUSED_TORRENTS, pausedTorrents).apply()
            refreshTasks()
            refreshTorrents()
        }
    }

    fun onBatterySaverChanged(enabled: Boolean) {
        scope.launch {
            // A failed start already reported its own error; don't overwrite it.
            if (!_ready.value) return@launch
            runCatching {
                request(JSONObject().put("type", "set_max_concurrent").put("count", if (enabled) 1 else 3))
            }.onFailure { _message.value = it.message }
        }
    }

    private fun command(type: String, id: Long) {
        scope.launch {
            runCatching {
                request(JSONObject().put("type", type).put("id", id))
                refreshTasks()
            }.onFailure { _message.value = it.message ?: "Command failed." }
        }
    }

    private fun torrentCommand(type: String, id: Int) {
        scope.launch {
            runCatching {
                torrentRequest(JSONObject().put("type", type).put("id", id))
                refreshTorrents()
            }.onFailure { _message.value = it.message ?: "Torrent command failed." }
        }
    }

    private suspend fun refreshTasks() = withContext(Dispatchers.IO) {
        val query = JSONObject().put("type", "query").put("query", JSONObject().put("type", "tasks"))
        val result = request(query).getJSONObject("value")
        val rows = result.getJSONArray("tasks")
        _tasks.value = buildList(rows.length()) {
            for (index in 0 until rows.length()) {
                val row = rows.getJSONObject(index)
                add(
                    DownloadTask(
                        id = row.getLong("id"),
                        name =
                        row.optString("filename").takeUnless { it == "null" || it.isBlank() }
                            ?: "Resolving file name…",
                        url = row.optString("url"),
                        destination = row.getString("dest_dir"),
                        state = runCatching {
                            DownloadState.valueOf(row.getString("state").uppercase())
                        }.getOrDefault(DownloadState.FAILED),
                        error = row.optString("error").takeUnless { it == "null" || it.isBlank() },
                        sizeBytes = if (row.isNull("size")) null else row.optLong("size"),
                        doneBytes = row.optLong("done"),
                        rateBytesPerSecond = rates[row.optLong("id")] ?: 0.0,
                        createdAt = row.optLong("created_at")
                    )
                )
            }
        }
    }

    private suspend fun refreshTorrents() = withContext(Dispatchers.IO) {
        val response = torrentRequest(JSONObject().put("type", "list")).getJSONObject("value")
        val rows = response.optJSONArray("torrents") ?: JSONArray()
        _torrents.value = buildList(rows.length()) {
            for (index in 0 until rows.length()) {
                val row = rows.getJSONObject(index)
                val fileRows = row.optJSONArray("files") ?: JSONArray()
                add(
                    TorrentEntry(
                        id = row.getInt("id"),
                        name = row.optString("name").ifBlank { "Magnet download" },
                        progressBytes = row.optLong("progress_bytes"),
                        totalBytes = row.optLong("total_bytes"),
                        paused = row.optBoolean("paused"),
                        finished = row.optBoolean("finished"),
                        files = buildList(fileRows.length()) {
                            for (fileIndex in 0 until fileRows.length()) {
                                val file = fileRows.getJSONObject(fileIndex)
                                add(
                                    TorrentFileEntry(file.getInt("index"), file.getString("path"), file.optLong("size"))
                                )
                            }
                        }
                    )
                )
            }
        }
    }

    private suspend fun handleEvent(raw: String) {
        runCatching {
            val kind = JSONObject(raw).optJSONObject("kind") ?: return@runCatching
            when (kind.optString("type")) {
                "progress" -> rates[kind.getLong("id")] = kind.optDouble("rate")
                "removed" -> rates.remove(kind.getLong("id"))
                "completed" -> exportCompletedFile(kind.getLong("id"), File(kind.getString("path")))
            }
            refreshTasks()
        }.onFailure { _message.value = it.message }
    }

    private suspend fun exportCompletedFile(taskId: Long, source: File) = withContext(Dispatchers.IO) {
        val treeString = preferences.getString(KEY_DOWNLOAD_TREE_URI, null) ?: return@withContext
        if (!source.isFile) return@withContext
        val tree = DocumentFile.fromTreeUri(appContext, Uri.parse(treeString)) ?: return@withContext
        val mime = android.webkit.MimeTypeMap.getSingleton()
            .getMimeTypeFromExtension(source.extension.lowercase()) ?: "application/octet-stream"
        val baseName = source.nameWithoutExtension
        var candidate = source.name
        var suffix = 1
        while (tree.findFile(candidate) != null) {
            candidate = "$baseName ($suffix).${source.extension}"
            suffix++
        }
        val destination = tree.createFile(mime, candidate) ?: error("Could not create the file in the selected folder.")
        try {
            val output = appContext.contentResolver.openOutputStream(destination.uri, "w")
                ?: error("Could not write to the selected folder.")
            source.inputStream().buffered().use { input ->
                output.buffered().use { outputStream -> input.copyTo(outputStream) }
            }
            preferences.edit().putString("file-uri-$taskId", destination.uri.toString()).apply()
            source.delete()
            _message.value = "Saved ${source.name} to $downloadFolderLabel."
        } catch (error: Exception) {
            destination.delete()
            throw error
        }
    }

    private suspend fun request(command: JSONObject): JSONObject = withContext(Dispatchers.IO) {
        val request = JSONObject().put("version", 1).put("command", command).toString()
        JSONObject(NativeCore.nativeRequest(request)).also(::requireOk)
    }

    private suspend fun torrentRequest(command: JSONObject): JSONObject = withContext(Dispatchers.IO) {
        val request = JSONObject().put("version", 1).put("command", command).toString()
        JSONObject(NativeCore.nativeTorrentRequest(request)).also(::requireOk)
    }

    private fun requireOk(result: JSONObject) {
        check(result.optBoolean("ok")) { result.optString("error", "The core rejected the request.") }
    }

    private fun requireOk(result: String) = requireOk(JSONObject(result))

    private fun checkReady() = check(_ready.value) { "The download engine is still starting." }

    private fun isWifiConnected(): Boolean {
        val manager = appContext.getSystemService(Context.CONNECTIVITY_SERVICE) as android.net.ConnectivityManager
        return manager.activeNetwork?.let(
            manager::getNetworkCapabilities
        )?.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI) ==
            true
    }

    companion object {
        private const val KEY_WIFI_ONLY = "wifi-only"
        private const val KEY_NETWORK_PAUSED = "network-paused-task-ids"
        private const val KEY_USER_PAUSED = "user-paused-task-ids"
        private const val KEY_NETWORK_PAUSED_TORRENTS = "network-paused-torrent-ids"
        private const val KEY_TORRENT_SOURCES = "torrent-source-json"
        private const val KEY_VIDEO_DOWNLOADS = "video-site-downloads"
        private const val KEY_DOWNLOAD_TREE_URI = "download-tree-uri"
        private const val KEY_DOWNLOAD_TREE_LABEL = "download-tree-label"
    }
}
