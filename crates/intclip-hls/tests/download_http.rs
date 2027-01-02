use intclip_core::{NetworkRoute, OperationContext, RoutingConfig, SourceAdapter, SubtitleMode};
use intclip_hls::{DownloadRequest, HlsAdapter};
use reqwest::header::{AUTHORIZATION, COOKIE, HeaderMap, HeaderValue, ORIGIN, REFERER, USER_AGENT};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MEDIA_PLAYLIST: &str = "#EXTM3U\n#EXTINF:1,\nsegment.ts\n#EXT-X-ENDLIST\n";
const VIDEO_PLAYLIST: &str = "#EXTM3U\n#EXTINF:1,\nvideo.ts\n#EXT-X-ENDLIST\n";
const AUDIO_PLAYLIST: &str = "#EXTM3U\n#EXTINF:1,\naudio.ts\n#EXT-X-ENDLIST\n";
const MASTER_PLAYLIST: &str = include_str!("../../../fixtures/hls/master-audio.m3u8");
const VIDEO_SEGMENT: &[u8] = include_bytes!("../../../fixtures/hls/segment.ts");
const AUDIO_SEGMENT: &[u8] = include_bytes!("../../../fixtures/hls/audio-segment.ts");
const FMP4_PLAYLIST: &str = include_str!("../../../fixtures/hls/fmp4/media.m3u8");
const FMP4_INIT: &[u8] = include_bytes!("../../../fixtures/hls/fmp4/init.mp4");
const FMP4_SEGMENT: &[u8] = include_bytes!("../../../fixtures/hls/fmp4/segment0.m4s");
const NESTED_ROOT: &str =
    "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720\nnested/master.m3u8\n";
const NESTED_MASTER: &str = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Default\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=1800000,RESOLUTION=1280x720,AUDIO=\"aud\"\nvideo.m3u8\n";

fn serve_routes(
    routes: HashMap<&'static str, (&'static str, &'static [u8])>,
    expected_requests: usize,
) -> (String, JoinHandle<usize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut served = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while served < expected_requests && std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let line = String::from_utf8_lossy(&request[..length]);
            let path = line.split_whitespace().nth(1).unwrap_or("/");
            let (status, content_type, body) = routes
                .get(path)
                .map(|(kind, body)| ("200 OK", *kind, *body))
                .unwrap_or(("404 Not Found", "text/plain", b"not found".as_slice()));
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            let _ = stream.flush();
            served += 1;
        }
        served
    });
    (format!("http://{address}"), server)
}

fn direct_context() -> OperationContext {
    OperationContext {
        routing: RoutingConfig {
            route: NetworkRoute::Direct,
            proxy_url: None,
        },
        concurrency: 2,
    }
}

fn output_dir() -> std::path::PathBuf {
    static OUTPUT_DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let seq = OUTPUT_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("intclip-test-{}-{nonce}-{seq}", std::process::id()))
}

fn download_request(playlist_url: String, output_dir: std::path::PathBuf) -> DownloadRequest {
    DownloadRequest {
        playlist_url,
        output_dir,
        file_name: "smoke.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    }
}

fn assert_playable_mp4(path: &std::path::Path, expect_audio: bool) {
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type,duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let probe_stdout = String::from_utf8_lossy(&probe.stdout).into_owned();
    let stream_rows: Vec<_> = probe_stdout
        .lines()
        .filter_map(|line| {
            let (kind, duration) = line.split_once(',')?;
            Some((kind, duration.parse::<f64>().ok()?))
        })
        .collect();
    assert!(stream_rows.iter().any(|(kind, _)| *kind == "video"));
    if expect_audio {
        assert!(stream_rows.iter().any(|(kind, _)| *kind == "audio"));
        let video_duration = stream_rows
            .iter()
            .find(|(kind, _)| *kind == "video")
            .unwrap()
            .1;
        let audio_duration = stream_rows
            .iter()
            .find(|(kind, _)| *kind == "audio")
            .unwrap()
            .1;
        assert!((video_duration - audio_duration).abs() < 0.25);
    }
}

fn ffmpeg_available() -> bool {
    if Command::new("ffmpeg").arg("-version").output().is_err()
        || Command::new("ffprobe").arg("-version").output().is_err()
    {
        eprintln!("skipping end-to-end HLS test: FFmpeg and FFprobe are required");
        false
    } else {
        true
    }
}

#[test]
fn downloads_http_hls_segment_and_remuxes_a_playable_mp4() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", MEDIA_PLAYLIST.as_bytes()),
            ),
            ("/segment.ts", ("video/mp2t", VIDEO_SEGMENT)),
        ]),
        2,
    );
    let output_dir = output_dir();
    let request = download_request(format!("{base_url}/media.m3u8"), output_dir.clone());
    let progress = Arc::new(Mutex::new((0, 0)));
    let callback = {
        let progress = Arc::clone(&progress);
        Arc::new(move |done, total| *progress.lock().unwrap() = (done, total))
    };
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &AtomicBool::new(false),
        callback,
    );
    let result = result.unwrap();
    assert_eq!(server.join().unwrap(), 2);
    assert!(result.size_bytes > 0);
    assert_eq!(result.downloaded_bytes, VIDEO_SEGMENT.len() as u64);
    assert_eq!(*progress.lock().unwrap(), (1, 1));
    assert_playable_mp4(&result.path, false);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn preview_extracts_jpeg_data_url_from_http_media_playlist() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", MEDIA_PLAYLIST.as_bytes()),
            ),
            ("/segment.ts", ("video/mp2t", VIDEO_SEGMENT)),
        ]),
        2,
    );
    let preview = HlsAdapter
        .preview(&format!("{base_url}/media.m3u8"), &direct_context())
        .unwrap();
    assert_eq!(server.join().unwrap(), 2);
    let preview = preview.expect("preview should be generated for the fixture");
    assert!(preview.starts_with("data:image/jpeg;base64,/9j/"));
}

#[test]
fn preview_extracts_jpeg_data_url_from_fmp4_playlist() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", FMP4_PLAYLIST.as_bytes()),
            ),
            ("/init.mp4", ("video/mp4", FMP4_INIT)),
            ("/segment0.m4s", ("video/iso.segment", FMP4_SEGMENT)),
        ]),
        3,
    );
    let preview = HlsAdapter
        .preview(&format!("{base_url}/media.m3u8"), &direct_context())
        .unwrap();
    assert_eq!(server.join().unwrap(), 3);
    assert!(preview.unwrap().starts_with("data:image/jpeg;base64,/9j/"));
}

#[test]
fn preview_follows_nested_master_playlists() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/master.m3u8",
                ("application/vnd.apple.mpegurl", NESTED_ROOT.as_bytes()),
            ),
            (
                "/nested/master.m3u8",
                ("application/vnd.apple.mpegurl", NESTED_MASTER.as_bytes()),
            ),
            (
                "/nested/video.m3u8",
                ("application/vnd.apple.mpegurl", VIDEO_PLAYLIST.as_bytes()),
            ),
            ("/nested/video.ts", ("video/mp2t", VIDEO_SEGMENT)),
        ]),
        4,
    );
    let preview = HlsAdapter
        .preview(&format!("{base_url}/master.m3u8"), &direct_context())
        .unwrap();
    assert_eq!(server.join().unwrap(), 4);
    assert!(preview.unwrap().starts_with("data:image/jpeg;base64,/9j/"));
}

#[test]
fn download_retries_a_failed_segment_request() {
    if !ffmpeg_available() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let mut segment_attempts = 0;
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..length]);
            if path.contains("/media.m3u8") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    MEDIA_PLAYLIST.len(),
                    MEDIA_PLAYLIST
                )
                .unwrap();
            } else {
                segment_attempts += 1;
                let (status, body) = if segment_attempts == 1 {
                    ("503 Service Unavailable", b"retry".as_slice())
                } else {
                    ("200 OK", VIDEO_SEGMENT)
                };
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        }
        segment_attempts
    });
    let output_dir = output_dir();
    let result = HlsAdapter
        .download_to(
            &download_request(format!("http://{address}/media.m3u8"), output_dir.clone()),
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_eq!(server.join().unwrap(), 2);
    assert_eq!(result.downloaded_bytes, VIDEO_SEGMENT.len() as u64);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn empty_segments_are_retried_and_then_reported_as_an_error() {
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", MEDIA_PLAYLIST.as_bytes()),
            ),
            ("/segment.ts", ("video/mp2t", b"".as_slice())),
        ]),
        4,
    );
    let request = download_request(format!("{base_url}/media.m3u8"), output_dir());
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &AtomicBool::new(false),
        Arc::new(|_, _| {}),
    );
    assert_eq!(server.join().unwrap(), 4);
    assert!(
        matches!(result, Err(intclip_hls::HlsError::Network(message)) if message.contains("Segmen kosong."))
    );
}

