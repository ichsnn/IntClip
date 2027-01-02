use intclip_core::ClipRange;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_ANIMATED_CLIP_SECONDS: f64 = 60.0;
const DEFAULT_UNBOUNDED_ANIMATED_SECONDS: f64 = 15.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalExtractFormat {
    M4a,
    Mp3,
}

impl LocalExtractFormat {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "m4a" => Ok(Self::M4a),
            "mp3" => Ok(Self::Mp3),
            other => Err(format!("Unsupported extract audio format: {other}. Use m4a or mp3.")),
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::M4a => "m4a",
            Self::Mp3 => "mp3",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::M4a => "Audio only (M4A)",
            Self::Mp3 => "Audio only (MP3)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalClipFormat {
    Mp4,
    M4a,
    Mp3,
    Gif,
    Webp,
}

impl LocalClipFormat {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "mp4" => Ok(Self::Mp4),
            "m4a" => Ok(Self::M4a),
            "mp3" => Ok(Self::Mp3),
            "gif" => Ok(Self::Gif),
            "webp" => Ok(Self::Webp),
            other => Err(format!(
                "Unsupported local clip format: {other}. Use mp4, m4a, mp3, gif, or webp."
            )),
        }
    }

    pub const fn extension(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::M4a => "m4a",
            Self::Mp3 => "mp3",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Mp4 => "Clip (MP4)",
            Self::M4a => "Clip Audio (M4A)",
            Self::Mp3 => "Clip Audio (MP3)",
            Self::Gif => "Animated GIF",
            Self::Webp => "Animated WebP",
        }
    }

    pub const fn is_animated_image(self) -> bool {
        matches!(self, Self::Gif | Self::Webp)
    }
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

pub fn build_extract_audio_ffmpeg_args(
    src: &Path,
    dst: &Path,
    format: LocalExtractFormat,
    title: Option<&str>,
) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-y", "-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(OsString::from)
        .collect();
    args.push("-i".into());
    args.push(src.as_os_str().to_owned());
    args.push("-vn".into());
    match format {
        LocalExtractFormat::M4a => {
            args.push("-c:a".into());
            args.push("aac".into());
            args.push("-b:a".into());
            args.push("192k".into());
            args.push("-movflags".into());
            args.push("+faststart".into());
        }
        LocalExtractFormat::Mp3 => {
            args.push("-c:a".into());
            args.push("libmp3lame".into());
            args.push("-q:a".into());
            args.push("2".into());
        }
    }
    if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-metadata".into());
        args.push(format!("title={t}").into());
    }
    args.push(dst.as_os_str().to_owned());
    args
}

pub fn build_retrim_clip_ffmpeg_args(
    src: &Path,
    dst: &Path,
    clip: &ClipRange,
    format: LocalClipFormat,
    title: Option<&str>,
) -> Result<Vec<OsString>, String> {
    clip.validate(None)?;
    let start = clip.start_seconds.unwrap_or(0.0).max(0.0);
    let duration = clip.end_seconds.map(|end| (end - start).max(0.05));
    if format.is_animated_image() {
        if let Some(dur) = duration {
            if dur > MAX_ANIMATED_CLIP_SECONDS {
                return Err(format!(
                    "GIF/WebP exports are limited to {MAX_ANIMATED_CLIP_SECONDS:.0} seconds."
                ));
            }
        }
    }

    let mut args: Vec<OsString> = ["-y", "-hide_banner", "-loglevel", "error"]
        .into_iter()
        .map(OsString::from)
        .collect();
    if start > 0.0 {
        args.push("-ss".into());
        args.push(format!("{start:.3}").into());
    }
    args.push("-i".into());
    args.push(src.as_os_str().to_owned());

    let effective_dur = if format.is_animated_image() {
        Some(duration.unwrap_or(DEFAULT_UNBOUNDED_ANIMATED_SECONDS))
    } else {
        duration
    };
    if let Some(dur) = effective_dur {
        args.push("-t".into());
        args.push(format!("{dur:.3}").into());
    }

    match format {
        LocalClipFormat::Mp4 => {
            if clip.accurate {
                args.push("-c:v".into());
                args.push("libx264".into());
                args.push("-preset".into());
                args.push("veryfast".into());
                args.push("-crf".into());
                args.push("20".into());
                args.push("-pix_fmt".into());
                args.push("yuv420p".into());
                args.push("-c:a".into());
                args.push("aac".into());
                args.push("-b:a".into());
                args.push("192k".into());
            } else {
                args.push("-c".into());
                args.push("copy".into());
                args.push("-avoid_negative_ts".into());
                args.push("make_zero".into());
            }
            args.push("-movflags".into());
            args.push("+faststart".into());
        }
        LocalClipFormat::M4a => {
            args.push("-vn".into());
            if clip.accurate {
                args.push("-c:a".into());
                args.push("aac".into());
                args.push("-b:a".into());
                args.push("192k".into());
            } else {
                args.push("-c:a".into());
                args.push("copy".into());
            }
            args.push("-movflags".into());
            args.push("+faststart".into());
        }
        LocalClipFormat::Mp3 => {
            args.push("-vn".into());
            args.push("-c:a".into());
            args.push("libmp3lame".into());
            args.push("-q:a".into());
            args.push("2".into());
        }
        LocalClipFormat::Gif => {
            args.push("-vf".into());
            args.push(
                "fps=15,scale=480:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse"
                    .into(),
            );
            args.push("-loop".into());
            args.push("0".into());
        }
        LocalClipFormat::Webp => {
            args.push("-vf".into());
            args.push("fps=15,scale=480:-1:flags=lanczos".into());
            args.push("-c:v".into());
            args.push("libwebp".into());
            args.push("-lossless".into());
            args.push("0".into());
            args.push("-q:v".into());
            args.push("75".into());
            args.push("-loop".into());
            args.push("0".into());
            args.push("-an".into());
        }
    }

    if !format.is_animated_image() {
        if let Some(t) = title.map(str::trim).filter(|s| !s.is_empty()) {
            args.push("-metadata".into());
            args.push(format!("title={t}").into());
        }
    }
    args.push(dst.as_os_str().to_owned());
    Ok(args)
}

