//! 内蔵再生向け MP4 変換（旧 src/main/remux.ts の移植）。
//! - 無劣化リマックス（ストリームコピー）: H.264 + AAC/MP3 の場合
//! - 高品質変換: それ以外は H.264 (CRF 15) / MP3 320kbps へ再エンコードし PSNR で検証
//! 元ファイルは絶対に上書きせず、字幕・データストリームを含む場合は対象外にする。

use crate::ffmpeg;
use crate::media_parsers::value_as_f64;
use crate::models::{FfprobeMetadata, Mp4ConversionEligibility};
use crate::playback::{can_potentially_remux_video_to_mp4, can_remux_audio_to_mp4};
use std::io::Write;
use std::path::{Path, PathBuf};

const HIGH_QUALITY_VIDEO_CRF: &str = "15";
const HIGH_QUALITY_AUDIO_BITRATE: &str = "320k";
const MINIMUM_AVERAGE_PSNR: f64 = 40.0;
const MINIMUM_FRAME_PSNR: f64 = 32.0;
const REMUX_TEMP_PREFIX: &str = ".movie-library-remux-";
const REMUX_TEMP_SUFFIX: &str = ".tmp";

fn streams_of_type<'a>(
    metadata: &'a FfprobeMetadata,
    codec_type: &str,
) -> Vec<&'a crate::models::FfprobeStream> {
    metadata
        .streams
        .iter()
        .filter(|s| s.codec_type.as_deref() == Some(codec_type))
        .collect()
}

fn get_lossless_mp4_remux_eligibility(
    metadata: &FfprobeMetadata,
) -> Mp4ConversionEligibility {
    let video_streams = streams_of_type(metadata, "video");
    if video_streams.is_empty() {
        return Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("映像ストリームが見つかりません".to_string()),
        };
    }
    for stream in &metadata.streams {
        let codec_type = stream.codec_type.as_deref().unwrap_or("");
        if codec_type != "video" && codec_type != "audio" {
            return Mp4ConversionEligibility {
                convertible: false,
                mode: None,
                reason: Some("字幕・データ・添付ストリームを無劣化のまま MP4 へ移せません".to_string()),
            };
        }
        if codec_type == "video"
            && !can_potentially_remux_video_to_mp4(stream.codec_name.as_deref())
        {
            return Mp4ConversionEligibility {
                convertible: false,
                mode: None,
                reason: Some(format!(
                    "映像コーデック {} は無劣化 MP4 変換の対象外です",
                    stream.codec_name.as_deref().unwrap_or("不明")
                )),
            };
        }
        if codec_type == "audio" && !can_remux_audio_to_mp4(stream.codec_name.as_deref()) {
            return Mp4ConversionEligibility {
                convertible: false,
                mode: None,
                reason: Some(format!(
                    "音声コーデック {} は無劣化 MP4 変換の対象外です",
                    stream.codec_name.as_deref().unwrap_or("不明")
                )),
            };
        }
    }
    Mp4ConversionEligibility {
        convertible: true,
        mode: Some("remux".to_string()),
        reason: None,
    }
}

/// 内蔵再生できない動画を MP4 にする手段を決める。
pub fn get_mp4_conversion_eligibility(metadata: &FfprobeMetadata) -> Mp4ConversionEligibility {
    let lossless = get_lossless_mp4_remux_eligibility(metadata);
    if lossless.convertible {
        return lossless;
    }

    let video_streams = streams_of_type(metadata, "video");
    if video_streams.is_empty() {
        return Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("映像ストリームが見つかりません".to_string()),
        };
    }
    if video_streams.len() != 1 {
        return Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("高品質変換では複数の映像トラックを安全に検証できません".to_string()),
        };
    }
    if metadata
        .streams
        .iter()
        .any(|s| s.codec_type.as_deref() != Some("video") && s.codec_type.as_deref() != Some("audio"))
    {
        return Mp4ConversionEligibility {
            convertible: false,
            mode: None,
            reason: Some("字幕・データ・添付ストリームを保持したまま MP4 に変換できません".to_string()),
        };
    }
    Mp4ConversionEligibility {
        convertible: true,
        mode: Some("transcode".to_string()),
        reason: Some("H.264/320kbps MP3 の高品質変換を行います".to_string()),
    }
}

