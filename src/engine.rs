use crate::limiter::RateLimiter;
use crate::model::{
    infer_filename_from_url, parse_content_disposition_filename, sanitize_filename, Category,
    DownloadItem, DownloadStatus, Segment, SegmentState, SegmentStateDefault,
};
use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_TYPE, COOKIE, ETAG, LAST_MODIFIED, RANGE, REFERER, USER_AGENT,
};
use reqwest::{Client, StatusCode};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncWriteExt, BufWriter};
use tokio::sync::mpsc;
use uuid::Uuid;

const MIN_SEGMENT_SIZE: u64 = 256 * 1024; // 256 KiB
const TELEMETRY_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub total_size: Option<u64>,
    pub supports_ranges: bool,
    pub suggested_filename: Option<String>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Probed {
        id: Uuid,
        total_size: Option<u64>,
        supports_ranges: bool,
        file_name: String,
        category: Category,
        etag: Option<String>,
        last_modified: Option<String>,
        content_type: Option<String>,
        segments: Vec<Segment>,
    },
    StatusChanged {
        id: Uuid,
        status: DownloadStatus,
        error: Option<String>,
    },
    Progress {
        id: Uuid,
        downloaded: u64,
        speed_bps: u64,
        segments: Vec<SegmentProgress>,
    },
    Completed {
        id: Uuid,
        final_path: PathBuf,
        total_bytes: u64,
    },
}

#[derive(Debug, Clone)]
pub struct SegmentProgress {
    pub index: usize,
    pub downloaded: u64,
    pub state: SegmentState,
    pub speed_bps: u64,
}

#[derive(Clone)]
struct ActiveTaskHandle {
    cancel: Arc<AtomicBool>,
    item_limiter: RateLimiter,
}

#[derive(Clone)]
pub struct DownloadEngine {
    client: Client,
    global_limiter: RateLimiter,
    active: Arc<Mutex<HashMap<Uuid, ActiveTaskHandle>>>,
    events_tx: mpsc::UnboundedSender<EngineEvent>,
    retry_attempts: Arc<AtomicU64>,
    retry_delay_secs: Arc<AtomicU64>,
    default_user_agent: Arc<Mutex<String>>,
}

impl DownloadEngine {
    pub fn new(
        global_speed_limit_bps: u64,
        default_user_agent: String,
        retry_attempts: u8,
        retry_delay_secs: u64,
    ) -> (Self, mpsc::UnboundedReceiver<EngineEvent>) {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .redirect(reqwest::redirect::Policy::limited(10))
            .pool_max_idle_per_host(16)
            .build()
            .expect("Failed to initialize HTTP client");

        let (tx, rx) = mpsc::unbounded_channel();
        let engine = Self {
            client,
            global_limiter: RateLimiter::new(global_speed_limit_bps),
            active: Arc::new(Mutex::new(HashMap::new())),
            events_tx: tx,
            retry_attempts: Arc::new(AtomicU64::new(retry_attempts as u64)),
            retry_delay_secs: Arc::new(AtomicU64::new(retry_delay_secs)),
            default_user_agent: Arc::new(Mutex::new(default_user_agent)),
        };
        (engine, rx)
    }

    pub fn set_global_speed_limit(&self, bytes_per_sec: u64) {
        self.global_limiter.set_rate(bytes_per_sec);
    }

    pub fn set_item_speed_limit(&self, id: Uuid, bytes_per_sec: u64) {
        if let Ok(map) = self.active.lock() {
            if let Some(h) = map.get(&id) {
                h.item_limiter.set_rate(bytes_per_sec);
            }
        }
    }

    pub fn set_retry_policy(&self, attempts: u8, delay_secs: u64) {
        self.retry_attempts.store(attempts as u64, Ordering::Relaxed);
        self.retry_delay_secs.store(delay_secs, Ordering::Relaxed);
    }

    pub fn set_default_user_agent(&self, ua: String) {
        if let Ok(mut g) = self.default_user_agent.lock() {
            *g = ua;
        }
    }

    pub fn is_active(&self, id: Uuid) -> bool {
        self.active
            .lock()
            .map(|m| m.contains_key(&id))
            .unwrap_or(false)
    }

    pub fn active_count(&self) -> usize {
        self.active.lock().map(|m| m.len()).unwrap_or(0)
    }