#[test]
fn http_status_errors_are_normalized_without_returning_source_urls() {
    let (base_url, server) = serve_routes(HashMap::new(), 1);
    let request = download_request(format!("{base_url}/missing.m3u8"), output_dir());
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &AtomicBool::new(false),
        Arc::new(|_, _| {}),
    );
    assert_eq!(server.join().unwrap(), 1);
    assert_eq!(
        result,
        Err(intclip_hls::HlsError::Network(
            "HTTP request failed (status 404).".into()
        ))
    );
}

#[test]
fn invalid_proxy_configuration_fails_before_network_access() {
    let context = OperationContext {
        routing: RoutingConfig {
            route: NetworkRoute::Proxy,
            proxy_url: Some("http://".into()),
        },
        concurrency: 2,
    };
    let result = HlsAdapter.download_to(
        &download_request("http://127.0.0.1:1/media.m3u8".into(), output_dir()),
        &context,
        &AtomicBool::new(false),
        Arc::new(|_, _| {}),
    );
    assert_eq!(
        result,
        Err(intclip_hls::HlsError::Network(
            "Proxy URL tidak valid.".into()
        ))
    );
}

#[test]
fn segment_workers_respect_configured_concurrency() {
    if !ffmpeg_available() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let server_active = Arc::clone(&active);
    let server_peak = Arc::clone(&peak);
    let server = std::thread::spawn(move || {
        let playlist =
            "#EXTM3U\n#EXTINF:1,\n1.ts\n#EXTINF:1,\n2.ts\n#EXTINF:1,\n3.ts\n#EXT-X-ENDLIST\n";
        let mut workers = Vec::new();
        for _ in 0..4 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..length]);
            if path.contains("/media.m3u8") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    playlist.len(),
                    playlist
                )
                .unwrap();
            } else {
                let active = Arc::clone(&server_active);
                let peak = Arc::clone(&server_peak);
                workers.push(std::thread::spawn(move || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(150));
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        VIDEO_SEGMENT.len()
                    )
                    .unwrap();
                    stream.write_all(VIDEO_SEGMENT).unwrap();
                    active.fetch_sub(1, Ordering::SeqCst);
                }));
            }
        }
        for worker in workers {
            worker.join().unwrap();
        }
    });
    let output_dir = output_dir();
    let mut context = direct_context();
    context.concurrency = 2;
    let result = HlsAdapter
        .download_to(
            &download_request(format!("http://{address}/media.m3u8"), output_dir.clone()),
            &context,
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    server.join().unwrap();
    assert_eq!(peak.load(Ordering::SeqCst), 2);
    assert_eq!(result.downloaded_bytes, VIDEO_SEGMENT.len() as u64 * 3);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn cancellation_interrupts_an_idle_segment_request_promptly() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut playlist_stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 2048];
        let length = playlist_stream.read(&mut request).unwrap();
        assert!(String::from_utf8_lossy(&request[..length]).contains("/media.m3u8"));
        write!(
            playlist_stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            MEDIA_PLAYLIST.len(),
            MEDIA_PLAYLIST
        )
        .unwrap();

        let (mut segment_stream, _) = listener.accept().unwrap();
        let length = segment_stream.read(&mut request).unwrap();
        assert!(String::from_utf8_lossy(&request[..length]).contains("/segment.ts"));
        segment_stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\npartial",
            )
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(3));
    });
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancel_flag = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        cancel_flag.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let result = HlsAdapter.download_to(
        &download_request(format!("http://{address}/media.m3u8"), output_dir()),
        &direct_context(),
        &cancelled,
        Arc::new(|_, _| {}),
    );
    assert!(matches!(result, Err(intclip_hls::HlsError::Cancelled)));
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    drop(server);
}

#[test]
fn selected_variant_remuxes_its_default_audio_in_sync() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/master.m3u8",
                ("application/vnd.apple.mpegurl", MASTER_PLAYLIST.as_bytes()),
            ),
            (
                "/720.m3u8",
                ("application/vnd.apple.mpegurl", VIDEO_PLAYLIST.as_bytes()),
            ),
            (
                "/audio.m3u8",
                ("application/vnd.apple.mpegurl", AUDIO_PLAYLIST.as_bytes()),
            ),
            ("/video.ts", ("video/mp2t", VIDEO_SEGMENT)),
            ("/audio.ts", ("video/mp2t", AUDIO_SEGMENT)),
        ]),
        5,
    );
    let output_dir = output_dir();
    let request = download_request(format!("{base_url}/master.m3u8"), output_dir.clone());
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &AtomicBool::new(false),
        Arc::new(|_, _| {}),
    );
    let result = result.unwrap();
    assert_eq!(server.join().unwrap(), 5);
    assert_eq!(
        result.selected_quality_label.as_deref(),
        Some("720p · ~1.8 Mbps")
    );
    assert_eq!(
        result.downloaded_bytes,
        (VIDEO_SEGMENT.len() + AUDIO_SEGMENT.len()) as u64
    );
    assert_playable_mp4(&result.path, true);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn downloads_fmp4_init_and_fragment_and_remuxes_playable_mp4() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", FMP4_PLAYLIST.as_bytes()),
            ),
            ("/init.mp4", ("video/mp4", FMP4_INIT)),
            ("/segment0.m4s", ("video/iso.segment", FMP4_SEGMENT)),
        ]),
        3,
    );
    let output_dir = output_dir();
    let request = download_request(format!("{base_url}/media.m3u8"), output_dir.clone());
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &AtomicBool::new(false),
        Arc::new(|_, _| {}),
    );
    let result = result.unwrap();
    assert_eq!(server.join().unwrap(), 3);
    assert_eq!(
        result.downloaded_bytes,
        (FMP4_INIT.len() + FMP4_SEGMENT.len()) as u64
    );
    assert_playable_mp4(&result.path, false);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn downloads_fmp4_hls_with_inherited_query_token_and_playlist_origin_headers() {
    if !ffmpeg_available() {
        return;
    }
    let cdn_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let cdn_addr = cdn_listener.local_addr().unwrap();
    let cdn_base = format!("http://{cdn_addr}");
    cdn_listener.set_nonblocking(true).unwrap();

    let playlist_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let playlist_addr = playlist_listener.local_addr().unwrap();
    let playlist_origin = format!("http://{playlist_addr}");
    playlist_listener.set_nonblocking(true).unwrap();

    let master_body = format!(
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,RESOLUTION=1280x720\n/v/z1/data-video.json\n"
    );
    let media_body = format!(
        "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:2\n#EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"{cdn_base}/cdn/runtime.js\"\n#EXTINF:1,\n{cdn_base}/cdn/photo-1.jpg\n#EXT-X-ENDLIST\n"
    );

    let parse_req = |stream: &mut std::net::TcpStream| -> (String, HashMap<String, String>) {
        let mut buf = [0u8; 4096];
        let len = stream.read(&mut buf).unwrap_or(0);
        let raw = String::from_utf8_lossy(&buf[..len]);
        let mut lines = raw.lines();
        let req_line = lines.next().unwrap_or("");
        let target = req_line.split_whitespace().nth(1).unwrap_or("/").to_owned();
        let mut hdrs = HashMap::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                hdrs.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        (target, hdrs)
    };

    let write_resp = |stream: &mut std::net::TcpStream, status: &str, ct: &str, body: &[u8]| {
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(body).unwrap();
        let _ = stream.flush();
    };

    let playlist_server = std::thread::spawn(move || {
        let mut ok_count = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        // Expect: 1 master (200), 1 child without query (403), 1 child with inherited query (200)
        while ok_count < 2 && std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = playlist_listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let (target, hdrs) = parse_req(&mut stream);
            let has_hdrs = hdrs.get("referer").map(String::as_str) == Some("https://z4.idlixku.com/")
                && hdrs.get("origin").map(String::as_str) == Some("https://z4.idlixku.com")
                && hdrs.get("user-agent").map(String::as_str) == Some("Mozilla/5.0 IdlixTest/1.0");
            if !has_hdrs {
                write_resp(&mut stream, "403 Forbidden", "text/plain", b"missing headers");
                continue;
            }
            match target.as_str() {
                "/v/z1/config.json?t=signed123&pm=browser" => {
                    write_resp(
                        &mut stream,
                        "200 OK",
                        "application/vnd.apple.mpegurl",
                        master_body.as_bytes(),
                    );
                    ok_count += 1;
                }
                "/v/z1/data-video.json?t=signed123&pm=browser" => {
                    write_resp(
                        &mut stream,
                        "200 OK",
                        "application/vnd.apple.mpegurl",
                        media_body.as_bytes(),
                    );
                    ok_count += 1;
                }
                "/v/z1/data-video.json" => {
                    write_resp(&mut stream, "403 Forbidden", "text/plain", b"missing token");
                }
                _ => {
                    write_resp(&mut stream, "404 Not Found", "text/plain", b"not found");
                }
            }
        }
        ok_count
    });

    let cdn_server = std::thread::spawn(move || {
        let mut ok_count = 0usize;
        let mut rejected_count = 0usize;
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        // Expect 2 successful CDN fetches (init + segment) and 0 untokenized requests
        while ok_count < 2 && std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = cdn_listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let (target, hdrs) = parse_req(&mut stream);
            assert!(
                !hdrs.contains_key("cookie"),
                "cookie must never be leaked to CDN origin"
            );
            assert!(
                !hdrs.contains_key("authorization"),
                "authorization must never be leaked to CDN origin"
            );
            let has_hdrs = hdrs.get("referer").map(String::as_str) == Some("https://z4.idlixku.com/")
                && hdrs.get("origin").map(String::as_str) == Some("https://z4.idlixku.com")
                && hdrs.get("user-agent").map(String::as_str) == Some("Mozilla/5.0 IdlixTest/1.0");
            if !has_hdrs {
                rejected_count += 1;
                write_resp(&mut stream, "403 Forbidden", "text/plain", b"missing headers");
                continue;
            }
            match target.as_str() {
                "/cdn/runtime.js?t=signed123&pm=browser" => {
                    write_resp(&mut stream, "200 OK", "application/octet-stream", FMP4_INIT);
                    ok_count += 1;
                }
                "/cdn/photo-1.jpg?t=signed123&pm=browser" => {
                    write_resp(
                        &mut stream,
                        "200 OK",
                        "application/octet-stream",
                        FMP4_SEGMENT,
                    );
                    ok_count += 1;
                }
                "/cdn/runtime.js" | "/cdn/photo-1.jpg" => {
                    rejected_count += 1;
                    write_resp(&mut stream, "403 Forbidden", "text/plain", b"missing token");
                }
                _ => {
                    write_resp(&mut stream, "404 Not Found", "text/plain", b"not found");
                }
            }
        }
        (ok_count, rejected_count)
    });

    let mut origin_headers = HeaderMap::new();
    origin_headers.insert(REFERER, HeaderValue::from_static("https://z4.idlixku.com/"));
    origin_headers.insert(ORIGIN, HeaderValue::from_static("https://z4.idlixku.com"));
    origin_headers.insert(
        USER_AGENT,
        HeaderValue::from_static("Mozilla/5.0 IdlixTest/1.0"),
    );
    origin_headers.insert(COOKIE, HeaderValue::from_static("secret=1"));
    origin_headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
    let browser_headers = HashMap::from([(playlist_origin.clone(), origin_headers)]);

    let output_dir = output_dir();
    let request = download_request(
        format!("{playlist_origin}/v/z1/config.json?t=signed123&pm=browser"),
        output_dir.clone(),
    );
    let result = HlsAdapter
        .download_to_with_browser_headers(
            &request,
            &direct_context(),
            &AtomicBool::new(false),
            &browser_headers,
            Arc::new(|_, _, _| {}),
        )
        .unwrap();

    assert_eq!(playlist_server.join().unwrap(), 2);
    assert_eq!(cdn_server.join().unwrap(), (2, 0));
    assert_eq!(
        result.downloaded_bytes,
        (FMP4_INIT.len() + FMP4_SEGMENT.len()) as u64
    );
    assert_playable_mp4(&result.path, false);
    let _ = std::fs::remove_dir_all(output_dir);
}