fn numeric_duration(value: Option<&serde_json::Value>) -> Option<f64> {
    value
        .and_then(value_as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn numeric_timestamp(value: Option<&serde_json::Value>) -> Option<f64> {
    value.and_then(value_as_f64).filter(|v| v.is_finite())
}

fn verify_duration(
    source: Option<&serde_json::Value>,
    converted: Option<&serde_json::Value>,
    label: &str,
) -> Result<(), String> {
    let (Some(source_seconds), Some(converted_seconds)) =
        (numeric_duration(source), numeric_duration(converted))
    else {
        return Ok(());
    };
    let allowed = (source_seconds * 0.001).max(0.25);
    if (source_seconds - converted_seconds).abs() > allowed {
        return Err(format!(
            "{label}が変換前後で一致しません（{source_seconds:.3}秒 → {converted_seconds:.3}秒）"
        ));
    }
    Ok(())
}

fn verify_audio_video_offset(
    source: &FfprobeMetadata,
    converted: &FfprobeMetadata,
) -> Result<(), String> {
    let source_video_start = streams_of_type(source, "video")
        .first()
        .and_then(|s| numeric_timestamp(s.start_time.as_ref()));
    let converted_video_start = streams_of_type(converted, "video")
        .first()
        .and_then(|s| numeric_timestamp(s.start_time.as_ref()));
    let (Some(source_video_start), Some(converted_video_start)) =
        (source_video_start, converted_video_start)
    else {
        return Ok(());
    };
    let source_audio = streams_of_type(source, "audio");
    let converted_audio = streams_of_type(converted, "audio");
    for (index, source_stream) in source_audio.iter().enumerate() {
        let Some(source_start) = numeric_timestamp(source_stream.start_time.as_ref()) else {
            continue;
        };
        let Some(converted_stream) = converted_audio.get(index) else {
            continue;
        };
        let Some(converted_start) = numeric_timestamp(converted_stream.start_time.as_ref()) else {
            continue;
        };
        let source_offset = source_start - source_video_start;
        let converted_offset = converted_start - converted_video_start;
        if (source_offset - converted_offset).abs() > 0.1 {
            return Err(format!(
                "音声トラック {} の映像に対する開始位置が変化しました",
                index + 1
            ));
        }
    }
    Ok(())
}

/// 変換後にトラック構成・解像度・再生時間を検証し、音ズレを検出できる範囲で防ぐ。
pub fn verify_converted_mp4(
    source: &FfprobeMetadata,
    converted: &FfprobeMetadata,
    mode: &str,
) -> Result<(), String> {
    let source_video = streams_of_type(source, "video");
    let converted_video = streams_of_type(converted, "video");
    let source_audio = streams_of_type(source, "audio");
    let converted_audio = streams_of_type(converted, "audio");
    if source_video.len() != converted_video.len() || source_audio.len() != converted_audio.len() {
        return Err("変換前後で映像または音声トラック数が一致しません".to_string());
    }
    for (index, before) in source_video.iter().enumerate() {
        let after = converted_video[index];
        if before.width != after.width || before.height != after.height {
            return Err("変換前後で映像解像度が一致しません".to_string());
        }
        if mode == "remux" && before.codec_name != after.codec_name {
            return Err("無劣化リマックス後の映像コーデックが変化しました".to_string());
        }
        if mode == "transcode" && after.codec_name.as_deref() != Some("h264") {
            return Err("高品質変換後の映像コーデックが H.264 ではありません".to_string());
        }
        verify_duration(
            before.duration.as_ref(),
            after.duration.as_ref(),
            &format!("映像トラック {} の再生時間", index + 1),
        )?;
    }
    for (index, before) in source_audio.iter().enumerate() {
        let after = converted_audio[index];
        if mode == "remux" && before.codec_name != after.codec_name {
            return Err("無劣化リマックス後の音声コーデックが変化しました".to_string());
        }
        if mode == "transcode" && after.codec_name.as_deref() != Some("mp3") {
            return Err("高品質変換後の音声コーデックが MP3 ではありません".to_string());
        }
        verify_duration(
            before.duration.as_ref(),
            after.duration.as_ref(),
            &format!("音声トラック {} の再生時間", index + 1),
        )?;
    }
    verify_duration(
        source.format.duration.as_ref(),
        converted.format.duration.as_ref(),
        "動画全体の再生時間",
    )?;
    verify_audio_video_offset(source, converted)
}

/// 高品質変換の映像を元動画と比較する（平均 PSNR 40dB / 最低フレーム 32dB）。
pub async fn verify_high_quality_video(
    ffmpeg_path: &Path,
    source_path: &Path,
    converted_path: &Path,
) -> Result<(), String> {
    let args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "info".to_string(),
        "-i".to_string(),
        source_path.to_string_lossy().to_string(),
        "-i".to_string(),
        converted_path.to_string_lossy().to_string(),
        "-lavfi".to_string(),
        "[0:v]settb=AVTB,setpts=PTS-STARTPTS[source];[1:v]settb=AVTB,setpts=PTS-STARTPTS[converted];[source][converted]psnr".to_string(),
        "-f".to_string(),
        "null".to_string(),
        "-".to_string(),
    ];
    // PSNR は stderr に出力される。
    let (_, stderr_text) = ffmpeg::run_capture_output(ffmpeg_path, &args).await?;
    let average = extract_psnr_value(&stderr_text, "average:");
    let minimum = extract_psnr_value(&stderr_text, "min:");
    let (Some(average), Some(minimum)) = (average, minimum) else {
        // 成功時に stderr が得られなかった場合は検証不能として扱う
        return Err("映像品質（PSNR）を取得できませんでした".to_string());
    };
    if average < MINIMUM_AVERAGE_PSNR || minimum < MINIMUM_FRAME_PSNR {
        return Err(format!(
            "映像品質が基準未満です（平均 {average:.2}dB / 最低 {minimum:.2}dB）"
        ));
    }
    let _ = stderr_text;
    Ok(())
}

fn extract_psnr_value(text: &str, marker: &str) -> Option<f64> {
    let idx = text.find(marker)?;
    let rest = &text[idx + marker.len()..];
    let number_text: String = rest
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    number_text.parse::<f64>().ok()
}

fn unique_temp_path(output_path: &Path) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let unique = format!("{}-{nanos:X}", std::process::id());
    let dir = output_path.parent().unwrap_or_else(|| Path::new("."));
    dir.join(format!("{REMUX_TEMP_PREFIX}{unique}{REMUX_TEMP_SUFFIX}"))
}

