package com.cibi.cdm

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleService
import com.cibi.cdm.data.CoreRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.launch

class CoreForegroundService : LifecycleService() {
    private val serviceScope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private lateinit var repository: CoreRepository
    private lateinit var connectivity: ConnectivityManager
    private val powerReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == android.os.PowerManager.ACTION_POWER_SAVE_MODE_CHANGED &&
                ::repository.isInitialized
            ) {
                val power = getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
                repository.onBatterySaverChanged(power.isPowerSaveMode)
            }
        }
    }
    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) = refreshConnectivity()
        override fun onLost(network: Network) = refreshConnectivity()
        override fun onCapabilitiesChanged(network: Network, capabilities: NetworkCapabilities) = refreshConnectivity()
    }

    override fun onCreate() {
        super.onCreate()
        createNotificationChannel()
        startForeground(NOTIFICATION_ID, notification("Starting download engine…"))
        repository = (application as CdmApplication).repository
        connectivity = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        runCatching { connectivity.registerDefaultNetworkCallback(networkCallback) }
        ContextCompat.registerReceiver(
            this,
            powerReceiver,
            IntentFilter(android.os.PowerManager.ACTION_POWER_SAVE_MODE_CHANGED),
            ContextCompat.RECEIVER_NOT_EXPORTED
        )
        serviceScope.launch {
            repository.start()
            val power = getSystemService(Context.POWER_SERVICE) as android.os.PowerManager
            repository.onBatterySaverChanged(power.isPowerSaveMode)
            repository.tasks.collectLatest { tasks ->
                val active = tasks.count { it.state == com.cibi.cdm.data.DownloadState.RUNNING }
                val queued = tasks.count { it.state == com.cibi.cdm.data.DownloadState.QUEUED }
                val line = when {
                    active > 0 -> "$active download${if (active == 1) "" else "s"} in progress"
                    queued > 0 -> "$queued download${if (queued == 1) "" else "s"} waiting"
                    else -> "Ready for downloads"
                }
                getSystemService(NotificationManager::class.java).notify(NOTIFICATION_ID, notification(line))
            }
        }
        refreshConnectivity()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        if (intent?.action == ACTION_UPDATE_NETWORK_POLICY) refreshConnectivity()
        return START_STICKY
    }

    override fun onDestroy() {
        runCatching { connectivity.unregisterNetworkCallback(networkCallback) }
        runCatching { unregisterReceiver(powerReceiver) }
        serviceScope.cancel()
        super.onDestroy()
    }

    private fun refreshConnectivity() {
        if (!::connectivity.isInitialized || !::repository.isInitialized) return
        val network = connectivity.activeNetwork
        val wifi = network?.let(connectivity::getNetworkCapabilities)
            ?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true
        repository.onWifiAvailabilityChanged(wifi)
    }

    private fun createNotificationChannel() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val channel = NotificationChannel(CHANNEL_ID, "Downloads", NotificationManager.IMPORTANCE_LOW)
            getSystemService(NotificationManager::class.java).createNotificationChannel(channel)
        }
    }

    private fun notification(message: String): Notification {
        val openApp = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(android.R.drawable.stat_sys_download)
            .setContentTitle("Cdm downloads")
            .setContentText(message)
            .setContentIntent(openApp)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(NotificationCompat.CATEGORY_PROGRESS)
            .build()
    }

    companion object {
        private const val CHANNEL_ID = "cdm-downloads"
        private const val NOTIFICATION_ID = 4101
        const val ACTION_UPDATE_NETWORK_POLICY = "com.cibi.cdm.UPDATE_NETWORK_POLICY"

        fun start(context: Context) {
            ContextCompat.startForegroundService(context, Intent(context, CoreForegroundService::class.java))
        }
    }
}
