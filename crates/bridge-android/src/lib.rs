//! JNI bridge used by the Android Compose application. All download behavior remains in
//! `core-api`; this crate only owns the mobile runtime and transports versioned JSON commands.

#![deny(unsafe_code)]

use core_api::{Engine, EngineConfig, Request, TorrentApi, TorrentRequest};
use core_stream::StreamServer;
use core_torrent::{TorrentConfig, TorrentManager};
use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::EnvUnowned;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::runtime::{Builder, Runtime};

struct Bridge {
    runtime: Runtime,
    engine: Engine,
    torrents: TorrentApi,
    torrent_manager: std::sync::Arc<TorrentManager>,
    streams: std::sync::Arc<StreamServer>,
    output_dir: PathBuf,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();
static START_LOCK: Mutex<()> = Mutex::new(());
static EVENT_TX: OnceLock<SyncSender<String>> = OnceLock::new();
static EVENT_RX: OnceLock<Mutex<Receiver<String>>> = OnceLock::new();

fn response<T: Serialize>(result: Result<T, String>) -> String {
    match result {
        Ok(value) => serde_json::json!({ "ok": true, "value": value }).to_string(),
        Err(error) => serde_json::json!({ "ok": false, "error": error }).to_string(),
    }
}

fn jni_string(mut unowned: EnvUnowned<'_>, build: impl FnOnce() -> String) -> jstring {
    unowned
        .with_env(|env| {
            let value = build();
            env.new_string(value).map(JString::into_raw)
        })
        .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

fn read_string(value: &JString<'_>) -> Result<String, String> {
    Ok(value.to_string())
}

fn start_bridge(data_dir: PathBuf, output_dir: PathBuf) -> Result<(), String> {
    if BRIDGE.get().is_some() {
        return Ok(());
    }
    let _guard = START_LOCK.lock().map_err(|error| error.to_string())?;
    if BRIDGE.get().is_some() {
        return Ok(());
    }

    std::fs::create_dir_all(&data_dir).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&output_dir).map_err(|error| error.to_string())?;
    let runtime = Builder::new_multi_thread()
        .enable_all()
        .thread_name("cdm-core")
        .build()
        .map_err(|error| error.to_string())?;

    let mut config = EngineConfig {
        store_path: Some(data_dir.join("downloads.sqlite3")),
        ..EngineConfig::default()
    };
    config.base.dest_dir = output_dir.clone();
    let engine = runtime
        .block_on(async { Engine::start(config) })
        .map_err(|error| error.to_string())?;
    let mut torrent_config = TorrentConfig::new(output_dir.clone());
    torrent_config.dht_state_file = Some(data_dir.join("dht.json"));
    let torrent_manager = runtime
        .block_on(TorrentManager::new(torrent_config))
        .map_err(|error| error.to_string())?;
    let torrents = TorrentApi::new(torrent_manager.clone());
    let streams = runtime
        .block_on(StreamServer::bind())
        .map_err(|error| error.to_string())?;

    let (event_tx, event_rx) = mpsc::sync_channel(128);
    let _ = EVENT_TX.set(event_tx.clone());
    let _ = EVENT_RX.set(Mutex::new(event_rx));
    let mut events = engine.subscribe();
    runtime.spawn(async move {
        while let Some(event) = events.recv().await {
            if let Ok(json) = serde_json::to_string(&event) {
                // Progress can be refreshed from a snapshot; don't block the engine under load.
                let _ = event_tx.try_send(json);
            }
        }
    });

    BRIDGE
        .set(Bridge {
            runtime,
            engine,
            torrents,
            torrent_manager,
            streams,
            output_dir,
        })
        .map_err(|_| "Android core was started concurrently".to_string())
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeStart(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    data_dir: JString<'_>,
    output_dir: JString<'_>,
) -> jstring {
    jni_string(env, || {
        let result = read_string(&data_dir)
            .and_then(|data| read_string(&output_dir).map(|output| (data, output)))
            .and_then(|(data, output)| start_bridge(data.into(), output.into()));
        response(result.map(|_| "ready"))
    })
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeRequest(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    request_json: JString<'_>,
) -> jstring {
    jni_string(env, || {
        let result = read_string(&request_json).and_then(|json| {
            let request: Request =
                serde_json::from_str(&json).map_err(|error| error.to_string())?;
            let bridge = BRIDGE
                .get()
                .ok_or_else(|| "Android core is not started".to_string())?;
            bridge
                .engine
                .request(request)
                .map_err(|error| error.to_string())
        });
        response(result)
    })
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeTorrentRequest(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    request_json: JString<'_>,
) -> jstring {
    jni_string(env, || {
        let result = read_string(&request_json).and_then(|json| {
            let request: TorrentRequest =
                serde_json::from_str(&json).map_err(|error| error.to_string())?;
            let bridge = BRIDGE
                .get()
                .ok_or_else(|| "Android core is not started".to_string())?;
            bridge
                .runtime
                .block_on(bridge.torrents.request(request))
                .map_err(|error| error.to_string())
        });
        response(result)
    })
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeNextEvent(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    timeout_ms: i64,
) -> jstring {
    let event = EVENT_RX
        .get()
        .and_then(|receiver| receiver.lock().ok())
        .and_then(|receiver| {
            receiver
                .recv_timeout(Duration::from_millis(timeout_ms.clamp(0, 10_000) as u64))
                .ok()
        })
        .unwrap_or_default();
    jni_string(env, || event)
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeTorrentStream(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
    torrent_id: jint,
    file_id: jint,
) -> jstring {
    let result = (|| {
        let bridge = BRIDGE
            .get()
            .ok_or_else(|| "Android core is not started".to_string())?;
        let torrent_id =
            usize::try_from(torrent_id).map_err(|_| "invalid torrent id".to_string())?;
        let file_id =
            usize::try_from(file_id).map_err(|_| "invalid torrent file id".to_string())?;
        let info = bridge
            .torrent_manager
            .info(torrent_id)
            .map_err(|error| error.to_string())?;
        let file = info
            .files
            .iter()
            .find(|file| file.index == file_id)
            .ok_or_else(|| "torrent file is unavailable".to_string())?;
        let stream = bridge
            .streams
            .register_torrent_file(
                bridge.torrent_manager.clone(),
                torrent_id,
                file_id,
                file.size,
                Duration::from_secs(900),
            )
            .map_err(|error| error.to_string())?;
        Ok(serde_json::json!({ "url": stream.url }))
    })();
    jni_string(env, || response(result))
}

#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_cibi_cdm_bridge_NativeCore_nativeOutputDirectory(
    env: EnvUnowned<'_>,
    _class: JClass<'_>,
) -> jstring {
    let path = BRIDGE
        .get()
        .map(|bridge| bridge.output_dir.to_string_lossy().into_owned())
        .unwrap_or_default();
    jni_string(env, || path)
}