    pub fn pause(&self, id: Uuid) {
        if let Ok(map) = self.active.lock() {
            if let Some(h) = map.get(&id) {
                h.cancel.store(true, Ordering::SeqCst);
            }
        }
    }

    pub fn pause_all(&self) {
        if let Ok(map) = self.active.lock() {
            for h in map.values() {
                h.cancel.store(true, Ordering::SeqCst);
            }
        }
    }

    /// Probes remote URL headers (used by Add Download dialog as well as engine start).
    pub async fn probe_url(
        &self,
        url: &str,
        referer: Option<&str>,
        cookie: Option<&str>,
        user_agent: Option<&str>,
    ) -> Result<ProbeResult, String> {
        let headers = self.build_headers(referer, cookie, user_agent);
        probe_remote(&self.client, url, &headers).await
    }

    /// Starts or resumes a download item on the Tokio runtime.
    pub fn start(&self, item: DownloadItem) {
        let id = item.id;
        let cancel = Arc::new(AtomicBool::new(false));
        let item_limiter = RateLimiter::new(item.speed_limit_bps);

        {
            let mut map = match self.active.lock() {
                Ok(m) => m,
                Err(_) => return,
            };
            if map.contains_key(&id) {
                return;
            }
            map.insert(
                id,
                ActiveTaskHandle {
                    cancel: cancel.clone(),
                    item_limiter: item_limiter.clone(),
                },
            );
        }

        let engine = self.clone();
        tokio::spawn(async move {
            let result = engine
                .run_download(item, cancel.clone(), item_limiter)
                .await;

            if let Ok(mut map) = engine.active.lock() {
                map.remove(&id);
            }

            if let Err(err_msg) = result {
                if cancel.load(Ordering::SeqCst) {
                    let _ = engine.events_tx.send(EngineEvent::StatusChanged {
                        id,
                        status: DownloadStatus::Paused,
                        error: None,
                    });
                } else {
                    let _ = engine.events_tx.send(EngineEvent::StatusChanged {
                        id,
                        status: DownloadStatus::Error,
                        error: Some(err_msg),
                    });
                }
            }
        });
    }