/// 元ファイルを絶対に上書きしない変換先パスを選ぶ（O_EXCL で予約する）。
pub fn find_converted_mp4_path(input_path: &Path) -> Result<PathBuf, String> {
    let directory = input_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = input_path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for suffix in 0..10_000u32 {
        let label = if suffix == 0 {
            " (変換済み)".to_string()
        } else {
            format!(" (変換済み {})", suffix + 1)
        };
        let candidate = directory.join(format!("{stem}{label}.mp4"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(mut file) => {
                let _ = file.flush();
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("変換先ファイルを作成できません: {e}")),
        }
    }
    Err("変換先ファイル名を決められませんでした".to_string())
}

fn validate_output_extension(output_path: &Path) -> Result<(), String> {
    let ext = output_path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if ext != "mp4" {
        return Err("変換先は MP4 ファイルである必要があります".to_string());
    }
    Ok(())
}

/// ストリームコピー（再エンコードなし）で別 MP4 ファイルを作成する。
pub async fn remux_to_mp4<F>(
    ffmpeg_path: &Path,
    input_path: &Path,
    output_path: &Path,
    duration: Option<f64>,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(Option<f64>) + Send + Sync + 'static,
{
    validate_output_extension(output_path)?;
    let input_path = &crate::path_resolver::resolve_path(input_path);
    let temporary_path = unique_temp_path(output_path);
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-copyts".into(),
        "-i".into(),
        input_path.to_string_lossy().to_string(),
        "-map".into(),
        "0".into(),
        "-c".into(),
        "copy".into(),
        "-copytb".into(),
        "1".into(),
        "-map_metadata".into(),
        "0".into(),
        "-map_chapters".into(),
        "0".into(),
        "-start_at_zero".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        "-y".into(),
        temporary_path.to_string_lossy().to_string(),
    ];
    match run_conversion(ffmpeg_path, &args, duration, on_progress).await {
        Ok(()) => {
            let size = std::fs::metadata(&temporary_path)
                .map(|m| m.len())
                .unwrap_or(0);
            if size == 0 {
                cleanup_temp(&temporary_path, output_path);
                return Err("変換結果が空です".to_string());
            }
            std::fs::rename(&temporary_path, output_path)
                .map_err(|e| format!("無劣化 MP4 変換に失敗しました: {e}"))?;
            Ok(())
        }
        Err(e) => {
            cleanup_temp(&temporary_path, output_path);
            Err(format!("無劣化 MP4 変換に失敗しました: {e}"))
        }
    }
}

/// WMV/VC-1/WMA 等を H.264/320kbps MP3 に高品質変換する。
pub async fn transcode_to_mp4<F>(
    ffmpeg_path: &Path,
    input_path: &Path,
    output_path: &Path,
    duration: Option<f64>,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(Option<f64>) + Send + Sync + 'static,
{
    validate_output_extension(output_path)?;
    let input_path = &crate::path_resolver::resolve_path(input_path);
    let temporary_path = unique_temp_path(output_path);
    let args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-copyts".into(),
        "-i".into(),
        input_path.to_string_lossy().to_string(),
        "-map".into(),
        "0:v?".into(),
        "-map".into(),
        "0:a?".into(),
        "-c:v".into(),
        "libx264".into(),
        "-preset".into(),
        "slow".into(),
        "-crf".into(),
        HIGH_QUALITY_VIDEO_CRF.into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-c:a".into(),
        "libmp3lame".into(),
        "-b:a".into(),
        HIGH_QUALITY_AUDIO_BITRATE.into(),
        "-map_metadata".into(),
        "0".into(),
        "-map_chapters".into(),
        "0".into(),
        "-start_at_zero".into(),
        "-movflags".into(),
        "+faststart".into(),
        "-f".into(),
        "mp4".into(),
        "-y".into(),
        temporary_path.to_string_lossy().to_string(),
    ];
    match run_conversion(ffmpeg_path, &args, duration, on_progress).await {
        Ok(()) => {
            let size = std::fs::metadata(&temporary_path)
                .map(|m| m.len())
                .unwrap_or(0);
            if size == 0 {
                cleanup_temp(&temporary_path, output_path);
                return Err("変換結果が空です".to_string());
            }
            std::fs::rename(&temporary_path, output_path)
                .map_err(|e| format!("高品質 MP4 変換に失敗しました: {e}"))?;
            Ok(())
        }
        Err(e) => {
            cleanup_temp(&temporary_path, output_path);
            Err(format!("高品質 MP4 変換に失敗しました: {e}"))
        }
    }
}

async fn run_conversion<F>(
    ffmpeg_path: &Path,
    args: &[String],
    duration: Option<f64>,
    on_progress: F,
) -> Result<(), String>
where
    F: Fn(Option<f64>) + Send + Sync + 'static,
{
    let mut full_args: Vec<String> = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-progress".to_string(),
        "pipe:1".to_string(),
        "-nostats".to_string(),
    ];
    full_args.extend(args.iter().cloned());
    // run_ffmpeg_with_progress 側でも -progress を付ける二重指定を避けるため、
    // ここでは先頭に付与済みのものをそのまま渡し、内部で重複させない設計にする:
    // ffmpeg::run_ffmpeg_with_progress は args をそのまま使う。
    ffmpeg::run_ffmpeg_with_progress(ffmpeg_path, &full_args, duration, on_progress).await
}