#[test]
fn follows_nested_master_and_uses_its_default_audio_rendition() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/master.m3u8",
                ("application/vnd.apple.mpegurl", NESTED_ROOT.as_bytes()),
            ),
            (
                "/nested/master.m3u8",
                ("application/vnd.apple.mpegurl", NESTED_MASTER.as_bytes()),
            ),
            (
                "/nested/video.m3u8",
                ("application/vnd.apple.mpegurl", VIDEO_PLAYLIST.as_bytes()),
            ),
            (
                "/nested/audio.m3u8",
                ("application/vnd.apple.mpegurl", AUDIO_PLAYLIST.as_bytes()),
            ),
            ("/nested/video.ts", ("video/mp2t", VIDEO_SEGMENT)),
            ("/nested/audio.ts", ("video/mp2t", AUDIO_SEGMENT)),
        ]),
        6,
    );
    let output_dir = output_dir();
    let result = HlsAdapter
        .download_to(
            &download_request(format!("{base_url}/master.m3u8"), output_dir.clone()),
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_eq!(server.join().unwrap(), 6);
    assert_eq!(
        result.selected_quality_label.as_deref(),
        Some("720p · ~2.0 Mbps")
    );
    assert_eq!(
        result.downloaded_bytes,
        (VIDEO_SEGMENT.len() + AUDIO_SEGMENT.len()) as u64
    );
    assert_playable_mp4(&result.path, true);
    let _ = std::fs::remove_dir_all(output_dir);
}

fn find_files_named_recursive(dir: &std::path::Path, target_name: &str, max_depth: usize, out: &mut Vec<std::path::PathBuf>) {
    if max_depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let matches = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(target_name))
                .unwrap_or(false);
            if matches {
                out.push(path);
            }
        } else if path.is_dir() {
            find_files_named_recursive(&path, target_name, max_depth - 1, out);
        }
    }
}

fn push_choco_ffmpeg_candidates(root: &std::path::Path, exe_name: &str, candidates: &mut Vec<std::path::PathBuf>) {
    let lib_dir = root.join("lib");
    let Ok(entries) = std::fs::read_dir(&lib_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let is_ffmpeg_pkg = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase().starts_with("ffmpeg"))
            .unwrap_or(false);
        if is_ffmpeg_pkg {
            find_files_named_recursive(&path, exe_name, 5, candidates);
        }
    }
}

fn collect_ffmpeg_candidates() -> Vec<std::path::PathBuf> {
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let names: &[&str] = if cfg!(windows) {
        &["ffmpeg.exe", "ffmpeg"]
    } else {
        &["ffmpeg"]
    };
    let mut candidates = Vec::new();

    if let Some(env_path) = std::env::var_os("FFMPEG_PATH") {
        let p = std::path::PathBuf::from(env_path);
        if p.is_file() {
            candidates.push(p);
        }
    }

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    candidates.push(candidate);
                }
            }
        }
    }

    if cfg!(windows) {
        if let Some(choco_root) = std::env::var_os("ChocolateyInstall") {
            push_choco_ffmpeg_candidates(std::path::Path::new(&choco_root), exe_name, &mut candidates);
        }
        let path_snapshot = candidates.clone();
        for p in path_snapshot {
            if let Some(bin_dir) = p.parent() {
                if let Some(root) = bin_dir.parent() {
                    let dir_name = bin_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.to_ascii_lowercase())
                        .unwrap_or_default();
                    if dir_name == "bin" {
                        push_choco_ffmpeg_candidates(root, exe_name, &mut candidates);
                    } else if dir_name == "shims" {
                        let scoop_real = root.join("apps").join("ffmpeg").join("current").join("bin").join(exe_name);
                        if scoop_real.is_file() {
                            candidates.push(scoop_real);
                        }
                    }
                }
            }
        }
    }

    let mut unique = Vec::new();
    for c in candidates {
        let key = std::fs::canonicalize(&c).unwrap_or_else(|_| c.clone());
        if !unique.iter().any(|existing: &std::path::PathBuf| {
            std::fs::canonicalize(existing).unwrap_or_else(|_| existing.clone()) == key
        }) {
            unique.push(c);
        }
    }
    unique
}

fn clear_dir_files(dir: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn stage_managed_ffmpeg(managed_bin_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let managed_ffmpeg = managed_bin_dir.join(exe_name);
    std::fs::create_dir_all(managed_bin_dir).ok()?;

    for candidate in collect_ffmpeg_candidates() {
        clear_dir_files(managed_bin_dir);
        if std::fs::copy(&candidate, &managed_ffmpeg).is_err() {
            continue;
        }
        if cfg!(windows) {
            if let Some(parent) = candidate.parent() {
                if let Ok(entries) = std::fs::read_dir(parent) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        let is_dll = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.eq_ignore_ascii_case("dll"))
                            .unwrap_or(false);
                        if p.is_file() && is_dll {
                            if let Some(name) = p.file_name() {
                                let _ = std::fs::copy(&p, managed_bin_dir.join(name));
                            }
                        }
                    }
                }
            }
        }
        let works_standalone = std::process::Command::new(&managed_ffmpeg)
            .arg("-version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if works_standalone {
            return Some(managed_ffmpeg);
        }
    }

    clear_dir_files(managed_bin_dir);
    None
}