fn temp_stage_path(dst: &Path, ext: &str) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let stem = dst
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    parent.join(format!(".{stem}.{}.{nanos}.tmp.{ext}", std::process::id()))
}

fn run_ffmpeg_and_commit(
    ffmpeg_path: &Path,
    dst: &Path,
    tmp: &Path,
    args: &[OsString],
    action_label: &str,
) -> Result<u64, String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create output folder: {e}"))?;
    }
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    hide_window(&mut cmd);

    let out = cmd
        .output()
        .map_err(|e| format!("Failed to run FFmpeg for {action_label}: {e}"))?;
    if !out.status.success() {
        let _ = fs::remove_file(tmp);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("FFmpeg {action_label} failed.")
        } else {
            format!("FFmpeg {action_label} failed: {stderr}")
        });
    }
    if let Err(err) = fs::rename(tmp, dst) {
        let _ = fs::remove_file(tmp);
        return Err(format!("Could not finalize output file: {err}"));
    }
    let size = fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    Ok(size)
}

pub fn run_local_extract_audio(
    ffmpeg_path: &Path,
    src: &Path,
    dst: &Path,
    format: LocalExtractFormat,
    title: Option<&str>,
) -> Result<u64, String> {
    if !src.is_file() {
        return Err("Source media file was not found on disk.".to_owned());
    }
    let tmp = temp_stage_path(dst, format.extension());
    let args = build_extract_audio_ffmpeg_args(src, &tmp, format, title);
    run_ffmpeg_and_commit(ffmpeg_path, dst, &tmp, &args, "audio extraction")
}