fn cleanup_temp(temporary_path: &Path, output_path: &Path) {
    let _ = std::fs::remove_file(temporary_path);
    let _ = std::fs::remove_file(output_path);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FfprobeFormat, FfprobeStream};
    use serde_json::json;

    fn stream(codec_type: &str, codec_name: &str) -> FfprobeStream {
        FfprobeStream {
            index: Some(0),
            codec_type: Some(codec_type.to_string()),
            codec_name: Some(codec_name.to_string()),
            width: Some(1280),
            height: Some(720),
            r_frame_rate: Some("30/1".to_string()),
            avg_frame_rate: None,
            duration: Some(json!(10.0)),
            start_time: Some(json!(0.0)),
            bit_rate: Some(json!(1000)),
        }
    }

    #[test]
    fn h264_aac_is_lossless_remux() {
        let metadata = FfprobeMetadata {
            format: FfprobeFormat::default(),
            streams: vec![stream("video", "h264"), stream("audio", "aac")],
        };
        let eligibility = get_mp4_conversion_eligibility(&metadata);
        assert!(eligibility.convertible);
        assert_eq!(eligibility.mode.as_deref(), Some("remux"));
    }

    #[test]
    fn wmv_is_transcode() {
        let metadata = FfprobeMetadata {
            format: FfprobeFormat::default(),
            streams: vec![stream("video", "wmv3"), stream("audio", "wmav2")],
        };
        let eligibility = get_mp4_conversion_eligibility(&metadata);
        assert!(eligibility.convertible);
        assert_eq!(eligibility.mode.as_deref(), Some("transcode"));
    }

    #[test]
    fn subtitle_stream_is_ineligible() {
        let metadata = FfprobeMetadata {
            format: FfprobeFormat::default(),
            streams: vec![
                stream("video", "h264"),
                stream("audio", "aac"),
                stream("subtitle", "mov_text"),
            ],
        };
        let eligibility = get_mp4_conversion_eligibility(&metadata);
        assert!(!eligibility.convertible);
    }

    #[test]
    fn verify_detects_codec_change_on_remux() {
        let source = FfprobeMetadata {
            format: FfprobeFormat {
                duration: Some(json!(10.0)),
                ..Default::default()
            },
            streams: vec![stream("video", "h264")],
        };
        let mut converted_stream = stream("video", "hevc");
        converted_stream.width = Some(1280);
        let converted = FfprobeMetadata {
            format: FfprobeFormat {
                duration: Some(json!(10.0)),
                ..Default::default()
            },
            streams: vec![converted_stream],
        };
        assert!(verify_converted_mp4(&source, &converted, "remux").is_err());
        assert!(verify_converted_mp4(&source, &source, "remux").is_ok());
    }
}