#[test]
fn remuxes_hls_with_explicit_managed_ffmpeg_path() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let managed_bin_dir = root.join("data").join("bin");
    let media_out_dir = root.join("downloads");
    let Some(managed_ffmpeg) = stage_managed_ffmpeg(&managed_bin_dir) else {
        eprintln!("skipping managed ffmpeg remux test: no standalone ffmpeg binary found");
        let _ = std::fs::remove_dir_all(root);
        return;
    };

    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/media.m3u8",
                ("application/vnd.apple.mpegurl", MEDIA_PLAYLIST.as_bytes()),
            ),
            ("/segment.ts", ("video/mp2t", VIDEO_SEGMENT)),
        ]),
        2,
    );
    let req = DownloadRequest {
        playlist_url: format!("{base_url}/media.m3u8"),
        output_dir: media_out_dir,
        file_name: "managed-ffmpeg.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: Some(managed_ffmpeg),
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let result = HlsAdapter
        .download_to(&req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_eq!(server.join().unwrap(), 2);
    assert_playable_mp4(&result.path, false);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cancellation_interrupts_a_throttled_download_promptly() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let playlist = "#EXTM3U\n#EXTINF:1,\nbig.ts\n#EXT-X-ENDLIST\n";
        let payload = vec![0x47u8; 64 * 1024];
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req = [0u8; 2048];
            let Ok(n) = stream.read(&mut req) else {
                continue;
            };
            let text = String::from_utf8_lossy(&req[..n]);
            if text.contains("/media.m3u8") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    playlist.len(),
                    playlist
                );
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(&payload);
                let _ = stream.flush();
            }
        }
    });
    let cancelled = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancelled);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        trigger.store(true, Ordering::Relaxed);
    });
    let mut request = download_request(format!("http://{address}/media.m3u8"), output_dir());
    request.speed_limit_kbps = 1;
    let started = std::time::Instant::now();
    let result = HlsAdapter.download_to(
        &request,
        &direct_context(),
        &cancelled,
        Arc::new(|_, _| {}),
    );
    assert!(matches!(result, Err(intclip_hls::HlsError::Cancelled)));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "throttled download took {:?} to cancel",
        started.elapsed()
    );
    drop(server);
}