    fn build_headers(
        &self,
        referer: Option<&str>,
        cookie: Option<&str>,
        user_agent: Option<&str>,
    ) -> HeaderMap {
        let mut headers = HeaderMap::new();
        let ua = user_agent
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                self.default_user_agent
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| "Win81DM/0.1".to_string())
            });
        if let Ok(v) = HeaderValue::from_str(&ua) {
            headers.insert(USER_AGENT, v);
        }
        if let Some(r) = referer.filter(|s| !s.trim().is_empty()) {
            if let Ok(v) = HeaderValue::from_str(r.trim()) {
                headers.insert(REFERER, v);
            }
        }
        if let Some(c) = cookie.filter(|s| !s.trim().is_empty()) {
            if let Ok(v) = HeaderValue::from_str(c.trim()) {
                headers.insert(COOKIE, v);
            }
        }
        headers
    }

    async fn run_download(
        &self,
        mut item: DownloadItem,
        cancel: Arc<AtomicBool>,
        item_limiter: RateLimiter,
    ) -> Result<(), String> {
        let id = item.id;
        let _ = self.events_tx.send(EngineEvent::StatusChanged {
            id,
            status: DownloadStatus::Connecting,
            error: None,
        });

        let base_headers = self.build_headers(
            item.referer.as_deref(),
            item.cookie.as_deref(),
            item.user_agent.as_deref(),
        );

        let probe = probe_remote(&self.client, &item.url, &base_headers).await?;
        if cancel.load(Ordering::SeqCst) {
            return Err("Paused".to_string());
        }

        // Determine whether we can safely resume existing segments
        let etag_changed = match (&item.etag, &probe.etag) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        };
        let size_changed = match (item.total_size, probe.total_size) {
            (Some(old), Some(new)) => old != new,
            _ => false,
        };

        let temp_dir = item.temp_dir();
        if etag_changed || size_changed {
            let _ = fs::remove_dir_all(&temp_dir).await;
            item.segments.clear();
            item.downloaded = 0;
        }

        // Update filename only if item still has generic default or empty name
        if (item.file_name.is_empty() || item.file_name == "download.bin") && item.downloaded == 0 {
            if let Some(ref suggested) = probe.suggested_filename {
                item.file_name = sanitize_filename(suggested);
            } else {
                item.file_name = infer_filename_from_url(&item.url);
            }
            item.category = Category::from_filename(&item.file_name);
        }

        item.total_size = probe.total_size;
        item.supports_ranges = probe.supports_ranges;
        item.etag = probe.etag.clone();
        item.last_modified = probe.last_modified.clone();
        item.content_type = probe.content_type.clone();

        fs::create_dir_all(&item.save_dir)
            .await
            .map_err(|e| format!("Cannot create save directory: {}", e))?;
        fs::create_dir_all(&temp_dir)
            .await
            .map_err(|e| format!("Cannot create temp directory: {}", e))?;

        let use_segmented = item.supports_ranges && matches!(item.total_size, Some(sz) if sz > 0);

        if use_segmented {
            let total = item.total_size.unwrap();
            if item.segments.is_empty() {
                item.segments = build_segments(total, item.max_connections);
            } else {
                // Reconcile saved segment offsets with actual temp files on disk
                reconcile_segments_with_disk(&temp_dir, &mut item.segments).await;
            }

            let _ = self.events_tx.send(EngineEvent::Probed {
                id,
                total_size: item.total_size,
                supports_ranges: true,
                file_name: item.file_name.clone(),
                category: item.category,
                etag: item.etag.clone(),
                last_modified: item.last_modified.clone(),
                content_type: item.content_type.clone(),
                segments: item.segments.clone(),
            });

            self.run_segmented(item, base_headers, temp_dir, cancel, item_limiter)
                .await
        } else {
            let single_seg = vec![Segment {
                index: 0,
                start: 0,
                end: item.total_size.map(|t| t.saturating_sub(1)).unwrap_or(0),
                downloaded: 0,
                state: SegmentStateDefault(SegmentState::Connecting),
                speed_bps: 0,
            }];
            let _ = self.events_tx.send(EngineEvent::Probed {
                id,
                total_size: item.total_size,
                supports_ranges: false,
                file_name: item.file_name.clone(),
                category: item.category,
                etag: item.etag.clone(),
                last_modified: item.last_modified.clone(),
                content_type: item.content_type.clone(),
                segments: single_seg,
            });

            self.run_single_stream(item, base_headers, temp_dir, cancel, item_limiter)
                .await
        }
    }

    async fn run_segmented(
        &self,
        item: DownloadItem,
        base_headers: HeaderMap,
        temp_dir: PathBuf,
        cancel: Arc<AtomicBool>,
        item_limiter: RateLimiter,
    ) -> Result<(), String> {
        let id = item.id;
        let _ = self.events_tx.send(EngineEvent::StatusChanged {
            id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        let seg_count = item.segments.len();
        let seg_downloaded: Vec<Arc<AtomicU64>> = item
            .segments
            .iter()
            .map(|s| Arc::new(AtomicU64::new(s.downloaded)))
            .collect();
        let seg_states: Vec<Arc<Mutex<SegmentState>>> = item
            .segments
            .iter()
            .map(|s| {
                let st = if s.is_complete() {
                    SegmentState::Completed
                } else {
                    SegmentState::Connecting
                };
                Arc::new(Mutex::new(st))
            })
            .collect();
        let seg_speeds: Vec<Arc<AtomicU64>> = (0..seg_count)
            .map(|_| Arc::new(AtomicU64::new(0)))
            .collect();

        let retry_attempts = self.retry_attempts.load(Ordering::Relaxed);
        let retry_delay = Duration::from_secs(self.retry_delay_secs.load(Ordering::Relaxed).max(1));

        let mut handles = Vec::with_capacity(seg_count);
        for seg in item.segments.clone() {
            let dl_counter = seg_downloaded[seg.index].clone();
            if seg.is_complete() {
                continue;
            }
            let st_lock = seg_states[seg.index].clone();
            let sp_atomic = seg_speeds[seg.index].clone();
            let client = self.client.clone();
            let url = item.url.clone();
            let headers = base_headers.clone();
            let part_path = segment_part_path(&temp_dir, seg.index);
            let cancel_flag = cancel.clone();
            let global_lim = self.global_limiter.clone();
            let local_lim = item_limiter.clone();

            let h = tokio::spawn(async move {
                download_segment_with_retry(
                    client,
                    url,
                    headers,
                    part_path,
                    seg,
                    dl_counter,
                    st_lock,
                    sp_atomic,
                    cancel_flag,
                    global_lim,
                    local_lim,
                    retry_attempts,
                    retry_delay,
                )
                .await
            });
            handles.push(h);
        }

        // Telemetry reporter task
        let telemetry_stop = Arc::new(AtomicBool::new(false));
        let tel_stop_clone = telemetry_stop.clone();
        let tel_tx = self.events_tx.clone();
        let tel_dl = seg_downloaded.clone();
        let tel_st = seg_states.clone();
        let tel_sp = seg_speeds.clone();
        let tel_handle = tokio::spawn(async move {
            let mut last_total: u64 = tel_dl.iter().map(|c| c.load(Ordering::Relaxed)).sum();
            let mut last_tick = Instant::now();
            let mut smoothed_speed: f64 = 0.0;
            while !tel_stop_clone.load(Ordering::Relaxed) {
                tokio::time::sleep(TELEMETRY_INTERVAL).await;
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_secs_f64().max(0.01);
                last_tick = now;

                let cur_total: u64 = tel_dl.iter().map(|c| c.load(Ordering::Relaxed)).sum();
                let delta = cur_total.saturating_sub(last_total);
                last_total = cur_total;
                let inst_bps = (delta as f64 / dt) as f64;
                smoothed_speed = if smoothed_speed == 0.0 {
                    inst_bps
                } else {
                    smoothed_speed * 0.65 + inst_bps * 0.35
                };

                let seg_prog = (0..tel_dl.len())
                    .map(|i| SegmentProgress {
                        index: i,
                        downloaded: tel_dl[i].load(Ordering::Relaxed),
                        state: *tel_st[i].lock().unwrap_or_else(|e| e.into_inner()),
                        speed_bps: tel_sp[i].load(Ordering::Relaxed),
                    })
                    .collect();

                let _ = tel_tx.send(EngineEvent::Progress {
                    id,
                    downloaded: cur_total,
                    speed_bps: smoothed_speed as u64,
                    segments: seg_prog,
                });
            }
        });

        let mut first_err: Option<String> = None;
        for h in handles {
            match h.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                    // Stop remaining segments on unrecoverable error
                    cancel.store(true, Ordering::SeqCst);
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("Segment worker panicked: {}", e));
                    }
                    cancel.store(true, Ordering::SeqCst);
                }
            }
        }

        telemetry_stop.store(true, Ordering::Relaxed);
        let _ = tel_handle.await;

        // Send one final progress snapshot so exact resumed byte offsets are persisted
        let final_total: u64 = seg_downloaded.iter().map(|c| c.load(Ordering::Relaxed)).sum();
        let final_segs = (0..seg_count)
            .map(|i| SegmentProgress {
                index: i,
                downloaded: seg_downloaded[i].load(Ordering::Relaxed),
                state: *seg_states[i].lock().unwrap_or_else(|e| e.into_inner()),
                speed_bps: 0,
            })
            .collect();
        let _ = self.events_tx.send(EngineEvent::Progress {
            id,
            downloaded: final_total,
            speed_bps: 0,
            segments: final_segs,
        });

        if let Some(err) = first_err {
            return Err(err);
        }
        if cancel.load(Ordering::SeqCst) {
            return Err("Paused".to_string());
        }

        // Merge parts sequentially into final destination file
        let _ = self.events_tx.send(EngineEvent::StatusChanged {
            id,
            status: DownloadStatus::Merging,
            error: None,
        });

        let final_path = unique_destination_path(&item.save_dir, &item.file_name);
        assemble_segments(&temp_dir, seg_count, &final_path).await?;
        let _ = fs::remove_dir_all(&temp_dir).await;

        let _ = self.events_tx.send(EngineEvent::Completed {
            id,
            final_path,
            total_bytes: final_total,
        });
        Ok(())
    }

    async fn run_single_stream(
        &self,
        item: DownloadItem,
        base_headers: HeaderMap,
        temp_dir: PathBuf,
        cancel: Arc<AtomicBool>,
        item_limiter: RateLimiter,
    ) -> Result<(), String> {
        let id = item.id;
        let _ = self.events_tx.send(EngineEvent::StatusChanged {
            id,
            status: DownloadStatus::Downloading,
            error: None,
        });

        let part_path = temp_dir.join("single.bin");
        let resp = self
            .client
            .get(&item.url)
            .headers(base_headers)
            .send()
            .await
            .map_err(|e| format!("Request failed: {}", e))?;

        if !resp.status().is_success() {
            return Err(format!("Server returned HTTP {}", resp.status()));
        }

        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .await
            .map_err(|e| format!("Failed to create temp file: {}", e))?;
        let mut writer = BufWriter::with_capacity(128 * 1024, file);

        let mut stream = resp.bytes_stream();
        let mut downloaded: u64 = 0;
        let mut last_tick = Instant::now();
        let mut last_bytes: u64 = 0;
        let mut smoothed_speed: f64 = 0.0;

        while let Some(chunk_res) = stream.next().await {
            if cancel.load(Ordering::SeqCst) {
                writer.flush().await.ok();
                return Err("Paused".to_string());
            }
            let chunk = chunk_res.map_err(|e| format!("Stream read error: {}", e))?;
            self.global_limiter.acquire(chunk.len()).await;
            item_limiter.acquire(chunk.len()).await;

            writer
                .write_all(&chunk)
                .await
                .map_err(|e| format!("Disk write error: {}", e))?;
            downloaded += chunk.len() as u64;

            let now = Instant::now();
            if now.duration_since(last_tick) >= TELEMETRY_INTERVAL {
                let dt = now.duration_since(last_tick).as_secs_f64().max(0.01);
                let delta = downloaded.saturating_sub(last_bytes);
                last_bytes = downloaded;
                last_tick = now;
                let inst = delta as f64 / dt;
                smoothed_speed = if smoothed_speed == 0.0 {
                    inst
                } else {
                    smoothed_speed * 0.65 + inst * 0.35
                };
                let _ = self.events_tx.send(EngineEvent::Progress {
                    id,
                    downloaded,
                    speed_bps: smoothed_speed as u64,
                    segments: vec![SegmentProgress {
                        index: 0,
                        downloaded,
                        state: SegmentState::Downloading,
                        speed_bps: smoothed_speed as u64,
                    }],
                });
            }
        }

        writer
            .flush()
            .await
            .map_err(|e| format!("Flush failed: {}", e))?;
        drop(writer);

        let final_path = unique_destination_path(&item.save_dir, &item.file_name);
        if fs::rename(&part_path, &final_path).await.is_err() {
            fs::copy(&part_path, &final_path)
                .await
                .map_err(|e| format!("Failed to move completed file: {}", e))?;
        }
        let _ = fs::remove_dir_all(&temp_dir).await;

        let _ = self.events_tx.send(EngineEvent::Completed {
            id,
            final_path,
            total_bytes: downloaded,
        });
        Ok(())
    }
}