pub fn run_local_retrim_clip(
    ffmpeg_path: &Path,
    src: &Path,
    dst: &Path,
    clip: &ClipRange,
    format: LocalClipFormat,
    title: Option<&str>,
) -> Result<u64, String> {
    if !src.is_file() {
        return Err("Source media file was not found on disk.".to_owned());
    }
    let tmp = temp_stage_path(dst, format.extension());
    let args = build_retrim_clip_ffmpeg_args(src, &tmp, clip, format, title)?;
    run_ffmpeg_and_commit(ffmpeg_path, dst, &tmp, &args, "clip export")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn arg_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn extract_audio_and_retrim_args_build_expected_flags() {
        let src = Path::new("video.mp4");
        let m4a = arg_strings(&build_extract_audio_ffmpeg_args(
            src,
            Path::new("out.m4a"),
            LocalExtractFormat::M4a,
            Some("My Track"),
        ));
        assert!(m4a.contains(&"-vn".into()));
        assert!(m4a.contains(&"aac".into()));
        assert!(m4a.contains(&"title=My Track".into()));

        let mp3 = arg_strings(&build_extract_audio_ffmpeg_args(
            src,
            Path::new("out.mp3"),
            LocalExtractFormat::Mp3,
            None,
        ));
        assert!(mp3.contains(&"libmp3lame".into()));
        assert!(!mp3.iter().any(|s| s.starts_with("title=")));

        let clip = ClipRange {
            start_seconds: Some(1.0),
            end_seconds: Some(3.5),
            accurate: false,
        };
        let mp4_fast = arg_strings(
            &build_retrim_clip_ffmpeg_args(src, Path::new("clip.mp4"), &clip, LocalClipFormat::Mp4, None)
                .unwrap(),
        );
        assert!(mp4_fast.windows(2).any(|w| w == ["-ss", "1.000"]));
        assert!(mp4_fast.windows(2).any(|w| w == ["-t", "2.500"]));
        assert!(mp4_fast.windows(2).any(|w| w == ["-c", "copy"]));

        let gif = arg_strings(
            &build_retrim_clip_ffmpeg_args(src, Path::new("clip.gif"), &clip, LocalClipFormat::Gif, None)
                .unwrap(),
        );
        assert!(gif.iter().any(|s| s.contains("paletteuse")));
        assert!(gif.windows(2).any(|w| w == ["-loop", "0"]));

        let webp = arg_strings(
            &build_retrim_clip_ffmpeg_args(src, Path::new("clip.webp"), &clip, LocalClipFormat::Webp, None)
                .unwrap(),
        );
        assert!(webp.windows(2).any(|w| w == ["-c:v", "libwebp"]));

        let too_long = ClipRange {
            start_seconds: Some(0.0),
            end_seconds: Some(61.0),
            accurate: false,
        };
        assert!(build_retrim_clip_ffmpeg_args(
            src,
            Path::new("too_long.gif"),
            &too_long,
            LocalClipFormat::Gif,
            None
        )
        .is_err());
    }

    #[test]
    fn local_extract_audio_and_retrim_produce_valid_outputs_without_network() {
        let Some(ffmpeg) = crate::web::find_ffmpeg() else {
            return;
        };
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("intclip-postprocess-test-{nanos}"));
        fs::create_dir_all(&root).unwrap();
        let src_mp4 = root.join("source.mp4");

        // Generate a 3s local MP4 with video + audio.
        let fixture_status = Command::new(&ffmpeg)
            .args([
                "-y", "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i",
                "testsrc=size=160x120:rate=15:duration=3", "-f", "lavfi", "-i",
                "sine=frequency=440:duration=3", "-c:v", "libx264", "-pix_fmt", "yuv420p",
                "-c:a", "aac", "-shortest",
            ])
            .arg(&src_mp4)
            .status()
            .unwrap();
        assert!(fixture_status.success(), "ffmpeg fixture generation failed");

        let out_m4a = root.join("extracted.m4a");
        let m4a_bytes = run_local_extract_audio(
            &ffmpeg,
            &src_mp4,
            &out_m4a,
            LocalExtractFormat::M4a,
            Some("Local Audio"),
        )
        .unwrap();
        assert!(m4a_bytes > 0 && out_m4a.is_file());

        let out_mp3 = root.join("extracted.mp3");
        let mp3_bytes = run_local_extract_audio(
            &ffmpeg,
            &src_mp4,
            &out_mp3,
            LocalExtractFormat::Mp3,
            None,
        )
        .unwrap();
        assert!(mp3_bytes > 0 && out_mp3.is_file());

        let clip = ClipRange {
            start_seconds: Some(0.5),
            end_seconds: Some(2.0),
            accurate: true,
        };
        let out_clip = root.join("retrimmed.mp4");
        let clip_bytes = run_local_retrim_clip(
            &ffmpeg,
            &src_mp4,
            &out_clip,
            &clip,
            LocalClipFormat::Mp4,
            Some("Clip Title"),
        )
        .unwrap();
        assert!(clip_bytes > 0 && out_clip.is_file());

        let out_gif = root.join("retrimmed.gif");
        let gif_bytes = run_local_retrim_clip(
            &ffmpeg,
            &src_mp4,
            &out_gif,
            &clip,
            LocalClipFormat::Gif,
            None,
        )
        .unwrap();
        assert!(gif_bytes > 6);
        let gif_head = fs::read(&out_gif).unwrap();
        assert!(gif_head.starts_with(b"GIF89a") || gif_head.starts_with(b"GIF87a"));

        let out_webp = root.join("retrimmed.webp");
        let webp_bytes = run_local_retrim_clip(
            &ffmpeg,
            &src_mp4,
            &out_webp,
            &clip,
            LocalClipFormat::Webp,
            None,
        )
        .unwrap();
        assert!(webp_bytes > 12);
        let webp_head = fs::read(&out_webp).unwrap();
        assert!(webp_head.starts_with(b"RIFF") && &webp_head[8..12] == b"WEBP");

        let _ = fs::remove_dir_all(&root);
    }
}
