use intclip_core::{CoreError, OperationContext, OutputFormat, SourceAdapter};
use reqwest::blocking::Client;
use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, copy};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quality {
    pub id: String,
    pub uri: String,
    pub label: String,
    pub bandwidth: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub codecs: Option<String>,
    pub audio_group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioRendition {
    pub group_id: Option<String>,
    pub uri: Option<String>,
    pub is_default: bool,
    pub autoselect: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaPlaylist {
    pub segments: Vec<MediaSegment>,
    pub init_segment: Option<String>,
    pub has_end_list: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaSegment {
    pub uri: String,
    pub duration_seconds: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPlan {
    pub selected_quality: Option<Quality>,
    pub default_audio_uri: Option<String>,
    pub media_playlist: Option<MediaPlaylist>,
}

#[derive(Debug, Clone)]
pub struct DownloadRequest {
    pub playlist_url: String,
    pub output_dir: PathBuf,
    pub file_name: String,
    pub selected_quality_id: Option<String>,
    pub ffmpeg_path: Option<PathBuf>,
    pub speed_limit_kbps: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadResult {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub downloaded_bytes: u64,
    pub selected_quality_label: Option<String>,
}

#[derive(Debug, Clone)]
struct SegmentTask {
    url: String,
    path: PathBuf,
}

#[derive(Debug, Clone)]
struct TrackFiles {
    name: &'static str,
    init_path: Option<PathBuf>,
    segment_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "playlistType", rename_all = "camelCase")]
pub enum Inspection {
    Master {
        qualities: Vec<Quality>,
        audio_renditions: Vec<AudioRendition>,
    },
    Media(MediaPlaylist),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HlsError {
    InvalidPlaylist,
    InvalidSourceUrl,
    UnsupportedEncryption,
    UnsupportedByteRange,
    UnsupportedLowLatencyParts,
    MissingVariantUri,
    MissingSegmentUri,
    MissingInitUri,
    MultipleInitSegments,
    UnknownQuality(String),
    NoSelectableQuality,
    Network(String),
    Io(String),
    Ffmpeg(String),
    Cancelled,
    Core(CoreError),
}

impl HlsError {
    /// Stable user-facing error text shared with the Node engine contract.
    pub fn message(&self) -> String {
        match self {
            Self::InvalidPlaylist => "Playlist M3U8 tidak valid.".into(),
            Self::InvalidSourceUrl => "URL sumber harus HTTP/HTTPS tanpa kredensial tertanam.".into(),
            Self::UnsupportedEncryption => "HLS terenkripsi tidak didukung.".into(),
            Self::UnsupportedByteRange => "Playlist byte-range belum didukung.".into(),
            Self::UnsupportedLowLatencyParts => "Playlist low-latency HLS belum didukung.".into(),
            Self::MissingVariantUri => "URI variant tidak ditemukan.".into(),
            Self::MissingSegmentUri => "Segmen media tidak ditemukan.".into(),
            Self::MissingInitUri => "URI init segment tidak ditemukan.".into(),
            Self::MultipleInitSegments => "Playlist yang mengganti init segment di tengah stream belum didukung.".into(),
            Self::UnknownQuality(_) => "Selected quality is no longer available. Refresh the stream and choose again.".into(),
            Self::NoSelectableQuality => "This playlist has no selectable quality variants. Refresh the stream and choose source quality.".into(),
            Self::Network(message) | Self::Io(message) | Self::Ffmpeg(message) => message.clone(),
            Self::Cancelled => "Download cancelled.".into(),
            Self::Core(CoreError::ProxyUnavailable) => "Proxy mode dipilih, tetapi HLS_PROXY_URL belum dikonfigurasi.".into(),
            Self::Core(CoreError::InvalidConcurrency(value)) => format!("Invalid concurrency: {value}."),
            Self::Core(CoreError::InvalidTransition { .. }) => "Invalid job status transition.".into(),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct HlsAdapter;

impl HlsAdapter {
    /// Downloads a validated HLS playlist into an MP4 using the explicit operation route.
    /// Cancellation stops queued work and aborts active asynchronous segment requests promptly.
    pub fn download_to(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_with_bytes(
            request,
            context,
            cancelled,
            Arc::new(move |completed, total, _bytes| progress(completed, total)),
        )
    }

    /// Downloads while reporting completed segments and cumulative bytes received so far.
    pub fn download_to_with_bytes(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        self.download_to_with_browser_headers(
            request,
            context,
            cancelled,
            &HashMap::new(),
            progress,
        )
    }

    pub fn download_to_with_browser_headers(
        &self,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        browser_headers: &HashMap<String, HeaderMap>,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<DownloadResult, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        if cancelled.load(Ordering::Relaxed) {
            return Err(HlsError::Cancelled);
        }

        let parsed_url = validate_source_url(&request.playlist_url)?;
        let client = make_client(context)?;
        let async_client = make_async_client(context)?;
        let master_text = fetch_text(&client, &request.playlist_url, browser_headers)?;
        let master = parse_playlist(&master_text)?;
        let master_url = parsed_url;

        let output_format = OutputFormat::from_quality_id(request.selected_quality_id.as_deref());
        let is_audio_only = output_format.is_audio_only();

        let (mut quality, mut video_playlist_url, mut audio_playlist_url) = match master {
            Inspection::Master {
                qualities,
                audio_renditions,
            } => {
                let quality = if is_audio_only {
                    // Prefer a variant carrying a separate audio rendition so we can skip video segments.
                    qualities
                        .iter()
                        .find(|item| default_audio_for_quality(item, &audio_renditions).is_some())
                        .or_else(|| {
                            qualities
                                .iter()
                                .min_by_key(|item| item.bandwidth.unwrap_or(u64::MAX))
                        })
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                } else if let Some(id) = request.selected_quality_id.as_deref() {
                    qualities
                        .iter()
                        .find(|item| item.id == id)
                        .cloned()
                        .ok_or_else(|| HlsError::UnknownQuality(id.to_owned()))?
                } else {
                    qualities
                        .iter()
                        .max_by_key(|item| item.bandwidth.unwrap_or(0))
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                };
                let video = resolve_url(&master_url, &quality.uri)?;
                let audio = default_audio_for_quality(&quality, &audio_renditions)
                    .map(|uri| resolve_url(&master_url, &uri))
                    .transpose()?;
                (Some(quality), video, audio)
            }
            Inspection::Media(_) => {
                if !is_audio_only
                    && request
                        .selected_quality_id
                        .as_deref()
                        .is_some_and(|id| id != "source")
                {
                    return Err(HlsError::NoSelectableQuality);
                }
                (None, request.playlist_url.clone(), None)
            }
        };

        let mut video_url = reqwest::Url::parse(&video_playlist_url)
            .map_err(|error| HlsError::Network(error.to_string()))?;
        let mut video_text = if video_playlist_url == request.playlist_url {
            master_text
        } else if is_audio_only && audio_playlist_url.is_some() {
            // Audio rendition already resolved separately; no need to fetch video playlist.
            String::new()
        } else {
            fetch_text(&client, &video_playlist_url, browser_headers)?
        };
        if !video_text.is_empty() {
            if let Inspection::Master {
                qualities,
                audio_renditions,
            } = parse_playlist(&video_text)?
            {
                let nested_quality = if is_audio_only {
                    qualities
                        .iter()
                        .find(|item| default_audio_for_quality(item, &audio_renditions).is_some())
                        .or_else(|| qualities.first())
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                } else {
                    qualities
                        .first()
                        .cloned()
                        .ok_or(HlsError::MissingVariantUri)?
                };
                if let Some(selected) = quality
                    .as_mut()
                    .filter(|selected| selected.height.is_none() && nested_quality.height.is_some())
                {
                    selected.label = nested_quality.label.clone();
                    selected.width = nested_quality.width;
                    selected.height = nested_quality.height;
                }
                if audio_playlist_url.is_none() {
                    audio_playlist_url =
                        default_audio_for_quality(&nested_quality, &audio_renditions)
                            .map(|uri| resolve_url(&video_url, &uri))
                            .transpose()?;
                }
                video_playlist_url = resolve_url(&video_url, &nested_quality.uri)?;
                video_url = reqwest::Url::parse(&video_playlist_url)
                    .map_err(|error| HlsError::Network(error.to_string()))?;
                if !(is_audio_only && audio_playlist_url.is_some()) {
                    video_text = fetch_text(&client, &video_playlist_url, browser_headers)?;
                } else {
                    video_text.clear();
                }
            }
        }
        let video = if is_audio_only && audio_playlist_url.is_some() {
            None
        } else {
            let Inspection::Media(video_playlist) = parse_playlist(&video_text)? else {
                return Err(HlsError::InvalidPlaylist);
            };
            Some((video_playlist, video_url))
        };
        let audio = if let Some(audio_url) = audio_playlist_url {
            let text = fetch_text(&client, &audio_url, browser_headers)?;
            let url = reqwest::Url::parse(&audio_url)
                .map_err(|error| HlsError::Network(error.to_string()))?;
            match parse_playlist(&text)? {
                Inspection::Media(playlist) => Some((playlist, url)),
                Inspection::Master { .. } => return Err(HlsError::InvalidPlaylist),
            }
        } else {
            None
        };

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let work_dir = std::env::temp_dir().join(format!("intclip-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&work_dir).map_err(io_error)?;
        let quality_label = match output_format {
            OutputFormat::M4a => Some("Audio only (M4A)".into()),
            OutputFormat::Mp3 => Some("Audio only (MP3)".into()),
            OutputFormat::Mp4 => quality.as_ref().map(|item| item.label.clone()),
        };
        let result = self.download_tracks(
            &async_client,
            request,
            context,
            cancelled,
            progress,
            quality_label,
            video,
            audio,
            output_format,
            &work_dir,
            browser_headers,
        );
        let _ = fs::remove_dir_all(&work_dir);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn download_tracks(
        &self,
        client: &reqwest::Client,
        request: &DownloadRequest,
        context: &OperationContext,
        cancelled: &AtomicBool,
        progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
        quality_label: Option<String>,
        video: Option<(MediaPlaylist, reqwest::Url)>,
        audio: Option<(MediaPlaylist, reqwest::Url)>,
        output_format: OutputFormat,
        work_dir: &Path,
        browser_headers: &HashMap<String, HeaderMap>,
    ) -> Result<DownloadResult, HlsError> {
        let mut tracks = Vec::new();
        let mut tasks = Vec::new();
        for (name, (playlist, base_url)) in video
            .into_iter()
            .map(|track| ("video", track))
            .chain(audio.into_iter().map(|track| ("audio", track)))
        {
            let init_path = if let Some(uri) = playlist.init_segment {
                let path = work_dir.join(format!("{name}-init.segment"));
                tasks.push(SegmentTask {
                    url: resolve_url(&base_url, &uri)?,
                    path: path.clone(),
                });
                Some(path)
            } else {
                None
            };
            let mut segment_paths = Vec::new();
            for (index, segment) in playlist.segments.iter().enumerate() {
                let path = work_dir.join(format!("{name}-{index:08}.segment"));
                tasks.push(SegmentTask {
                    url: resolve_url(&base_url, &segment.uri)?,
                    path: path.clone(),
                });
                segment_paths.push(path);
            }
            tracks.push(TrackFiles {
                name,
                init_path,
                segment_paths,
            });
        }
        if tasks.is_empty() {
            return Err(HlsError::MissingSegmentUri);
        }

        let task_count = tasks.len() as u64;
        let queue = Arc::new(Mutex::new(VecDeque::from(tasks)));
        let failure = Arc::new(Mutex::new(None::<String>));
        let completed = Arc::new(AtomicUsize::new(0));
        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let transferred_bytes = Arc::new(AtomicU64::new(0));
        let limiter = (request.speed_limit_kbps > 0).then(|| {
            Arc::new(TokenBucket::new(
                request.speed_limit_kbps.saturating_mul(1024),
            ))
        });
        let worker_count = context.concurrency.min(task_count as usize).max(1);
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(worker_count)
                .enable_all()
                .build()
                .map_err(|error| {
                    HlsError::Network(format!("Could not start async HTTP runtime: {error}"))
                })?,
        );
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                let client = client.clone();
                let queue = Arc::clone(&queue);
                let failure = Arc::clone(&failure);
                let completed = Arc::clone(&completed);
                let downloaded_bytes = Arc::clone(&downloaded_bytes);
                let transferred_bytes = Arc::clone(&transferred_bytes);
                let completed_for_transfer = Arc::clone(&completed);
                let progress = Arc::clone(&progress);
                let runtime = Arc::clone(&runtime);
                let browser_headers = browser_headers.clone();
                let limiter = limiter.clone();
                scope.spawn(move || {
                    loop {
                        if cancelled.load(Ordering::Relaxed) || failure.lock().unwrap().is_some() {
                            break;
                        }
                        let task = queue.lock().unwrap().pop_front();
                        let Some(task) = task else {
                            break;
                        };
                        let transfer_callback: Arc<dyn Fn(u64) + Send + Sync> = Arc::new({
                            let progress = Arc::clone(&progress);
                            let completed = Arc::clone(&completed_for_transfer);
                            move |bytes| {
                                progress(
                                    completed.load(Ordering::Relaxed) as u64,
                                    task_count,
                                    bytes,
                                )
                            }
                        });
                        match runtime.block_on(download_with_retry(
                            &client,
                            &task.url,
                            &task.path,
                            headers_for_url(&task.url, &browser_headers),
                            cancelled,
                            Arc::clone(&transferred_bytes),
                            transfer_callback,
                            limiter.clone(),
                        )) {
                            Ok(bytes) => {
                                downloaded_bytes.fetch_add(bytes, Ordering::Relaxed);
                                let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                                progress(
                                    done as u64,
                                    task_count,
                                    transferred_bytes.load(Ordering::Relaxed),
                                );
                            }
                            Err(error) => {
                                *failure.lock().unwrap() = Some(error);
                                break;
                            }
                        }
                    }
                });
            }
        });
        if cancelled.load(Ordering::Relaxed) {
            return Err(HlsError::Cancelled);
        }
        if let Some(error) = failure.lock().unwrap().clone() {
            return Err(HlsError::Network(error));
        }
        if completed.load(Ordering::Relaxed) != task_count as usize {
            return Err(HlsError::Network("segment download ended early".into()));
        }

        let mut joined = Vec::new();
        for track in &tracks {
            let path = work_dir.join(format!("joined-{}.media", track.name));
            let mut output = File::create(&path).map_err(io_error)?;
            if let Some(init) = &track.init_path {
                copy(&mut File::open(init).map_err(io_error)?, &mut output).map_err(io_error)?;
            }
            for segment in &track.segment_paths {
                copy(&mut File::open(segment).map_err(io_error)?, &mut output).map_err(io_error)?;
            }
            joined.push((track.name, path));
        }

        fs::create_dir_all(&request.output_dir).map_err(io_error)?;
        let ext = output_format.extension();
        let file_name = safe_file_name(&request.file_name, output_format);
        let output_path = request.output_dir.join(&file_name);
        // Keep FFmpeg's staging file on the output volume so the final rename works
        // even when the system temp directory and downloads folder are on different drives.
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary_output = request
            .output_dir
            .join(format!(".{file_name}.{nonce}.tmp.{ext}"));
        let ffmpeg = std::env::var_os("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
        let ffmpeg = request.ffmpeg_path.as_deref().unwrap_or(Path::new(&ffmpeg));
        let mut command = Command::new(ffmpeg);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000);
        }
        command.args(["-hide_banner", "-loglevel", "error", "-y"]);
        for (_, path) in &joined {
            command.arg("-i").arg(path);
        }
        let has_separate_audio =
            joined.iter().any(|(name, _)| *name == "video")
                && joined.iter().any(|(name, _)| *name == "audio");
        match output_format {
            OutputFormat::Mp4 => {
                command.args(["-map", "0:v:0?"]);
                if has_separate_audio {
                    command.args(["-map", "1:a:0?"]);
                } else {
                    command.args(["-map", "0:a:0?"]);
                }
                command.args(["-c", "copy", "-movflags", "+faststart"]);
            }
            OutputFormat::M4a => {
                let audio_map = if has_separate_audio { "1:a:0" } else { "0:a:0" };
                command.args(["-vn", "-map", audio_map, "-c:a", "copy", "-movflags", "+faststart"]);
            }
            OutputFormat::Mp3 => {
                let audio_map = if has_separate_audio { "1:a:0" } else { "0:a:0" };
                command.args(["-vn", "-map", audio_map, "-c:a", "libmp3lame", "-q:a", "2"]);
            }
        }
        command.arg(&temporary_output);
        let output_result = (|| {
            let result = command
                .output()
                .map_err(|error| HlsError::Ffmpeg(ffmpeg_start_message(error)))?;
            if !result.status.success() {
                let stderr = String::from_utf8_lossy(&result.stderr);
                let detail = if !stderr.trim().is_empty() {
                    tail_chars(&stderr, 1200)
                } else {
                    let stdout = String::from_utf8_lossy(&result.stdout);
                    if !stdout.trim().is_empty() {
                        tail_chars(&stdout, 1200)
                    } else {
                        format!("exit code {:?}", result.status.code())
                    }
                };
                return Err(HlsError::Ffmpeg(format!("FFmpeg gagal: {detail}")));
            }
            if cancelled.load(Ordering::Relaxed) {
                return Err(HlsError::Cancelled);
            }
            fs::rename(&temporary_output, &output_path).map_err(io_error)?;
            Ok(())
        })();
        if let Err(error) = output_result {
            let _ = fs::remove_file(&temporary_output);
            return Err(error);
        }
        let size_bytes = fs::metadata(&output_path).map_err(io_error)?.len();
        progress(
            task_count,
            task_count,
            transferred_bytes.load(Ordering::Relaxed),
        );
        Ok(DownloadResult {
            path: output_path,
            size_bytes,
            downloaded_bytes: downloaded_bytes.load(Ordering::Relaxed),
            selected_quality_label: quality_label,
        })
    }
    pub fn preview_with_ffmpeg(
        &self,
        playlist: &str,
        context: &OperationContext,
        ffmpeg_path: Option<&Path>,
    ) -> Result<Option<String>, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        let client = make_client(context)?;
        let master_url = validate_source_url(playlist)?;
        let text = fetch_text(&client, playlist, &HashMap::new())?;
        let mut media_text = text;
        let mut media_url = master_url;
        for _ in 0..2 {
            let Inspection::Master { qualities, .. } = parse_playlist(&media_text)? else {
                break;
            };
            let quality = qualities.first().ok_or(HlsError::MissingVariantUri)?;
            let url = resolve_url(&media_url, &quality.uri)?;
            media_url =
                reqwest::Url::parse(&url).map_err(|error| HlsError::Network(error.to_string()))?;
            media_text = fetch_text(&client, &url, &HashMap::new())?;
        }
        let Inspection::Media(media) = parse_playlist(&media_text)? else {
            return Err(HlsError::InvalidPlaylist);
        };
        let segment = media.segments.first().ok_or(HlsError::MissingSegmentUri)?;
        let mut sample = fetch_bytes(&client, &resolve_url(&media_url, &segment.uri)?)?;
        let is_fmp4 = media.init_segment.is_some();
        if let Some(init_uri) = media.init_segment {
            let init = fetch_bytes(&client, &resolve_url(&media_url, &init_uri)?)?;
            let mut combined = init;
            combined.append(&mut sample);
            sample = combined;
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let work_dir =
            std::env::temp_dir().join(format!("intclip-preview-{}-{nonce}", std::process::id()));
        fs::create_dir_all(&work_dir).map_err(io_error)?;
        let sample_path = work_dir.join(if is_fmp4 { "sample.mp4" } else { "sample.ts" });
        let result = (|| {
            fs::write(&sample_path, sample).map_err(io_error)?;
            let seek = segment
                .duration_seconds
                .map(|duration| duration.min(2.0).max(0.0) / 2.0)
                .unwrap_or(1.0);
            let fallback_ffmpeg =
                std::env::var_os("FFMPEG_PATH").unwrap_or_else(|| "ffmpeg".into());
            let ffmpeg = ffmpeg_path.unwrap_or_else(|| Path::new(&fallback_ffmpeg));
            let mut command = Command::new(ffmpeg);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            let output = command
                .args(["-hide_banner", "-loglevel", "error", "-i"])
                .arg(&sample_path)
                .arg("-ss")
                .arg(seek.to_string())
                .args([
                    "-frames:v",
                    "1",
                    "-an",
                    "-vf",
                    "scale=480:-2,format=yuvj420p",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "mjpeg",
                    "pipe:1",
                ])
                .output()
                .map_err(|error| {
                    HlsError::Ffmpeg(format!(
                        "Tidak dapat membuat thumbnail video: {}",
                        ffmpeg_start_message(error)
                    ))
                })?;
            if !output.status.success() || output.stdout.is_empty() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let detail = if stderr.is_empty() {
                    "frame tidak tersedia"
                } else {
                    stderr.trim()
                };
                return Err(HlsError::Ffmpeg(format!(
                    "Tidak dapat membuat thumbnail video: {}",
                    tail_chars(detail, 500)
                )));
            }
            Ok(Some(format!(
                "data:image/jpeg;base64,{}",
                base64_encode(&output.stdout)
            )))
        })();
        let _ = fs::remove_dir_all(&work_dir);
        result
    }
}

fn make_client(context: &OperationContext) -> Result<Client, HlsError> {
    let mut builder = Client::builder()
        .timeout(Duration::from_secs(60))
        .no_proxy()
        .user_agent("IntClip Rust Engine/0.1");
    if context.routing.route == intclip_core::NetworkRoute::Proxy {
        let proxy_url = context
            .routing
            .proxy_url
            .as_deref()
            .ok_or(HlsError::Core(CoreError::ProxyUnavailable))?;
        let proxy = make_proxy(proxy_url)?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|error| HlsError::Network(error.to_string()))
}

fn make_async_client(context: &OperationContext) -> Result<reqwest::Client, HlsError> {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .no_proxy()
        .user_agent("IntClip Rust Engine/0.1");
    if context.routing.route == intclip_core::NetworkRoute::Proxy {
        let proxy_url = context
            .routing
            .proxy_url
            .as_deref()
            .ok_or(HlsError::Core(CoreError::ProxyUnavailable))?;
        let proxy = make_proxy(proxy_url)?;
        builder = builder.proxy(proxy);
    }
    builder
        .build()
        .map_err(|error| HlsError::Network(error.to_string()))
}

fn make_proxy(proxy_url: &str) -> Result<reqwest::Proxy, HlsError> {
    let parsed = reqwest::Url::parse(proxy_url)
        .map_err(|_| HlsError::Network("Proxy URL tidak valid.".into()))?;
    if !matches!(parsed.scheme(), "http" | "https" | "socks5" | "socks5h") {
        return Err(HlsError::Network(
            "Skema proxy harus http, https, socks5, atau socks5h.".into(),
        ));
    }
    reqwest::Proxy::all(proxy_url)
        .map_err(|_| HlsError::Network("Invalid proxy configuration.".into()))
}

fn headers_for_url(url: &str, headers: &HashMap<String, HeaderMap>) -> HeaderMap {
    reqwest::Url::parse(url)
        .ok()
        .and_then(|parsed| {
            headers
                .get(parsed.origin().ascii_serialization().as_str())
                .cloned()
        })
        .unwrap_or_default()
}

fn fetch_text(
    client: &Client,
    url: &str,
    browser_headers: &HashMap<String, HeaderMap>,
) -> Result<String, HlsError> {
    let response = client
        .get(url)
        .headers(headers_for_url(url, browser_headers))
        .send()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?
        .error_for_status()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?;
    response
        .text()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))
}

fn fetch_bytes(client: &Client, url: &str) -> Result<Vec<u8>, HlsError> {
    client
        .get(url)
        .send()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?
        .error_for_status()
        .map_err(|error| HlsError::Network(normalize_network_error(error)))?
        .bytes()
        .map(|bytes| bytes.to_vec())
        .map_err(|error| HlsError::Network(normalize_network_error(error)))
}

fn normalize_network_error(error: reqwest::Error) -> String {
    if let Some(status) = error.status() {
        format!("HTTP request failed (status {}).", status.as_u16())
    } else if error.is_timeout() {
        "Request timed out.".into()
    } else {
        "Network request failed.".into()
    }
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = *chunk.get(1).unwrap_or(&0);
        let c = *chunk.get(2).unwrap_or(&0);
        encoded.push(TABLE[(a >> 2) as usize] as char);
        encoded.push(TABLE[(((a & 3) << 4) | (b >> 4)) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            TABLE[(((b & 15) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            TABLE[(c & 63) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

struct BucketState {
    tokens: f64,
    last_refill: Instant,
}

struct TokenBucket {
    bytes_per_sec: f64,
    max_burst_bytes: f64,
    state: Mutex<BucketState>,
}

impl TokenBucket {
    fn new(bytes_per_sec: u64) -> Self {
        let rate = bytes_per_sec.max(1) as f64;
        let max_burst_bytes = rate.max(16.0 * 1024.0);
        let initial_tokens = (rate * 0.25).min(32.0 * 1024.0);
        Self {
            bytes_per_sec: rate,
            max_burst_bytes,
            state: Mutex::new(BucketState {
                tokens: initial_tokens,
                last_refill: Instant::now(),
            }),
        }
    }

    fn reserve(&self, bytes: usize) -> Duration {
        let mut state = self.state.lock().unwrap();
        let now = Instant::now();
        let elapsed = now.duration_since(state.last_refill).as_secs_f64();
        state.last_refill = now;
        state.tokens = (state.tokens + elapsed * self.bytes_per_sec).min(self.max_burst_bytes);
        state.tokens -= bytes as f64;
        if state.tokens >= 0.0 {
            Duration::ZERO
        } else {
            Duration::from_secs_f64((-state.tokens) / self.bytes_per_sec)
        }
    }

    async fn acquire(&self, bytes: usize, cancelled: &AtomicBool) -> Result<(), String> {
        if cancelled.load(Ordering::Relaxed) {
            return Err("download cancelled".to_owned());
        }
        let wait = self.reserve(bytes);
        if wait.is_zero() {
            return Ok(());
        }
        tokio::select! {
            _ = wait_for_cancel(cancelled) => Err("download cancelled".to_owned()),
            _ = tokio::time::sleep(wait) => {
                if cancelled.load(Ordering::Relaxed) {
                    Err("download cancelled".to_owned())
                } else {
                    Ok(())
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn download_with_retry(
    client: &reqwest::Client,
    url: &str,
    path: &Path,
    headers: HeaderMap,
    cancelled: &AtomicBool,
    transferred_bytes: Arc<AtomicU64>,
    transfer_progress: Arc<dyn Fn(u64) + Send + Sync>,
    limiter: Option<Arc<TokenBucket>>,
) -> Result<u64, String> {
    let mut last_error = String::new();
    for attempt in 0..3 {
        if cancelled.load(Ordering::Relaxed) {
            return Err("download cancelled".into());
        }
        let result = async {
            let send = client.get(url).headers(headers.clone()).send();
            tokio::pin!(send);
            let response = tokio::select! {
                _ = wait_for_cancel(cancelled) => return Err("download cancelled".to_owned()),
                result = &mut send => result.map_err(normalize_network_error)?,
            };
            let mut response = response
                .error_for_status()
                .map_err(normalize_network_error)?;
            let mut file = File::create(path).map_err(|error| error.to_string())?;
            let mut downloaded = 0u64;
            loop {
                let next_chunk = response.chunk();
                tokio::pin!(next_chunk);
                let chunk = tokio::select! {
                    _ = wait_for_cancel(cancelled) => return Err("download cancelled".to_owned()),
                    result = &mut next_chunk => result.map_err(normalize_network_error)?,
                };
                let Some(chunk) = chunk else { break };
                use std::io::Write;
                file.write_all(&chunk).map_err(|error| error.to_string())?;
                downloaded += chunk.len() as u64;
                let total_received = transferred_bytes
                    .fetch_add(chunk.len() as u64, Ordering::Relaxed)
                    + chunk.len() as u64;
                transfer_progress(total_received);
                if let Some(limiter) = limiter.as_deref() {
                    limiter.acquire(chunk.len(), cancelled).await?;
                }
            }
            if downloaded == 0 {
                return Err("Segmen kosong.".to_owned());
            }
            Ok(downloaded)
        }
        .await;
        match result {
            Ok(bytes) => return Ok(bytes),
            Err(error) => {
                last_error = error;
                let _ = fs::remove_file(path);
                if cancelled.load(Ordering::Relaxed) || last_error == "download cancelled" {
                    return Err("download cancelled".into());
                }
                if attempt < 2 {
                    let backoff = Duration::from_millis(150 * (attempt + 1));
                    tokio::select! {
                        _ = wait_for_cancel(cancelled) => return Err("download cancelled".into()),
                        _ = tokio::time::sleep(backoff) => {}
                    }
                }
            }
        }
    }
    Err(format!("Segmen gagal setelah 3 percobaan: {last_error}"))
}

async fn wait_for_cancel(cancelled: &AtomicBool) {
    while !cancelled.load(Ordering::Relaxed) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn resolve_url(base: &reqwest::Url, reference: &str) -> Result<String, HlsError> {
    let url = base
        .join(reference)
        .map_err(|error| HlsError::Network(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(HlsError::InvalidPlaylist);
    }
    Ok(url.to_string())
}

fn validate_source_url(source: &str) -> Result<reqwest::Url, HlsError> {
    let url = reqwest::Url::parse(source).map_err(|_| HlsError::InvalidSourceUrl)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(HlsError::InvalidSourceUrl);
    }
    Ok(url)
}

fn safe_file_name(file_name: &str, format: OutputFormat) -> String {
    let ext = format.extension();
    let suffix = format!(".{ext}");
    let cleaned: String = file_name
        .chars()
        .map(|ch| {
            if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        format!("download{suffix}")
    } else if trimmed.to_ascii_lowercase().ends_with(&suffix) {
        trimmed.to_owned()
    } else {
        format!("{trimmed}{suffix}")
    }
}

fn io_error(error: io::Error) -> HlsError {
    HlsError::Io(error.to_string())
}

fn ffmpeg_start_message(error: io::Error) -> String {
    if error.kind() == io::ErrorKind::NotFound {
        "FFmpeg tidak ditemukan di PATH.".into()
    } else {
        error.to_string()
    }
}

fn tail_chars(text: &str, limit: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars[chars.len().saturating_sub(limit)..].iter().collect()
}

impl SourceAdapter for HlsAdapter {
    type Inspection = Inspection;
    type Preview = Option<String>;
    type DownloadPlan = DownloadPlan;
    type Error = HlsError;

    fn source_type(&self) -> &'static str {
        "hls"
    }

    fn inspect(&self, playlist: &str, context: &OperationContext) -> Result<Inspection, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        parse_playlist(playlist)
    }

    fn preview(
        &self,
        playlist: &str,
        context: &OperationContext,
    ) -> Result<Option<String>, HlsError> {
        self.preview_with_ffmpeg(playlist, context, None)
    }

    fn download(
        &self,
        playlist: &str,
        selected_quality_id: Option<&str>,
        context: &OperationContext,
    ) -> Result<DownloadPlan, HlsError> {
        context.validate().map_err(HlsError::Core)?;
        match parse_playlist(playlist)? {
            Inspection::Media(media_playlist) => {
                if selected_quality_id.is_some_and(|id| id != "source") {
                    return Err(HlsError::NoSelectableQuality);
                }
                Ok(DownloadPlan {
                    selected_quality: None,
                    default_audio_uri: None,
                    media_playlist: Some(media_playlist),
                })
            }
            Inspection::Master {
                qualities,
                audio_renditions,
            } => {
                let selected_quality = if let Some(id) = selected_quality_id {
                    Some(
                        qualities
                            .iter()
                            .find(|quality| quality.id == id)
                            .cloned()
                            .ok_or_else(|| HlsError::UnknownQuality(id.to_owned()))?,
                    )
                } else {
                    qualities
                        .iter()
                        .max_by_key(|quality| quality.bandwidth.unwrap_or(0))
                        .cloned()
                };
                Ok(DownloadPlan {
                    default_audio_uri: selected_quality
                        .as_ref()
                        .and_then(|quality| default_audio_for_quality(quality, &audio_renditions)),
                    selected_quality,
                    media_playlist: None,
                })
            }
        }
    }
}

fn parse_playlist(playlist: &str) -> Result<Inspection, HlsError> {
    let lines: Vec<&str> = playlist
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.first().copied() != Some("#EXTM3U") {
        return Err(HlsError::InvalidPlaylist);
    }
    if lines.iter().any(|line| {
        let upper = line.to_ascii_uppercase();
        upper.starts_with("#EXT-X-KEY:") && !upper.contains("METHOD=NONE")
    }) {
        return Err(HlsError::UnsupportedEncryption);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-SESSION-KEY:"))
    {
        return Err(HlsError::UnsupportedEncryption);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-BYTERANGE"))
    {
        return Err(HlsError::UnsupportedByteRange);
    }
    if lines
        .iter()
        .any(|line| line.to_ascii_uppercase().starts_with("#EXT-X-PART:"))
    {
        return Err(HlsError::UnsupportedLowLatencyParts);
    }

    let mut qualities = Vec::new();
    let mut audio_renditions = Vec::new();
    let mut pending_variant: Option<(String, String)> = None;
    let mut pending_duration = None;
    let mut init_segment = None;
    let mut init_segment_seen = false;
    let mut segments = Vec::new();
    let mut has_end_list = false;

    for (line_index, line) in lines.iter().copied().enumerate().skip(1) {
        if line.starts_with("#EXT-X-MEDIA:") {
            let attrs = parse_attributes(line.trim_start_matches("#EXT-X-MEDIA:"));
            if attrs.get("TYPE").is_some_and(|value| value == "AUDIO") {
                audio_renditions.push(AudioRendition {
                    group_id: attrs.get("GROUP-ID").cloned(),
                    uri: attrs.get("URI").filter(|uri| !uri.is_empty()).cloned(),
                    is_default: attrs.get("DEFAULT").is_some_and(|value| value == "YES"),
                    autoselect: attrs.get("AUTOSELECT").is_some_and(|value| value == "YES"),
                });
            }
        } else if line.starts_with("#EXT-X-STREAM-INF:") {
            if pending_variant.is_some() {
                return Err(HlsError::MissingVariantUri);
            }
            pending_variant = Some((
                line.trim_start_matches("#EXT-X-STREAM-INF:").to_owned(),
                line_index.to_string(),
            ));
        } else if pending_variant.is_some() && !line.starts_with('#') {
            let (attrs_text, variant_id) = pending_variant.take().expect("pending variant checked");
            let attrs = parse_attributes(&attrs_text);
            let bandwidth = attrs
                .get("BANDWIDTH")
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|value| *value > 0)
                .or_else(|| {
                    attrs
                        .get("AVERAGE-BANDWIDTH")
                        .and_then(|value| value.parse().ok())
                });
            let (width, height) = attrs
                .get("RESOLUTION")
                .and_then(|value| {
                    value
                        .to_ascii_lowercase()
                        .split_once('x')
                        .map(|(w, h)| (w.parse().ok(), h.parse().ok()))
                })
                .unwrap_or((None, None));
            let label = match (height, bandwidth) {
                (Some(height), Some(bandwidth)) => {
                    format!("{height}p · ~{:.1} Mbps", bandwidth as f64 / 1_000_000.0)
                }
                (Some(height), None) => format!("{height}p"),
                (None, Some(bandwidth)) => format!("{:.1} Mbps", bandwidth as f64 / 1_000_000.0),
                (None, None) => "Source quality".into(),
            };
            qualities.push(Quality {
                id: variant_id,
                uri: line.to_owned(),
                label,
                bandwidth,
                width,
                height,
                codecs: attrs.get("CODECS").cloned(),
                audio_group_id: attrs.get("AUDIO").cloned(),
            });
        } else if pending_variant.is_some() {
            // EXT-X-STREAM-INF applies to the next non-comment URI.
            continue;
        } else if let Some(value) = line.strip_prefix("#EXTINF:") {
            pending_duration = value
                .split(',')
                .next()
                .and_then(|duration| duration.parse().ok());
        } else if let Some(value) = line.strip_prefix("#EXT-X-MAP:") {
            if init_segment_seen {
                return Err(HlsError::MultipleInitSegments);
            }
            init_segment_seen = true;
            let attrs = parse_attributes(value);
            init_segment = Some(
                attrs
                    .get("URI")
                    .filter(|uri| !uri.is_empty())
                    .cloned()
                    .ok_or(HlsError::MissingInitUri)?,
            );
            if attrs.contains_key("BYTERANGE") {
                return Err(HlsError::UnsupportedByteRange);
            }
        } else if line == "#EXT-X-ENDLIST" {
            has_end_list = true;
        } else if !line.starts_with('#') {
            segments.push(MediaSegment {
                uri: line.to_owned(),
                duration_seconds: pending_duration.take(),
            });
        }
    }
    if pending_variant.is_some() {
        return Err(HlsError::MissingVariantUri);
    }
    if !qualities.is_empty() {
        qualities.sort_by(|a, b| {
            let a_pixels = u64::from(a.width.unwrap_or(0)) * u64::from(a.height.unwrap_or(0));
            let b_pixels = u64::from(b.width.unwrap_or(0)) * u64::from(b.height.unwrap_or(0));
            b.bandwidth
                .unwrap_or(0)
                .cmp(&a.bandwidth.unwrap_or(0))
                .then_with(|| b_pixels.cmp(&a_pixels))
        });
        return Ok(Inspection::Master {
            qualities,
            audio_renditions,
        });
    }
    if segments.is_empty() {
        return Err(HlsError::MissingSegmentUri);
    }
    Ok(Inspection::Media(MediaPlaylist {
        segments,
        init_segment,
        has_end_list,
    }))
}

fn default_audio_for_quality(quality: &Quality, renditions: &[AudioRendition]) -> Option<String> {
    let group = quality.audio_group_id.as_ref()?;
    let mut selected: Option<&AudioRendition> = None;
    for rendition in renditions
        .iter()
        .filter(|rendition| rendition.group_id.as_ref() == Some(group) && rendition.uri.is_some())
    {
        let replace = selected.is_none_or(|current| {
            rendition.is_default
                || (!current.is_default && rendition.autoselect && !current.autoselect)
        });
        if replace {
            selected = Some(rendition);
        }
    }
    selected.and_then(|rendition| rendition.uri.clone())
}

fn parse_attributes(input: &str) -> std::collections::BTreeMap<String, String> {
    let mut attrs = std::collections::BTreeMap::new();
    let mut part = String::new();
    let mut quoted = false;
    let mut fields = Vec::new();
    for ch in input.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                part.push(ch);
            }
            ',' if !quoted => {
                fields.push(std::mem::take(&mut part));
            }
            _ => part.push(ch),
        }
    }
    if !part.is_empty() {
        fields.push(part);
    }
    for field in fields {
        if let Some((key, value)) = field.split_once('=') {
            attrs.insert(
                key.trim().to_ascii_uppercase(),
                value.trim().trim_matches('"').to_owned(),
            );
        }
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use intclip_core::{NetworkRoute, RoutingConfig};

    fn context() -> OperationContext {
        OperationContext {
            routing: RoutingConfig {
                route: NetworkRoute::Direct,
                proxy_url: None,
            },
            concurrency: 8,
        }
    }

    #[test]
    fn parses_master_variants_and_separate_default_audio() {
        let input = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let Inspection::Master {
            qualities,
            audio_renditions,
        } = HlsAdapter.inspect(input, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(qualities[0].label, "720p · ~1.8 Mbps");
        assert_eq!(qualities[0].id, "3");
        assert_eq!(qualities[0].codecs.as_deref(), Some("avc1,mp4a"));
        assert_eq!(qualities[0].audio_group_id.as_deref(), Some("aud"));
        assert_eq!(audio_renditions.len(), 2);
    }

    #[test]
    fn zero_bandwidth_falls_back_to_average_bandwidth_like_node() {
        let input = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=0,AVERAGE-BANDWIDTH=950000,RESOLUTION=640X360\nlow.m3u8\n";
        let Inspection::Master { qualities, .. } = HlsAdapter.inspect(input, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        assert_eq!(qualities[0].bandwidth, Some(950_000));
        assert_eq!(qualities[0].label, "360p · ~0.9 Mbps");
    }

    #[test]
    fn parses_fmp4_init_segment_and_media_segments() {
        let input = include_str!("../../../fixtures/hls/media-fmp4.m3u8");
        let Inspection::Media(media) = HlsAdapter.inspect(input, &context()).unwrap() else {
            panic!("expected media playlist");
        };
        assert_eq!(media.init_segment.as_deref(), Some("init.mp4"));
        assert_eq!(media.segments.len(), 2);
        assert_eq!(media.segments[0].duration_seconds, Some(4.5));
        assert!(media.has_end_list);
    }

    #[test]
    fn rust_parsing_matches_the_shared_node_parity_fixture() {
        let expected: serde_json::Value =
            serde_json::from_str(include_str!("../../../fixtures/hls/parity.json")).unwrap();
        let master = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let Inspection::Master { qualities, .. } = HlsAdapter.inspect(master, &context()).unwrap()
        else {
            panic!("expected master playlist");
        };
        let plan = HlsAdapter.download(master, None, &context()).unwrap();
        let actual = serde_json::json!({
            "qualities": qualities.iter().map(|quality| serde_json::json!({
                "id": quality.id,
                "label": quality.label,
                "bandwidth": quality.bandwidth,
                "width": quality.width,
                "height": quality.height,
            })).collect::<Vec<_>>(),
            "selectedId": plan.selected_quality.as_ref().map(|quality| &quality.id),
            "defaultAudioUri": plan.default_audio_uri,
        });
        assert_eq!(actual, expected["master"]);

        let media_text = include_str!("../../../fixtures/hls/media-fmp4.m3u8");
        let Inspection::Media(media) = HlsAdapter.inspect(media_text, &context()).unwrap() else {
            panic!("expected media playlist");
        };
        let actual = serde_json::json!({
            "container": if media.init_segment.is_some() { "mp4" } else { "ts" },
            "initSegment": media.init_segment,
            "segments": media.segments.iter().map(|segment| &segment.uri).collect::<Vec<_>>(),
            "hasEndList": media.has_end_list,
        });
        assert_eq!(actual, expected["media"]);

        for case in expected["errors"].as_array().unwrap() {
            let playlist = case["playlist"].as_str().unwrap();
            let error = HlsAdapter.inspect(playlist, &context()).unwrap_err();
            assert_eq!(error.message(), case["message"].as_str().unwrap(), "{case}");
        }
    }

    #[test]
    fn rejects_encryption_and_byte_ranges() {
        let encrypted = include_str!("../../../fixtures/hls/encrypted.m3u8");
        assert_eq!(
            HlsAdapter.inspect(encrypted, &context()),
            Err(HlsError::UnsupportedEncryption)
        );
        let ranged = include_str!("../../../fixtures/hls/byterange.m3u8");
        assert_eq!(
            HlsAdapter.inspect(ranged, &context()),
            Err(HlsError::UnsupportedByteRange)
        );
    }

    #[test]
    fn rejects_unsupported_low_latency_and_init_byte_ranges() {
        let low_latency = "#EXTM3U\n#EXT-X-PART:DURATION=0.2,URI=\"part.m4s\"\n";
        assert_eq!(
            HlsAdapter.inspect(low_latency, &context()),
            Err(HlsError::UnsupportedLowLatencyParts)
        );
        let session_key =
            "#EXTM3U\n#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"key.bin\"\n#EXTINF:2,\na.ts\n";
        assert_eq!(
            HlsAdapter.inspect(session_key, &context()),
            Err(HlsError::UnsupportedEncryption)
        );
        assert_eq!(
            HlsAdapter.inspect(
                "#EXTM3U\n#ext-x-key:method=AES-128\n#EXTINF:2,\na.ts",
                &context()
            ),
            Err(HlsError::UnsupportedEncryption)
        );
        let map_range =
            "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"100@0\"\n#EXTINF:2,\na.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(map_range, &context()),
            Err(HlsError::UnsupportedByteRange)
        );
        assert_eq!(
            HlsAdapter.inspect(
                "#EXTM3U\n#EXT-X-MAP:URI=\"\"\n#EXTINF:2,\na.m4s\n",
                &context()
            ),
            Err(HlsError::MissingInitUri)
        );
    }

    #[test]
    fn playlist_inspection_serializes_with_the_documented_discriminator() {
        let inspection = HlsAdapter
            .inspect(
                "#EXTM3U\n#EXTINF:2,\nsegment.ts\n#EXT-X-ENDLIST\n",
                &context(),
            )
            .unwrap();
        let value = serde_json::to_value(inspection).unwrap();
        assert_eq!(value["playlistType"], "media");
        assert_eq!(value["hasEndList"], true);
        assert_eq!(value["segments"][0]["durationSeconds"], 2.0);
        assert_eq!(value["segments"][0]["uri"], "segment.ts");
    }

    #[test]
    fn rejects_missing_or_replaced_init_segments() {
        let missing = "#EXTM3U\n#EXT-X-MAP:\n#EXTINF:2,\nsegment.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(missing, &context()),
            Err(HlsError::MissingInitUri)
        );
        let replaced = "#EXTM3U\n#EXT-X-MAP:URI=\"init1.mp4\"\n#EXT-X-MAP:URI=\"init2.mp4\"\n#EXTINF:2,\nsegment.m4s\n";
        assert_eq!(
            HlsAdapter.inspect(replaced, &context()),
            Err(HlsError::MultipleInitSegments)
        );
    }

    #[test]
    fn selected_proxy_is_never_silently_downgraded() {
        let ctx = OperationContext {
            routing: RoutingConfig {
                route: NetworkRoute::Proxy,
                proxy_url: None,
            },
            concurrency: 8,
        };
        assert_eq!(
            HlsAdapter.inspect("#EXTM3U\n#EXTINF:2,\na.ts", &ctx),
            Err(HlsError::Core(CoreError::ProxyUnavailable))
        );
    }

    #[test]
    fn download_operation_selects_quality_and_rejects_unknown_ids() {
        let master = include_str!("../../../fixtures/hls/master-audio.m3u8");
        let plan = HlsAdapter.download(master, None, &context()).unwrap();
        assert_eq!(
            plan.selected_quality
                .as_ref()
                .map(|quality| quality.id.as_str()),
            Some("3")
        );
        assert_eq!(plan.default_audio_uri.as_deref(), Some("audio.m3u8"));
        assert_eq!(
            HlsAdapter.download(master, Some("missing"), &context()),
            Err(HlsError::UnknownQuality("missing".into()))
        );
        let empty_audio_uri = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",DEFAULT=YES,URI=\"\"\n#EXT-X-STREAM-INF:BANDWIDTH=1000,AUDIO=\"a\"\nvariant.m3u8\n";
        assert_eq!(
            HlsAdapter
                .download(empty_audio_uri, None, &context())
                .unwrap()
                .default_audio_uri,
            None
        );
    }

    #[test]
    fn missing_variant_uri_and_non_source_quality_selection_match_node_errors() {
        assert_eq!(
            HlsAdapter.inspect("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n", &context()),
            Err(HlsError::MissingVariantUri)
        );
        let media = "#EXTM3U\n#EXTINF:2,\nsegment.ts\n";
        assert_eq!(
            HlsAdapter.download(media, Some("720p"), &context()),
            Err(HlsError::NoSelectableQuality)
        );
        assert!(
            HlsAdapter
                .download(media, Some("source"), &context())
                .is_ok()
        );
        let comments_between =
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\n# comment\nvariant.m3u8\n";
        assert!(matches!(
            HlsAdapter.inspect(comments_between, &context()),
            Ok(Inspection::Master { .. })
        ));
        assert_eq!(
            HlsAdapter.inspect("# comment\n#EXTM3U\n#EXTINF:2,\na.ts", &context()),
            Err(HlsError::InvalidPlaylist)
        );
    }

    #[test]
    fn source_url_rejects_credentials_and_non_http_schemes_before_requests() {
        for url in [
            "https://user:secret@example.test/media.m3u8",
            "ftp://example.test/media.m3u8",
        ] {
            let request = DownloadRequest {
                playlist_url: url.into(),
                output_dir: PathBuf::from("unused"),
                file_name: "clip".into(),
                selected_quality_id: None,
                ffmpeg_path: None,
                speed_limit_kbps: 0,
            };
            assert_eq!(
                HlsAdapter.download_to(
                    &request,
                    &context(),
                    &AtomicBool::new(false),
                    Arc::new(|_, _| {})
                ),
                Err(HlsError::InvalidSourceUrl)
            );
        }
    }

    #[test]
    fn hls_errors_expose_stable_node_compatible_messages() {
        assert_eq!(
            HlsError::InvalidPlaylist.message(),
            "Playlist M3U8 tidak valid."
        );
        assert_eq!(
            HlsError::UnsupportedEncryption.message(),
            "HLS terenkripsi tidak didukung."
        );
        assert_eq!(
            HlsError::UnsupportedLowLatencyParts.message(),
            "Playlist low-latency HLS belum didukung."
        );
        assert_eq!(
            HlsError::MissingSegmentUri.message(),
            "Segmen media tidak ditemukan."
        );
        assert_eq!(
            HlsError::NoSelectableQuality.message(),
            "This playlist has no selectable quality variants. Refresh the stream and choose source quality."
        );
    }

    #[test]
    fn proxy_scheme_errors_match_node_validation() {
        assert_eq!(
            make_proxy("ftp://proxy.example:8080").err().unwrap(),
            HlsError::Network("Skema proxy harus http, https, socks5, atau socks5h.".into())
        );
        assert_eq!(
            make_proxy("not a url").err().unwrap(),
            HlsError::Network("Proxy URL tidak valid.".into())
        );
    }

    #[test]
    fn token_bucket_throttles_and_cancels_promptly() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();

        // Pacing check: 10 KiB/s starts with 2560 initial tokens; requesting 4560 bytes
        // requires ~200ms wait.
        let bucket = TokenBucket::new(10 * 1024);
        let cancelled = AtomicBool::new(false);
        let start = Instant::now();
        rt.block_on(bucket.acquire(4560, &cancelled)).unwrap();
        assert!(start.elapsed() >= Duration::from_millis(120));

        // Cancellation check: requesting 100 KiB at 1 KiB/s would wait ~100s,
        // but setting cancelled must abort promptly.
        let slow_bucket = Arc::new(TokenBucket::new(1024));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let cancel_trigger = Arc::clone(&cancel_flag);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(80));
            cancel_trigger.store(true, Ordering::Relaxed);
        });
        let cancel_start = Instant::now();
        let res = rt.block_on(slow_bucket.acquire(100 * 1024, &cancel_flag));
        assert_eq!(res, Err("download cancelled".to_owned()));
        assert!(cancel_start.elapsed() < Duration::from_millis(500));
    }
}