pub fn build_segments(total_size: u64, requested_connections: u8) -> Vec<Segment> {
    if total_size == 0 {
        return Vec::new();
    }
    let max_by_size = (total_size / MIN_SEGMENT_SIZE).max(1) as usize;
    let count = (requested_connections.clamp(1, 32) as usize).min(max_by_size);
    let base_chunk = total_size / count as u64;
    let mut segments = Vec::with_capacity(count);
    let mut start = 0u64;
    for i in 0..count {
        let end = if i == count - 1 {
            total_size - 1
        } else {
            start + base_chunk - 1
        };
        segments.push(Segment {
            index: i,
            start,
            end,
            downloaded: 0,
            state: SegmentStateDefault(SegmentState::Pending),
            speed_bps: 0,
        });
        start = end + 1;
    }
    segments
}

fn segment_part_path(temp_dir: &Path, index: usize) -> PathBuf {
    temp_dir.join(format!("part_{:03}.bin", index))
}

async fn reconcile_segments_with_disk(temp_dir: &Path, segments: &mut [Segment]) {
    for seg in segments.iter_mut() {
        let path = segment_part_path(temp_dir, seg.index);
        match fs::metadata(&path).await {
            Ok(meta) => {
                seg.downloaded = meta.len().min(seg.total_len());
            }
            Err(_) => {
                seg.downloaded = 0;
            }
        }
    }
}