#[test]
fn speed_limit_throttles_segment_download_duration() {
    if !ffmpeg_available() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let chunk_count = 3usize;
    let repeated_segment = VIDEO_SEGMENT.repeat(2);
    let total_bytes = repeated_segment.len() * chunk_count;
    // Wait until we serve a segment large enough to require meaningful pacing at 32 KiB/s.
    let speed_limit_kbps = ((total_bytes as f64 / 1024.0) / 1.5).max(1.0).ceil() as u64;
    let server = std::thread::spawn(move || {
        let mut playlist = String::from("#EXTM3U\n");
        for i in 0..chunk_count {
            playlist.push_str(&format!("#EXTINF:1,\n{i}.ts\n"));
        }
        playlist.push_str("#EXT-X-ENDLIST\n");
        for _ in 0..=chunk_count {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut req = [0u8; 2048];
            let Ok(n) = stream.read(&mut req) else {
                continue;
            };
            let text = String::from_utf8_lossy(&req[..n]);
            if text.contains("/media.m3u8") {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    playlist.len(),
                    playlist
                );
            } else {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    repeated_segment.len()
                );
                let _ = stream.write_all(&repeated_segment);
                let _ = stream.flush();
            }
        }
    });
    let dir = output_dir();
    let mut request = download_request(format!("http://{address}/media.m3u8"), dir.clone());
    request.speed_limit_kbps = speed_limit_kbps;
    let started = std::time::Instant::now();
    let result = HlsAdapter
        .download_to(
            &request,
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    let elapsed = started.elapsed();
    let _ = server.join();
    assert_eq!(result.downloaded_bytes, total_bytes as u64);
    assert!(
        elapsed >= std::time::Duration::from_millis(400),
        "expected throttling at {speed_limit_kbps} KiB/s for {total_bytes} bytes, finished in {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

fn assert_audio_only_output(path: &std::path::Path, expected_ext: &str) {
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some(expected_ext));
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let kinds: Vec<_> = String::from_utf8_lossy(&probe.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    assert!(
        kinds.iter().any(|k| k == "audio"),
        "expected audio stream in {}, got {kinds:?}",
        path.display()
    );
    assert!(
        !kinds.iter().any(|k| k == "video"),
        "expected audio-only output in {}, got {kinds:?}",
        path.display()
    );
}

#[test]
fn exports_audio_only_m4a_skipping_video_segments() {
    if !ffmpeg_available() {
        return;
    }
    // Only serve master, audio playlist, and audio segment — confirms video is never fetched.
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/master.m3u8",
                ("application/vnd.apple.mpegurl", MASTER_PLAYLIST.as_bytes()),
            ),
            (
                "/audio.m3u8",
                ("application/vnd.apple.mpegurl", AUDIO_PLAYLIST.as_bytes()),
            ),
            ("/audio.ts", ("video/mp2t", AUDIO_SEGMENT)),
        ]),
        3,
    );
    let dir = output_dir();
    let req = DownloadRequest {
        playlist_url: format!("{base_url}/master.m3u8"),
        output_dir: dir.clone(),
        file_name: "track.m4a".into(),
        selected_quality_id: Some("audio-m4a".into()),
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let result = HlsAdapter
        .download_to(&req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_eq!(server.join().unwrap(), 3);
    assert_eq!(result.selected_quality_label.as_deref(), Some("Audio only (M4A)"));
    assert_eq!(result.downloaded_bytes, AUDIO_SEGMENT.len() as u64);
    assert_audio_only_output(&result.path, "m4a");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn exports_audio_only_mp3_via_ffmpeg_transcode() {
    if !ffmpeg_available() {
        return;
    }
    let (base_url, server) = serve_routes(
        HashMap::from([
            (
                "/master.m3u8",
                ("application/vnd.apple.mpegurl", MASTER_PLAYLIST.as_bytes()),
            ),
            (
                "/audio.m3u8",
                ("application/vnd.apple.mpegurl", AUDIO_PLAYLIST.as_bytes()),
            ),
            ("/audio.ts", ("video/mp2t", AUDIO_SEGMENT)),
        ]),
        3,
    );
    let dir = output_dir();
    let req = DownloadRequest {
        playlist_url: format!("{base_url}/master.m3u8"),
        output_dir: dir.clone(),
        file_name: "track.mp3".into(),
        selected_quality_id: Some("audio-mp3".into()),
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let result = HlsAdapter
        .download_to(&req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_eq!(server.join().unwrap(), 3);
    assert_eq!(result.selected_quality_label.as_deref(), Some("Audio only (MP3)"));
    assert_eq!(result.downloaded_bytes, AUDIO_SEGMENT.len() as u64);
    assert_audio_only_output(&result.path, "mp3");
    let _ = std::fs::remove_dir_all(dir);
}

fn serve_counting_routes(
    routes: HashMap<String, (&'static str, Vec<u8>)>,
) -> (
    String,
    Arc<Mutex<HashMap<String, usize>>>,
    Arc<AtomicBool>,
    JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let hits = Arc::new(Mutex::new(HashMap::new()));
    let hits_srv = Arc::clone(&hits);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let server = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            };
            stream.set_nonblocking(false).unwrap();
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = [0u8; 2048];
            let Ok(length) = stream.read(&mut request) else {
                continue;
            };
            let line = String::from_utf8_lossy(&request[..length]);
            let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
            *hits_srv.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
            let (status, content_type, body) = routes
                .get(&path)
                .map(|(kind, body)| ("200 OK", *kind, body.as_slice()))
                .unwrap_or(("404 Not Found", "text/plain", b"not found".as_slice()));
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });
    (format!("http://{address}"), hits, stop, server)
}

#[test]
fn pause_mid_download_and_resume_skips_completed_segments_and_remuxes_mp4() {
    if !ffmpeg_available() {
        return;
    }
    let playlist = "#EXTM3U\n#EXTINF:1,\n0.ts\n#EXTINF:1,\n1.ts\n#EXTINF:1,\n2.ts\n#EXTINF:1,\n3.ts\n#EXT-X-ENDLIST\n";
    let (base_url, hits, stop, server) = serve_counting_routes(HashMap::from([
        (
            "/media.m3u8".into(),
            ("application/vnd.apple.mpegurl", playlist.as_bytes().to_vec()),
        ),
        ("/0.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/1.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/2.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/3.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
    ]));

    let root = output_dir();
    let out_dir = root.join("downloads");
    let partial_dir = root.join("data").join(".partial").join("job-pause-1");
    let playlist_url = format!("{base_url}/media.m3u8");
    let req = DownloadRequest {
        playlist_url: playlist_url.clone(),
        output_dir: out_dir,
        file_name: "resumed.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: Some(partial_dir.clone()),
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let mut ctx = direct_context();
    ctx.concurrency = 1;

    // First run: pause right after 2 completed segments.
    let cancelled = AtomicBool::new(false);
    let paused = Arc::new(AtomicBool::new(false));
    let paused_trigger = Arc::clone(&paused);
    let res1 = HlsAdapter.download_to_resumable(
        &req,
        &ctx,
        &cancelled,
        &paused,
        &HashMap::new(),
        Arc::new(move |done, _total, _bytes| {
            if done >= 2 {
                paused_trigger.store(true, Ordering::Relaxed);
            }
        }),
    );
    assert_eq!(res1, Err(intclip_hls::HlsError::Paused));

    let cp_path = partial_dir.join("checkpoint.json");
    assert!(cp_path.is_file(), "expected checkpoint.json to persist on pause");
    let cp_raw = std::fs::read_to_string(&cp_path).unwrap();
    assert!(!cp_raw.contains(&playlist_url), "checkpoint must not store playlist URL");
    assert!(!cp_raw.contains("127.0.0.1"), "checkpoint must not store host/URL");
    let cp: serde_json::Value = serde_json::from_str(&cp_raw).unwrap();
    assert_eq!(cp["totalSegments"], 4);
    assert_eq!(cp["completedIndices"].as_array().unwrap().len(), 2);

    // Second run: resume from the same partial directory.
    let seen_initial = Arc::new(Mutex::new(None::<(u64, u64)>));
    let seen_initial_cb = Arc::clone(&seen_initial);
    let res2 = HlsAdapter
        .download_to_resumable(
            &req,
            &ctx,
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &HashMap::new(),
            Arc::new(move |done, total, _bytes| {
                let mut slot = seen_initial_cb.lock().unwrap();
                if slot.is_none() {
                    *slot = Some((done, total));
                }
            }),
        )
        .unwrap();

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();

    // Restored progress must start from 2/4 immediately.
    assert_eq!(*seen_initial.lock().unwrap(), Some((2, 4)));

    // Each segment must have been fetched exactly once across both runs.
    let h = hits.lock().unwrap();
    for seg in ["/0.ts", "/1.ts", "/2.ts", "/3.ts"] {
        assert_eq!(
            h.get(seg).copied().unwrap_or(0),
            1,
            "expected {seg} to be fetched exactly once, hits={:?}",
            *h
        );
    }

    assert_eq!(res2.downloaded_bytes, VIDEO_SEGMENT.len() as u64 * 4);
    assert_playable_mp4(&res2.path, false);
    assert!(
        !partial_dir.exists(),
        "partial directory should be cleaned up on completion"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn resume_redownloads_truncated_or_missing_segment_file() {
    if !ffmpeg_available() {
        return;
    }
    let playlist = "#EXTM3U\n#EXTINF:1,\n0.ts\n#EXTINF:1,\n1.ts\n#EXTINF:1,\n2.ts\n#EXTINF:1,\n3.ts\n#EXT-X-ENDLIST\n";
    let (base_url, hits, stop, server) = serve_counting_routes(HashMap::from([
        (
            "/media.m3u8".into(),
            ("application/vnd.apple.mpegurl", playlist.as_bytes().to_vec()),
        ),
        ("/0.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/1.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/2.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
        ("/3.ts".into(), ("video/mp2t", VIDEO_SEGMENT.to_vec())),
    ]));

    let root = output_dir();
    let out_dir = root.join("downloads");
    let partial_dir = root.join("data").join(".partial").join("job-corrupt-1");
    let req = DownloadRequest {
        playlist_url: format!("{base_url}/media.m3u8"),
        output_dir: out_dir,
        file_name: "repaired.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: Some(partial_dir.clone()),
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let mut ctx = direct_context();
    ctx.concurrency = 1;

    let paused = Arc::new(AtomicBool::new(false));
    let paused_trigger = Arc::clone(&paused);
    let res1 = HlsAdapter.download_to_resumable(
        &req,
        &ctx,
        &AtomicBool::new(false),
        &paused,
        &HashMap::new(),
        Arc::new(move |done, _total, _bytes| {
            if done >= 2 {
                paused_trigger.store(true, Ordering::Relaxed);
            }
        }),
    );
    assert_eq!(res1, Err(intclip_hls::HlsError::Paused));

    // Truncate segment 0 and remove segment 1 before resuming.
    std::fs::write(partial_dir.join("video-00000000.segment"), b"trunc").unwrap();
    std::fs::remove_file(partial_dir.join("video-00000001.segment")).unwrap();

    let res2 = HlsAdapter
        .download_to_resumable(
            &req,
            &ctx,
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &HashMap::new(),
            Arc::new(|_, _, _| {}),
        )
        .unwrap();

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();

    let h = hits.lock().unwrap();
    assert_eq!(h.get("/0.ts").copied().unwrap_or(0), 2, "truncated segment must re-download");
    assert_eq!(h.get("/1.ts").copied().unwrap_or(0), 2, "missing segment must re-download");
    assert_eq!(h.get("/2.ts").copied().unwrap_or(0), 1);
    assert_eq!(h.get("/3.ts").copied().unwrap_or(0), 1);

    assert_playable_mp4(&res2.path, false);
    assert!(!partial_dir.exists());
    let _ = std::fs::remove_dir_all(root);
}

fn generate_4s_hls_routes(dir: &std::path::Path) -> HashMap<String, (&'static str, Vec<u8>)> {
    std::fs::create_dir_all(dir).unwrap();
    let playlist_path = dir.join("media.m3u8");
    let seg_pattern = dir.join("seg%d.ts");
    let status = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=4:size=320x240:rate=25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-keyint_min",
            "25",
            "-sc_threshold",
            "0",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-b:a",
            "96k",
            "-f",
            "hls",
            "-hls_time",
            "1",
            "-hls_list_size",
            "0",
            "-hls_segment_filename",
        ])
        .arg(&seg_pattern)
        .arg(&playlist_path)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg failed generating 4s HLS clip fixture");

    let mut routes = HashMap::new();
    let m3u8_bytes = std::fs::read(&playlist_path).unwrap();
    routes.insert(
        "/media.m3u8".into(),
        ("application/vnd.apple.mpegurl", m3u8_bytes),
    );
    for i in 0..4 {
        let seg_file = dir.join(format!("seg{i}.ts"));
        let bytes = std::fs::read(&seg_file).unwrap();
        routes.insert(format!("/seg{i}.ts"), ("video/mp2t", bytes));
    }
    routes
}

fn probe_duration_seconds(path: &std::path::Path) -> f64 {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "csv=p=0",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ffprobe failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<f64>()
        .unwrap()
}

#[test]
fn clip_trim_fetches_only_overlapping_segments_and_matches_duration() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let routes = generate_4s_hls_routes(&root.join("fixture"));
    let (base_url, hits, stop, server) = serve_counting_routes(routes);

    // 1. Fast stream-copy cut [1.0, 3.0] -> only seg1.ts & seg2.ts requested, duration ~2.0s.
    let fast_out = root.join("fast");
    let fast_req = DownloadRequest {
        playlist_url: format!("{base_url}/media.m3u8"),
        output_dir: fast_out,
        file_name: "clip-fast.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: Some(1.0),
        clip_end_seconds: Some(3.0),
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let fast_res = HlsAdapter
        .download_to(
            &fast_req,
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_playable_mp4(&fast_res.path, true);
    let fast_dur = probe_duration_seconds(&fast_res.path);
    assert!(
        (fast_dur - 2.0).abs() < 0.35,
        "expected fast clip ~2.0s, got {fast_dur:.3}s"
    );
    {
        let h = hits.lock().unwrap();
        assert_eq!(h.get("/seg0.ts").copied().unwrap_or(0), 0, "seg0 must be pruned");
        assert_eq!(h.get("/seg3.ts").copied().unwrap_or(0), 0, "seg3 must be pruned");
        assert_eq!(h.get("/seg1.ts").copied().unwrap_or(0), 1);
        assert_eq!(h.get("/seg2.ts").copied().unwrap_or(0), 1);
    }

    // 2. Accurate re-encode cut [1.2, 2.7] -> only seg1.ts & seg2.ts requested again, duration ~1.5s.
    let acc_out = root.join("accurate");
    let acc_req = DownloadRequest {
        playlist_url: format!("{base_url}/media.m3u8"),
        output_dir: acc_out,
        file_name: "clip-accurate.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: Some(1.2),
        clip_end_seconds: Some(2.7),
        clip_accurate: true,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let acc_res = HlsAdapter
        .download_to(
            &acc_req,
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_playable_mp4(&acc_res.path, true);
    let acc_dur = probe_duration_seconds(&acc_res.path);
    assert!(
        (acc_dur - 1.5).abs() < 0.25,
        "expected accurate clip ~1.5s, got {acc_dur:.3}s"
    );
    {
        let h = hits.lock().unwrap();
        assert_eq!(h.get("/seg0.ts").copied().unwrap_or(0), 0, "seg0 must stay pruned");
        assert_eq!(h.get("/seg3.ts").copied().unwrap_or(0), 0, "seg3 must stay pruned");
        assert_eq!(h.get("/seg1.ts").copied().unwrap_or(0), 2);
        assert_eq!(h.get("/seg2.ts").copied().unwrap_or(0), 2);
    }

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn clip_trim_audio_only_m4a_and_mp3_produces_trimmed_audio() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let routes = generate_4s_hls_routes(&root.join("fixture-audio"));
    let (base_url, hits, stop, server) = serve_counting_routes(routes);

    for (quality_id, ext, file_name) in [
        ("audio-m4a", "m4a", "clip.m4a"),
        ("audio-mp3", "mp3", "clip.mp3"),
    ] {
        let req = DownloadRequest {
            playlist_url: format!("{base_url}/media.m3u8"),
            output_dir: root.join(ext),
            file_name: file_name.into(),
            selected_quality_id: Some(quality_id.into()),
            ffmpeg_path: None,
            speed_limit_kbps: 0,
            partial_dir: None,
            clip_start_seconds: Some(1.0),
            clip_end_seconds: Some(3.0),
            clip_accurate: false,
            subtitle_mode: SubtitleMode::None,
            subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
        };
        let res = HlsAdapter
            .download_to(
                &req,
                &direct_context(),
                &AtomicBool::new(false),
                Arc::new(|_, _| {}),
            )
            .unwrap();
        assert_audio_only_output(&res.path, ext);
        let dur = probe_duration_seconds(&res.path);
        assert!(
            (dur - 2.0).abs() < 0.35,
            "expected trimmed {ext} ~2.0s, got {dur:.3}s"
        );
    }

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();

    let h = hits.lock().unwrap();
    assert_eq!(h.get("/seg0.ts").copied().unwrap_or(0), 0);
    assert_eq!(h.get("/seg3.ts").copied().unwrap_or(0), 0);
    assert_eq!(h.get("/seg1.ts").copied().unwrap_or(0), 2);
    assert_eq!(h.get("/seg2.ts").copied().unwrap_or(0), 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn downloads_bmp_disguised_hls_segments_and_remuxes_playable_mp4() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let mut routes = generate_4s_hls_routes(&root.join("fixture-bmp"));
    // Minimal 54-byte BMP header (1x1 24-bit) — triggers FFmpeg's
    // "Could not find tag for codec bmp in stream #0" if not stripped.
    let mut bmp_header = vec![0u8; 54];
    bmp_header[0..2].copy_from_slice(b"BM");
    bmp_header[2..6].copy_from_slice(&58u32.to_le_bytes());
    bmp_header[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp_header[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp_header[18..22].copy_from_slice(&1i32.to_le_bytes());
    bmp_header[22..26].copy_from_slice(&1i32.to_le_bytes());
    bmp_header[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp_header[28..30].copy_from_slice(&24u16.to_le_bytes());
    for i in 0..4 {
        let key = format!("/seg{i}.ts");
        let (_, ts_bytes) = routes.remove(&key).unwrap();
        let mut disguised = bmp_header.clone();
        disguised.extend_from_slice(&ts_bytes);
        routes.insert(key, ("image/bmp", disguised));
    }
    let (base_url, _hits, stop, server) = serve_counting_routes(routes);
    let playlist_url = format!("{base_url}/media.m3u8");

    let req = DownloadRequest {
        playlist_url: playlist_url.clone(),
        output_dir: root.join("out"),
        file_name: "bmp-disguised.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let result = HlsAdapter
        .download_to(
            &req,
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_playable_mp4(&result.path, true);

    let preview = HlsAdapter
        .preview_with_ffmpeg(&playlist_url, &direct_context(), None)
        .unwrap()
        .expect("expected preview data URL");
    assert!(
        preview.starts_with("data:image/jpeg;base64,"),
        "unexpected preview prefix"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn download_reports_merging_and_remuxing_phases() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let routes = generate_4s_hls_routes(&root.join("fixture-phases"));
    let (base_url, _hits, stop, server) = serve_counting_routes(routes);

    let req = DownloadRequest {
        playlist_url: format!("{base_url}/media.m3u8"),
        output_dir: root.join("out"),
        file_name: "phases.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let events = Arc::new(Mutex::new(Vec::<(intclip_hls::HlsPhase, u8)>::new()));
    let events_cb = Arc::clone(&events);
    let res = HlsAdapter
        .download_to_resumable_with_phase(
            &req,
            &direct_context(),
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &HashMap::new(),
            Arc::new(|_, _, _| {}),
            Arc::new(move |phase, pct| {
                events_cb.lock().unwrap().push((phase, pct));
            }),
        )
        .unwrap();
    assert_playable_mp4(&res.path, true);

    let recorded = events.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .any(|(phase, pct)| *phase == intclip_hls::HlsPhase::Merging && (90..=95).contains(pct)),
        "expected Merging phase in 90..=95, got {recorded:?}"
    );
    assert!(
        recorded
            .iter()
            .any(|(phase, pct)| *phase == intclip_hls::HlsPhase::Remuxing && (95..=99).contains(pct)),
        "expected Remuxing phase in 95..=99, got {recorded:?}"
    );

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn subtitles_hls_sidecar_vtt_srt_and_embed_mp4_plus_audio_skip() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let mut routes = generate_4s_hls_routes(&root.join("fixture-subs"));
    let master_m3u8 = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,LANGUAGE=\"en\",URI=\"sub-en.m3u8\"
#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Indonesian\",DEFAULT=NO,AUTOSELECT=YES,LANGUAGE=\"id\",URI=\"sub-id.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=320x240,SUBTITLES=\"subs\"
media.m3u8
";
    let sub_en_m3u8 = "#EXTM3U\n#EXTINF:2,\nen-0.vtt\n#EXTINF:2,\nen-1.vtt\n#EXT-X-ENDLIST\n";
    let sub_id_m3u8 = "#EXTM3U\n#EXTINF:2,\nid-0.vtt\n#EXT-X-ENDLIST\n";
    let en_0 = "WEBVTT\n\n00:00:00.000 --> 00:00:01.500\nHello\n\n00:00:01.500 --> 00:00:02.500\nShared line\n";
    let en_1 = "WEBVTT\n\n00:00:01.500 --> 00:00:02.500\nShared line\n\n00:00:02.500 --> 00:00:04.000\nGoodbye\n";
    let id_0 = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nHalo\n";

    routes.insert("/master.m3u8".into(), ("application/vnd.apple.mpegurl", master_m3u8.as_bytes().to_vec()));
    routes.insert("/sub-en.m3u8".into(), ("application/vnd.apple.mpegurl", sub_en_m3u8.as_bytes().to_vec()));
    routes.insert("/sub-id.m3u8".into(), ("application/vnd.apple.mpegurl", sub_id_m3u8.as_bytes().to_vec()));
    routes.insert("/en-0.vtt".into(), ("text/vtt", en_0.as_bytes().to_vec()));
    routes.insert("/en-1.vtt".into(), ("text/vtt", en_1.as_bytes().to_vec()));
    routes.insert("/id-0.vtt".into(), ("text/vtt", id_0.as_bytes().to_vec()));

    let (base_url, hits, stop, server) = serve_counting_routes(routes);
    let master_url = format!("{base_url}/master.m3u8");

    // 1. Fail-closed proxy mode rejects before any subtitle/media network access.
    let bad_proxy_ctx = OperationContext {
        routing: RoutingConfig {
            route: NetworkRoute::Proxy,
            proxy_url: None,
        },
        concurrency: 2,
    };
    let proxy_req = DownloadRequest {
        playlist_url: master_url.clone(),
        output_dir: root.join("proxy-fail"),
        file_name: "fail.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::SidecarVtt,
        subtitle_languages: vec!["en".into()],
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    assert!(HlsAdapter
        .download_to(&proxy_req, &bad_proxy_ctx, &AtomicBool::new(false), Arc::new(|_, _| {}))
        .is_err());
    assert_eq!(hits.lock().unwrap().len(), 0);

    // 2. Sidecar VTT (en + id) with header and cue deduplication.
    let vtt_dir = root.join("vtt");
    let vtt_req = DownloadRequest {
        playlist_url: master_url.clone(),
        output_dir: vtt_dir.clone(),
        file_name: "video-vtt.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::SidecarVtt,
        subtitle_languages: vec!["en".into(), "id".into()],
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let vtt_res = HlsAdapter
        .download_to(&vtt_req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_playable_mp4(&vtt_res.path, true);
    assert_eq!(vtt_res.subtitle_files.len(), 2);
    let en_vtt_content = std::fs::read_to_string(vtt_dir.join("video-vtt.en.vtt")).unwrap();
    assert_eq!(en_vtt_content.matches("WEBVTT").count(), 1);
    assert_eq!(en_vtt_content.matches("Shared line").count(), 1);
    let id_vtt_content = std::fs::read_to_string(vtt_dir.join("video-vtt.id.vtt")).unwrap();
    assert!(id_vtt_content.contains("Halo"));

    // 3. Sidecar SRT (en) via FFmpeg conversion.
    let srt_dir = root.join("srt");
    let srt_req = DownloadRequest {
        playlist_url: master_url.clone(),
        output_dir: srt_dir.clone(),
        file_name: "video-srt.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::SidecarSrt,
        subtitle_languages: vec!["en".into()],
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let srt_res = HlsAdapter
        .download_to(&srt_req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_eq!(srt_res.subtitle_files.len(), 1);
    let en_srt_content = std::fs::read_to_string(srt_dir.join("video-srt.en.srt")).unwrap();
    assert!(en_srt_content.contains("00:00:00,000 --> 00:00:01,500"), "unexpected srt: {en_srt_content}");
    assert!(en_srt_content.contains("Goodbye"));

    // 4. Embed into MP4 (mov_text) with eng/ind language tags verified via ffprobe.
    let embed_dir = root.join("embed");
    let embed_req = DownloadRequest {
        playlist_url: master_url.clone(),
        output_dir: embed_dir.clone(),
        file_name: "video-embed.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::EmbedMp4,
        subtitle_languages: vec!["en".into(), "id".into()],
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let embed_res = HlsAdapter
        .download_to(&embed_req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_playable_mp4(&embed_res.path, true);
    assert!(embed_res.subtitle_files.is_empty());
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "s",
            "-show_entries",
            "stream=codec_name:stream_tags=language",
            "-of",
            "csv=p=0",
        ])
        .arg(&embed_res.path)
        .output()
        .unwrap();
    assert!(probe.status.success());
    let sub_probe = String::from_utf8_lossy(&probe.stdout);
    assert!(sub_probe.contains("mov_text"), "expected mov_text track, got: {sub_probe}");
    assert!(sub_probe.contains("eng"), "expected eng language tag, got: {sub_probe}");
    assert!(sub_probe.contains("ind"), "expected ind language tag, got: {sub_probe}");

    // 5. Audio-only (m4a) skips subtitle requests and emits no sidecar files.
    let before_sub_hits = {
        let h = hits.lock().unwrap();
        h.get("/sub-en.m3u8").copied().unwrap_or(0)
            + h.get("/sub-id.m3u8").copied().unwrap_or(0)
    };
    let audio_dir = root.join("audio-skip");
    let audio_req = DownloadRequest {
        playlist_url: master_url,
        output_dir: audio_dir.clone(),
        file_name: "track.m4a".into(),
        selected_quality_id: Some("audio-m4a".into()),
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::SidecarVtt,
        subtitle_languages: vec!["en".into(), "id".into()],
        audio_track_ids: Vec::new(),
        metadata_title: None,
        cover_art_path: None,
    };
    let audio_res = HlsAdapter
        .download_to(&audio_req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_audio_only_output(&audio_res.path, "m4a");
    assert!(audio_res.subtitle_files.is_empty());
    let after_sub_hits = {
        let h = hits.lock().unwrap();
        h.get("/sub-en.m3u8").copied().unwrap_or(0)
            + h.get("/sub-id.m3u8").copied().unwrap_or(0)
    };
    assert_eq!(after_sub_hits, before_sub_hits, "audio-only export must skip subtitle requests");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn download_recovers_from_http_429_with_retry_after_and_adaptive_limit() {
    if !ffmpeg_available() {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let mut segment_attempts = 0usize;
        // 1 playlist + 4 rate-limited (429) attempts + 1 successful 200 OK = 6 requests.
        for _ in 0..6 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..length]);
            if path.contains("/media.m3u8") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    MEDIA_PLAYLIST.len(),
                    MEDIA_PLAYLIST
                )
                .unwrap();
            } else {
                segment_attempts += 1;
                if segment_attempts <= 4 {
                    let body = b"rate limited";
                    write!(
                        stream,
                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        VIDEO_SEGMENT.len()
                    )
                    .unwrap();
                    stream.write_all(VIDEO_SEGMENT).unwrap();
                }
            }
        }
        segment_attempts
    });

    let out_dir = output_dir();
    let limiter = Arc::new(intclip_hls::HostRateController::new(8));
    let mut ctx = direct_context();
    ctx.concurrency = 4;
    let result = HlsAdapter
        .download_to_resumable_with_phase_and_limiter(
            &download_request(format!("http://{address}/media.m3u8"), out_dir.clone()),
            &ctx,
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &HashMap::new(),
            Some(Arc::clone(&limiter)),
            Arc::new(|_, _, _| {}),
            Arc::new(|_, _| {}),
        )
        .unwrap();

    assert_eq!(server.join().unwrap(), 5);
    assert_eq!(result.downloaded_bytes, VIDEO_SEGMENT.len() as u64);
    assert!(
        limiter.effective_limit() < 8,
        "AIMD limiter must back down concurrency after 429 (got {})",
        limiter.effective_limit()
    );
    let _ = std::fs::remove_dir_all(out_dir);
}

#[test]
fn download_recovers_from_http_401_with_rate_limit_auth_reason_and_surfaces_non_rate_limit_reason() {
    if !ffmpeg_available() {
        return;
    }
    // Part 1: 401 with X-Auth-Reason: rate_limited + Retry-After: 0 triggers adaptive backoff and recovers.
    let listener1 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let server1 = std::thread::spawn(move || {
        let mut segment_attempts = 0usize;
        for _ in 0..3 {
            let (mut stream, _) = listener1.accept().unwrap();
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..length]);
            if path.contains("/media.m3u8") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    MEDIA_PLAYLIST.len(),
                    MEDIA_PLAYLIST
                )
                .unwrap();
            } else {
                segment_attempts += 1;
                if segment_attempts == 1 {
                    let body = b"rate limited";
                    write!(
                        stream,
                        "HTTP/1.1 401 Unauthorized\r\nX-Auth-Reason: rate_limited\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    )
                    .unwrap();
                    stream.write_all(body).unwrap();
                } else {
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        VIDEO_SEGMENT.len()
                    )
                    .unwrap();
                    stream.write_all(VIDEO_SEGMENT).unwrap();
                }
            }
        }
        segment_attempts
    });

    let out_dir1 = output_dir();
    let result1 = HlsAdapter
        .download_to(
            &download_request(format!("http://{addr1}/media.m3u8"), out_dir1.clone()),
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap();
    assert_eq!(server1.join().unwrap(), 2);
    assert_eq!(result1.downloaded_bytes, VIDEO_SEGMENT.len() as u64);
    assert_playable_mp4(&result1.path, false);
    let _ = std::fs::remove_dir_all(out_dir1);

    // Part 2: Non-rate-limit 401 surfaces X-Auth-Reason without leaking source URL.
    let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let base_url2 = format!("http://{addr2}");
    let server2 = std::thread::spawn(move || {
        // 1 playlist + 3 standard segment attempts
        for _ in 0..4 {
            let (mut stream, _) = listener2.accept().unwrap();
            let mut request = [0u8; 2048];
            let length = stream.read(&mut request).unwrap();
            let path = String::from_utf8_lossy(&request[..length]);
            if path.contains("/media.m3u8") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    MEDIA_PLAYLIST.len(),
                    MEDIA_PLAYLIST
                )
                .unwrap();
            } else {
                let body = b"quota exceeded";
                write!(
                    stream,
                    "HTTP/1.1 401 Unauthorized\r\nX-Auth-Reason: token_quota_exceeded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        }
    });

    let out_dir2 = output_dir();
    let err2 = HlsAdapter
        .download_to(
            &download_request(format!("{base_url2}/media.m3u8"), out_dir2.clone()),
            &direct_context(),
            &AtomicBool::new(false),
            Arc::new(|_, _| {}),
        )
        .unwrap_err();
    server2.join().unwrap();
    let _ = std::fs::remove_dir_all(out_dir2);
    match err2 {
        intclip_hls::HlsError::Network(msg) => {
            assert!(
                msg.contains("status 401, reason: token_quota_exceeded"),
                "unexpected error message: {msg}"
            );
            assert!(
                !msg.contains(&base_url2),
                "error message leaked source URL: {msg}"
            );
        }
        other => panic!("expected Network error, got {other:?}"),
    }
}

#[test]
fn shared_host_rate_controller_caps_concurrent_hls_jobs() {
    if !ffmpeg_available() {
        return;
    }
    let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
        #EXTINF:1.0,\nseg0.ts\n\
        #EXTINF:1.0,\nseg1.ts\n\
        #EXTINF:1.0,\nseg2.ts\n\
        #EXTINF:1.0,\nseg3.ts\n\
        #EXT-X-ENDLIST\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let active_srv = Arc::clone(&active);
    let peak_srv = Arc::clone(&peak);
    let playlist_bytes = playlist.as_bytes().to_vec();

    let server = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let active_c = Arc::clone(&active_srv);
                    let peak_c = Arc::clone(&peak_srv);
                    let pl = playlist_bytes.clone();
                    workers.push(std::thread::spawn(move || {
                        let mut buf = [0u8; 2048];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        if req.contains("/media.m3u8") {
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                pl.len()
                            );
                            let _ = stream.write_all(&pl);
                        } else {
                            let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
                            peak_c.fetch_max(cur, Ordering::SeqCst);
                            std::thread::sleep(Duration::from_millis(80));
                            active_c.fetch_sub(1, Ordering::SeqCst);
                            let _ = write!(
                                stream,
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                VIDEO_SEGMENT.len()
                            );
                            let _ = stream.write_all(VIDEO_SEGMENT);
                        }
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    // Two concurrent jobs each requesting 4 workers share a single host cap of 3.
    let shared_limiter = Arc::new(intclip_hls::HostRateController::new(3));
    let dir1 = output_dir();
    let dir2 = output_dir();
    let url = format!("http://{address}/media.m3u8");

    let run_job = |out: std::path::PathBuf, name: &str, lim: Arc<intclip_hls::HostRateController>, u: String| {
        let mut req = download_request(u, out);
        req.file_name = name.into();
        let mut ctx = direct_context();
        ctx.concurrency = 4;
        std::thread::spawn(move || {
            HlsAdapter
                .download_to_resumable_with_phase_and_limiter(
                    &req,
                    &ctx,
                    &AtomicBool::new(false),
                    &AtomicBool::new(false),
                    &HashMap::new(),
                    Some(lim),
                    Arc::new(|_, _, _| {}),
                    Arc::new(|_, _| {}),
                )
                .unwrap()
        })
    };

    let h1 = run_job(dir1.clone(), "job1.mp4", Arc::clone(&shared_limiter), url.clone());
    let h2 = run_job(dir2.clone(), "job2.mp4", Arc::clone(&shared_limiter), url);
    h1.join().unwrap();
    h2.join().unwrap();

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let observed_peak = peak.load(Ordering::SeqCst);
    assert!(
        observed_peak <= 3,
        "shared host limiter must cap combined in-flight requests to 3 (observed {observed_peak})"
    );
    let _ = std::fs::remove_dir_all(dir1);
    let _ = std::fs::remove_dir_all(dir2);
}

#[test]
fn failed_download_preserves_checkpoint_and_retry_resumes_from_failed_segment() {
    if !ffmpeg_available() {
        return;
    }
    let playlist = "#EXTM3U\n#EXT-X-TARGETDURATION:1\n\
        #EXTINF:1.0,\nseg0.ts\n\
        #EXTINF:1.0,\nseg1.ts\n\
        #EXTINF:1.0,\nseg2.ts\n\
        #EXT-X-ENDLIST\n";
    let fail_seg1 = Arc::new(AtomicBool::new(true));
    let fail_seg1_srv = Arc::clone(&fail_seg1);
    let hits: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
    let hits_srv = Arc::clone(&hits);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_srv = Arc::clone(&stop);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let playlist_bytes = playlist.as_bytes().to_vec();

    let server = std::thread::spawn(move || {
        while !stop_srv.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut buf = [0u8; 2048];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    *hits_srv.lock().unwrap().entry(path.clone()).or_insert(0) += 1;
                    if path == "/media.m3u8" {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            playlist_bytes.len()
                        );
                        let _ = stream.write_all(&playlist_bytes);
                    } else if path == "/seg1.ts" && fail_seg1_srv.load(Ordering::Relaxed) {
                        let body = b"boom";
                        let _ = write!(
                            stream,
                            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(body);
                    } else {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            VIDEO_SEGMENT.len()
                        );
                        let _ = stream.write_all(VIDEO_SEGMENT);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });

    let root = output_dir();
    let partial_dir = root.join("partial");
    let mut req = download_request(format!("http://{address}/media.m3u8"), root.clone());
    req.partial_dir = Some(partial_dir.clone());
    let mut ctx = direct_context();
    ctx.concurrency = 1;

    // Run 1: seg0 succeeds, seg1 fails after 3 attempts.
    let first = HlsAdapter.download_to_resumable(
        &req,
        &ctx,
        &AtomicBool::new(false),
        &AtomicBool::new(false),
        &HashMap::new(),
        Arc::new(|_, _, _| {}),
    );
    assert!(matches!(first, Err(intclip_hls::HlsError::Network(_))));
    assert!(
        partial_dir.join("checkpoint.json").is_file(),
        "checkpoint.json must be preserved on segment failure"
    );
    assert_eq!(hits.lock().unwrap().get("/seg0.ts").copied(), Some(1));

    // Run 2: retry with the same partial_dir once seg1 recovers.
    fail_seg1.store(false, Ordering::Relaxed);
    let second = HlsAdapter
        .download_to_resumable(
            &req,
            &ctx,
            &AtomicBool::new(false),
            &AtomicBool::new(false),
            &HashMap::new(),
            Arc::new(|_, _, _| {}),
        )
        .unwrap();
    assert_playable_mp4(&second.path, false);
    assert_eq!(
        hits.lock().unwrap().get("/seg0.ts").copied(),
        Some(1),
        "already-completed seg0 must not be re-downloaded on retry"
    );
    assert_eq!(hits.lock().unwrap().get("/seg2.ts").copied(), Some(1));
    assert!(!partial_dir.exists(), "partial_dir must be cleaned up after completion");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn multi_audio_renditions_mux_multiple_language_tracks_into_mp4() {
    if !ffmpeg_available() {
        return;
    }
    let root = output_dir();
    let fixture_dir = root.join("fixture");
    std::fs::create_dir_all(&fixture_dir).unwrap();

    // Generate a 1.5s video-only TS segment and two distinct audio-only TS segments.
    let vid_ts = fixture_dir.join("vid.ts");
    let aud_en_ts = fixture_dir.join("aud_en.ts");
    let aud_ja_ts = fixture_dir.join("aud_ja.ts");
    for (out, args) in [
        (
            &vid_ts,
            vec![
                "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                "testsrc=size=160x120:rate=15:duration=1.5", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-f", "mpegts",
            ],
        ),
        (
            &aud_en_ts,
            vec![
                "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=440:duration=1.5", "-c:a", "aac", "-f", "mpegts",
            ],
        ),
        (
            &aud_ja_ts,
            vec![
                "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                "sine=frequency=880:duration=1.5", "-c:a", "aac", "-f", "mpegts",
            ],
        ),
    ] {
        let status = Command::new("ffmpeg").args(&args).arg(out).status().unwrap();
        assert!(status.success(), "ffmpeg failed generating fixture {}", out.display());
    }

    let master_m3u8 = "\
#EXTM3U
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"/aud_en.m3u8\"
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Japanese\",LANGUAGE=\"ja\",DEFAULT=NO,AUTOSELECT=YES,URI=\"/aud_ja.m3u8\"
#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=160x120,AUDIO=\"aud\"
/video.m3u8
";
    let video_m3u8 = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1.500,\n/vid.ts\n#EXT-X-ENDLIST\n";
    let aud_en_m3u8 = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1.500,\n/aud_en.ts\n#EXT-X-ENDLIST\n";
    let aud_ja_m3u8 = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:1.500,\n/aud_ja.ts\n#EXT-X-ENDLIST\n";

    let mut routes = HashMap::new();
    routes.insert("/master.m3u8".into(), ("application/vnd.apple.mpegurl", master_m3u8.as_bytes().to_vec()));
    routes.insert("/video.m3u8".into(), ("application/vnd.apple.mpegurl", video_m3u8.as_bytes().to_vec()));
    routes.insert("/aud_en.m3u8".into(), ("application/vnd.apple.mpegurl", aud_en_m3u8.as_bytes().to_vec()));
    routes.insert("/aud_ja.m3u8".into(), ("application/vnd.apple.mpegurl", aud_ja_m3u8.as_bytes().to_vec()));
    routes.insert("/vid.ts".into(), ("video/mp2t", std::fs::read(&vid_ts).unwrap()));
    routes.insert("/aud_en.ts".into(), ("video/mp2t", std::fs::read(&aud_en_ts).unwrap()));
    routes.insert("/aud_ja.ts".into(), ("video/mp2t", std::fs::read(&aud_ja_ts).unwrap()));

    let (base_url, _hits, stop, server) = serve_counting_routes(routes);
    let req = DownloadRequest {
        playlist_url: format!("{base_url}/master.m3u8"),
        output_dir: root.join("out"),
        file_name: "dual-audio.mp4".into(),
        selected_quality_id: None,
        ffmpeg_path: None,
        speed_limit_kbps: 0,
        partial_dir: None,
        clip_start_seconds: None,
        clip_end_seconds: None,
        clip_accurate: false,
        subtitle_mode: SubtitleMode::None,
        subtitle_languages: Vec::new(),
        audio_track_ids: vec!["aud-0-en".into(), "aud-1-ja".into()],
        metadata_title: Some("Dual Audio Sample".into()),
        cover_art_path: None,
    };
    let result = HlsAdapter
        .download_to(&req, &direct_context(), &AtomicBool::new(false), Arc::new(|_, _| {}))
        .unwrap();
    assert_playable_mp4(&result.path, true);

    let probe = Command::new("ffprobe")
        .args([
            "-v", "error", "-show_entries", "stream=codec_type:stream_tags=language,title",
            "-of", "json",
        ])
        .arg(&result.path)
        .output()
        .unwrap();
    assert!(probe.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&probe.stdout).unwrap();
    let streams = parsed["streams"].as_array().unwrap();
    let audio_streams: Vec<_> = streams.iter().filter(|s| s["codec_type"] == "audio").collect();
    assert_eq!(audio_streams.len(), 2, "expected 2 audio tracks in MP4");
    assert_eq!(audio_streams[0]["tags"]["language"], "eng");
    assert_eq!(audio_streams[0]["tags"]["title"], "English");
    assert_eq!(audio_streams[1]["tags"]["language"], "jpn");
    assert_eq!(audio_streams[1]["tags"]["title"], "Japanese");

    stop.store(true, Ordering::Relaxed);
    let _ = server.join();
    let _ = std::fs::remove_dir_all(root);
}