async fn assemble_segments(temp_dir: &Path, count: usize, final_path: &Path) -> Result<(), String> {
    let out_file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(final_path)
        .await
        .map_err(|e| format!("Failed to create output file: {}", e))?;
    let mut writer = BufWriter::with_capacity(256 * 1024, out_file);

    for i in 0..count {
        let part_path = segment_part_path(temp_dir, i);
        let mut part = fs::File::open(&part_path)
            .await
            .map_err(|e| format!("Missing segment part {}: {}", i, e))?;
        tokio::io::copy(&mut part, &mut writer)
            .await
            .map_err(|e| format!("Failed assembling segment {}: {}", i, e))?;
    }

    writer
        .flush()
        .await
        .map_err(|e| format!("Failed flushing final file: {}", e))?;
    Ok(())
}

pub fn unique_destination_path(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("download");
    let ext = path.extension().and_then(|e| e.to_str());
    for n in 1..10_000 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{} ({}).{}", stem, n, e),
            _ => format!("{} ({})", stem, n),
        };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{}_{}", Uuid::new_v4().simple(), file_name))
}

#[allow(clippy::too_many_arguments)]
async fn download_segment_with_retry(
    client: Client,
    url: String,
    base_headers: HeaderMap,
    part_path: PathBuf,
    seg: Segment,
    downloaded_counter: Arc<AtomicU64>,
    state: Arc<Mutex<SegmentState>>,
    speed_atomic: Arc<AtomicU64>,
    cancel: Arc<AtomicBool>,
    global_limiter: RateLimiter,
    local_limiter: RateLimiter,
    max_retries: u64,
    retry_delay: Duration,
) -> Result<(), String> {
    let mut attempt: u64 = 0;

    loop {
        if cancel.load(Ordering::SeqCst) {
            *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Paused;
            speed_atomic.store(0, Ordering::Relaxed);
            return Ok(());
        }

        let already = downloaded_counter.load(Ordering::Relaxed);
        if already >= seg.total_len() {
            *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Completed;
            speed_atomic.store(0, Ordering::Relaxed);
            return Ok(());
        }

        *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Connecting;
        let range_start = seg.start + already;
        let range_end = seg.end;

        let mut headers = base_headers.clone();
        if let Ok(val) = HeaderValue::from_str(&format!("bytes={}-{}", range_start, range_end)) {
            headers.insert(RANGE, val);
        }

        let res = run_segment_once(
            &client,
            &url,
            headers,
            &part_path,
            range_start,
            seg.total_len(),
            &downloaded_counter,
            &state,
            &speed_atomic,
            &cancel,
            &global_limiter,
            &local_limiter,
        )
        .await;

        match res {
            Ok(()) => {
                speed_atomic.store(0, Ordering::Relaxed);
                let final_st = if cancel.load(Ordering::SeqCst) {
                    SegmentState::Paused
                } else {
                    SegmentState::Completed
                };
                *state.lock().unwrap_or_else(|e| e.into_inner()) = final_st;
                return Ok(());
            }
            Err(err) => {
                speed_atomic.store(0, Ordering::Relaxed);
                if cancel.load(Ordering::SeqCst) {
                    *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Paused;
                    return Ok(());
                }
                attempt += 1;
                if attempt > max_retries {
                    *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Error;
                    return Err(format!("Segment {} failed after {} retries: {}", seg.index, max_retries, err));
                }
                tokio::time::sleep(retry_delay).await;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_segment_once(
    client: &Client,
    url: &str,
    headers: HeaderMap,
    part_path: &Path,
    expected_offset: u64,
    seg_total_len: u64,
    downloaded_counter: &Arc<AtomicU64>,
    state: &Arc<Mutex<SegmentState>>,
    speed_atomic: &Arc<AtomicU64>,
    cancel: &Arc<AtomicBool>,
    global_limiter: &RateLimiter,
    local_limiter: &RateLimiter,
) -> Result<(), String> {
    let resp = client
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("HTTP connect error: {}", e))?;

    if resp.status() != StatusCode::PARTIAL_CONTENT {
        return Err(format!(
            "Expected HTTP 206 Partial Content for range starting at {}, got {}",
            expected_offset,
            resp.status()
        ));
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(part_path)
        .await
        .map_err(|e| format!("Open segment file failed: {}", e))?;
    let mut writer = BufWriter::with_capacity(128 * 1024, file);

    *state.lock().unwrap_or_else(|e| e.into_inner()) = SegmentState::Downloading;
    let mut stream = resp.bytes_stream();
    let mut last_tick = Instant::now();
    let mut window_bytes: u64 = 0;

    while let Some(chunk_res) = stream.next().await {
        if cancel.load(Ordering::SeqCst) {
            writer.flush().await.ok();
            return Ok(());
        }
        let chunk = chunk_res.map_err(|e| format!("Read chunk error: {}", e))?;
        global_limiter.acquire(chunk.len()).await;
        local_limiter.acquire(chunk.len()).await;

        let cur = downloaded_counter.load(Ordering::Relaxed);
        let remaining = seg_total_len.saturating_sub(cur) as usize;
        if remaining == 0 {
            break;
        }
        let write_slice = if chunk.len() > remaining {
            &chunk[..remaining]
        } else {
            &chunk[..]
        };

        writer
            .write_all(write_slice)
            .await
            .map_err(|e| format!("Write segment error: {}", e))?;
        downloaded_counter.fetch_add(write_slice.len() as u64, Ordering::Relaxed);
        window_bytes += write_slice.len() as u64;

        let now = Instant::now();
        if now.duration_since(last_tick) >= Duration::from_millis(200) {
            let dt = now.duration_since(last_tick).as_secs_f64().max(0.01);
            speed_atomic.store((window_bytes as f64 / dt) as u64, Ordering::Relaxed);
            window_bytes = 0;
            last_tick = now;
        }
    }

    writer
        .flush()
        .await
        .map_err(|e| format!("Flush segment error: {}", e))?;

    let final_dl = downloaded_counter.load(Ordering::Relaxed);
    if final_dl < seg_total_len && !cancel.load(Ordering::SeqCst) {
        return Err(format!("Truncated segment ({}/{} bytes)", final_dl, seg_total_len));
    }
    Ok(())
}

async fn probe_remote(client: &Client, url: &str, headers: &HeaderMap) -> Result<ProbeResult, String> {
    // 1. Try HEAD request first
    if let Ok(resp) = client.head(url).headers(headers.clone()).send().await {
        if resp.status().is_success() {
            let h = resp.headers();
            let total_size = h
                .get(CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok());
            let accept_ranges = h
                .get(ACCEPT_RANGES)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_ascii_lowercase().contains("bytes"))
                .unwrap_or(false);
            let suggested_filename = h
                .get(CONTENT_DISPOSITION)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_disposition_filename);
            let etag = h.get(ETAG).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
            let last_modified = h
                .get(LAST_MODIFIED)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let content_type = h
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());

            if total_size.is_some() && accept_ranges {
                return Ok(ProbeResult {
                    total_size,
                    supports_ranges: true,
                    suggested_filename,
                    etag,
                    last_modified,
                    content_type,
                });
            }

            // If HEAD didn't explicitly confirm ranges, double-check with GET bytes=0-0
            if let Ok(probe_get) = probe_via_range_get(client, url, headers).await {
                return Ok(ProbeResult {
                    total_size: probe_get.total_size.or(total_size),
                    supports_ranges: probe_get.supports_ranges,
                    suggested_filename: probe_get.suggested_filename.or(suggested_filename),
                    etag: probe_get.etag.or(etag),
                    last_modified: probe_get.last_modified.or(last_modified),
                    content_type: probe_get.content_type.or(content_type),
                });
            }

            return Ok(ProbeResult {
                total_size,
                supports_ranges: accept_ranges,
                suggested_filename,
                etag,
                last_modified,
                content_type,
            });
        }
    }

    // 2. Fallback: GET with Range: bytes=0-0
    probe_via_range_get(client, url, headers).await
}

async fn probe_via_range_get(
    client: &Client,
    url: &str,
    base_headers: &HeaderMap,
) -> Result<ProbeResult, String> {
    let mut headers = base_headers.clone();
    headers.insert(RANGE, HeaderValue::from_static("bytes=0-0"));
    let resp = client
        .get(url)
        .headers(headers)
        .send()
        .await
        .map_err(|e| format!("Failed to reach server: {}", e))?;

    if !resp.status().is_success() && resp.status() != StatusCode::PARTIAL_CONTENT {
        return Err(format!("Server returned HTTP {}", resp.status()));
    }

    let status = resp.status();
    let h = resp.headers();
    let suggested_filename = h
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);
    let etag = h.get(ETAG).and_then(|v| v.to_str().ok()).map(|s| s.to_string());
    let last_modified = h
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let content_type = h
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    if status == StatusCode::PARTIAL_CONTENT {
        let total_size = h
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total);
        return Ok(ProbeResult {
            total_size,
            supports_ranges: total_size.is_some(),
            suggested_filename,
            etag,
            last_modified,
            content_type,
        });
    }

    let total_size = h
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    Ok(ProbeResult {
        total_size,
        supports_ranges: false,
        suggested_filename,
        etag,
        last_modified,
        content_type,
    })
}

fn parse_content_range_total(header_val: &str) -> Option<u64> {
    // e.g. "bytes 0-0/123456"
    let slash = header_val.rfind('/')?;
    let total_str = header_val[slash + 1..].trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_server(payload: Arc<Vec<u8>>, allow_ranges: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let data = payload.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let Ok(n) = sock.read(&mut buf).await else { return };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let method = first_line.split_whitespace().next().unwrap_or("GET");
                    let range_hdr = req
                        .lines()
                        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                        .map(|l| l[6..].trim().to_string());

                    if method == "HEAD" {
                        let ar = if allow_ranges {
                            "Accept-Ranges: bytes\r\n"
                        } else {
                            ""
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"sample.bin\"\r\n{}\r\n",
                            data.len(),
                            ar
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }

                    if allow_ranges {
                        if let Some(rh) = range_hdr {
                            if let Some(spec) = rh.strip_prefix("bytes=") {
                                let parts: Vec<&str> = spec.split('-').collect();
                                let start: usize = parts[0].parse().unwrap_or(0);
                                let end: usize = parts
                                    .get(1)
                                    .and_then(|s| s.parse().ok())
                                    .unwrap_or(data.len() - 1)
                                    .min(data.len() - 1);
                                let slice = &data[start..=end];
                                let hdr = format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n\r\n",
                                    start,
                                    end,
                                    data.len(),
                                    slice.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(slice).await;
                                return;
                            }
                        }
                    }

                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                        data.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&data).await;
                });
            }
        });
        format!("http://127.0.0.1:{}/sample.bin", addr.port())
    }

    #[tokio::test]
    async fn segmented_download_matches_payload_byte_for_byte() {
        let payload: Vec<u8> = (0..(1_100_000usize)).map(|i| (i % 251) as u8).collect();
        let url = spawn_mock_server(Arc::new(payload.clone()), true).await;

        let dir = std::env::temp_dir().join(format!("win81dm_test_seg_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();

        let (engine, mut rx) = DownloadEngine::new(0, "TestUA/1.0".to_string(), 2, 1);
        let item = DownloadItem::new(url, "download.bin".to_string(), dir.clone(), Uuid::new_v4(), 4);
        engine.start(item);

        let mut completed_path = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("timed out")
        {
            match ev {
                EngineEvent::Completed { final_path, .. } => {
                    completed_path = Some(final_path);
                    break;
                }
                EngineEvent::StatusChanged {
                    status: DownloadStatus::Error,
                    error,
                    ..
                } => panic!("Download failed: {:?}", error),
                _ => {}
            }
        }

        let out = std::fs::read(completed_path.expect("no completion event")).unwrap();
        assert_eq!(out, payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn single_stream_fallback_when_no_ranges() {
        let payload: Vec<u8> = (0..120_000usize).map(|i| ((i * 7) % 256) as u8).collect();
        let url = spawn_mock_server(Arc::new(payload.clone()), false).await;

        let dir = std::env::temp_dir().join(format!("win81dm_test_single_{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();

        let (engine, mut rx) = DownloadEngine::new(0, "TestUA/1.0".to_string(), 1, 1);
        let item = DownloadItem::new(url, "fallback.bin".to_string(), dir.clone(), Uuid::new_v4(), 4);
        engine.start(item);

        let mut completed_path = None;
        while let Some(ev) = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("timed out")
        {
            match ev {
                EngineEvent::Completed { final_path, .. } => {
                    completed_path = Some(final_path);
                    break;
                }
                EngineEvent::StatusChanged {
                    status: DownloadStatus::Error,
                    error,
                    ..
                } => panic!("Fallback failed: {:?}", error),
                _ => {}
            }
        }

        let out = std::fs::read(completed_path.expect("no completion event")).unwrap();
        assert_eq!(out, payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn segment_splitting_covers_full_range() {
        let segs = build_segments(2_000_000, 8);
        assert!(segs.len() >= 4);
        assert_eq!(segs.first().unwrap().start, 0);
        assert_eq!(segs.last().unwrap().end, 1_999_999);
        let sum: u64 = segs.iter().map(|s| s.total_len()).sum();
        assert_eq!(sum, 2_000_000);
    }
}
