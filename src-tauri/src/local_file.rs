//! local-file:// カスタムプロトコル（旧 src/main/local-file-protocol.ts の移植）。
//! 登録ディレクトリ配下とサムネイル格納先からのみファイルを配信し、
//! Range リクエスト（動画シーク）・条件付き GET（ETag / Last-Modified）を扱う。

use crate::container::detect_container_kind;
use crate::db::Db;
use crate::network_mount;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use tauri::http::{HeaderMap, HeaderValue, Request, Response, StatusCode};

const READ_CHUNK: usize = 1024 * 1024;
/// 1 回のレスポンスでメモリへ読み込む最大バイト数。
/// Tauri のカスタムプロトコルはレスポンスボディを一括で返すため、
/// Range なし GET や `bytes=0-` で数 GB の動画を丸ごと確保しないよう分割して返す。
const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn resolve_local_file_url(uri_path: &str) -> Result<String, ()> {
    let mut pathname = percent_decode(uri_path);
    // Windows: "/C:/..." の先頭スラッシュを取り除く
    let chars: Vec<char> = pathname.chars().collect();
    if chars.len() >= 3 && chars[0] == '/' && chars[1].is_ascii_alphabetic() && chars[2] == ':' {
        pathname = pathname[1..].to_string();
    }
    Ok(pathname)
}

fn guess_mime_type(file_path: &Path) -> &'static str {
    let ext = file_path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        _ => "application/octet-stream",
    }
}

fn sniff_container_mime(file_path: &Path) -> Option<&'static str> {
    let mut file = std::fs::File::open(file_path).ok()?;
    let mut buf = vec![0u8; 512];
    let read = file.read(&mut buf).ok()?;
    buf.truncate(read);
    match detect_container_kind(&buf) {
        crate::container::ContainerKind::Isobmff => {
            let ext = file_path
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            Some(if ext == "m4v" {
                "video/x-m4v"
            } else {
                "video/mp4"
            })
        }
        crate::container::ContainerKind::Webm => Some("video/webm"),
        crate::container::ContainerKind::MpegTs => Some("video/mp2t"),
        crate::container::ContainerKind::Avi => Some("video/x-msvideo"),
        _ => None,
    }
}

enum RangeParse {
    Range { start: u64, end: u64 },
    Invalid,
    Unsatisfiable,
}

fn parse_byte_range(header: Option<&str>, size: u64) -> RangeParse {
    if size == 0 {
        return RangeParse::Unsatisfiable;
    }
    let Some(header) = header else {
        return RangeParse::Range {
            start: 0,
            end: size - 1,
        };
    };
    let Some(rest) = header.trim().strip_prefix("bytes=") else {
        return RangeParse::Invalid;
    };
    let Some((start_text, end_text)) = rest.split_once('-') else {
        return RangeParse::Invalid;
    };
    if start_text.is_empty() && end_text.is_empty() {
        return RangeParse::Invalid;
    }
    let (start, end) = if start_text.is_empty() {
        let Ok(suffix) = end_text.parse::<u64>() else {
            return RangeParse::Invalid;
        };
        if suffix == 0 {
            return RangeParse::Invalid;
        }
        (size.saturating_sub(suffix), size - 1)
    } else {
        let Ok(start) = start_text.parse::<u64>() else {
            return RangeParse::Invalid;
        };
        let end = if end_text.is_empty() {
            size - 1
        } else {
            match end_text.parse::<u64>() {
                Ok(v) => std::cmp::min(v, size - 1),
                Err(_) => return RangeParse::Invalid,
            }
        };
        (start, end)
    };
    if start >= size {
        return RangeParse::Unsatisfiable;
    }
    if start > end {
        return RangeParse::Invalid;
    }
    RangeParse::Range { start, end }
}

fn is_within(file_path: &Path, directory: &Path) -> bool {
    let file_abs = std::path::absolute(file_path).unwrap_or_else(|_| file_path.to_path_buf());
    let dir_abs = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    file_abs.starts_with(&dir_abs)
}

/// レスポンスで実際に返す範囲を決める。巨大なファイルは MAX_RESPONSE_BYTES で分割する。
fn plan_response_range(has_range: bool, start: u64, end: u64, size: u64) -> (bool, u64) {
    let is_partial = has_range || size > MAX_RESPONSE_BYTES;
    let response_end = if is_partial {
        std::cmp::min(end, start.saturating_add(MAX_RESPONSE_BYTES - 1))
    } else {
        end
    };
    (is_partial, response_end)
}

fn build_response(status: StatusCode, headers: HeaderMap, body: Vec<u8>) -> Response<Vec<u8>> {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers.iter() {
        builder = builder.header(name.clone(), value.clone());
    }
    builder.body(body).unwrap_or_else(|_| {
        Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .body(Vec::new())
            .expect("fallback response")
    })
}

fn simple_response(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .body(Vec::new())
        .unwrap_or_else(|_| {
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .body(Vec::new())
                .expect("fallback response")
        })
}

/// 許可ルートを取得する（登録ディレクトリ + サムネイル + プレビュー一時フォルダ）。
fn allowed_roots(db: &Db, thumbnails_dir: &Path, preview_temp_dir: &Path) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(directories) = db.get_directories() {
        for directory in directories {
            roots.push(PathBuf::from(directory.path));
        }
    }
    roots.push(thumbnails_dir.to_path_buf());
    roots.push(preview_temp_dir.to_path_buf());
    roots
}

fn read_range(file_path: &Path, start: u64, end_inclusive: u64) -> Option<Vec<u8>> {
    let mut file = std::fs::File::open(file_path).ok()?;
    file.seek(SeekFrom::Start(start)).ok()?;
    let len = (end_inclusive - start + 1) as usize;
    // Range は WebView のシークで通常数 MB 単位。巨大な一括読みを避けるため上限を付ける。
    let mut remaining = len;
    let mut out: Vec<u8> = Vec::with_capacity(std::cmp::min(len, READ_CHUNK));
    let mut buf = vec![0u8; READ_CHUNK];
    while remaining > 0 {
        let want = std::cmp::min(remaining, READ_CHUNK);
        let read = file.read(&mut buf[..want]).ok()?;
        if read == 0 {
            break;
        }
        out.extend_from_slice(&buf[..read]);
        remaining -= read;
    }
    Some(out)
}

pub fn serve_local_file(
    request: &Request<Vec<u8>>,
    db: &Db,
    thumbnails_dir: &Path,
    preview_temp_dir: &Path,
) -> Response<Vec<u8>> {
    let method = request.method();
    let is_head = *method == tauri::http::Method::HEAD;
    if *method != tauri::http::Method::GET && !is_head {
        let mut headers = HeaderMap::new();
        headers.insert("Allow", HeaderValue::from_static("GET, HEAD"));
        return build_response(StatusCode::METHOD_NOT_ALLOWED, headers, Vec::new());
    }

    let uri = request.uri();
    if uri.host() != Some("local") {
        return simple_response(StatusCode::BAD_REQUEST);
    }
    let file_path_str = match resolve_local_file_url(uri.path()) {
        Ok(p) => p,
        Err(()) => return simple_response(StatusCode::BAD_REQUEST),
    };
    // DB 側の表記（NFC など）と実体の表記（NFD など）が違っても読めるよう解決する
    let lexical_path = crate::path_resolver::resolve_path(Path::new(&file_path_str));

    let roots = allowed_roots(db, thumbnails_dir, preview_temp_dir);
    // 実パス（symlink 解決後）も許可ルート配下であることを確認する
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .map(|root| {
            std::fs::canonicalize(root)
                .unwrap_or_else(|_| std::path::absolute(root).unwrap_or_else(|_| root.clone()))
        })
        .collect();

    let allowed_lexical = roots.iter().any(|root| {
        is_within(&lexical_path, root)
            || network_mount::is_path_under_directory(
                &lexical_path.to_string_lossy(),
                &root.to_string_lossy(),
            )
    });
    if !allowed_lexical {
        return simple_response(StatusCode::FORBIDDEN);
    }

    let real_path = match std::fs::canonicalize(&lexical_path) {
        Ok(p) => p,
        Err(_) => return simple_response(StatusCode::NOT_FOUND),
    };
    if !canonical_roots
        .iter()
        .any(|root| real_path.starts_with(root))
    {
        return simple_response(StatusCode::FORBIDDEN);
    }

    let metadata = match std::fs::metadata(&real_path) {
        Ok(m) if m.is_file() => m,
        _ => return simple_response(StatusCode::NOT_FOUND),
    };
    let size = metadata.len();
    let modified = metadata
        .modified()
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let mtime_ms = crate::db::systemtime_to_millis(modified);

    let range_header = request
        .headers()
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let parsed = parse_byte_range(range_header.as_deref(), size);

    let mut mime_type = guess_mime_type(&real_path).to_string();
    if mime_type == "video/mp4" || mime_type == "application/octet-stream" {
        if let Some(sniffed) = sniff_container_mime(&real_path) {
            mime_type = sniffed.to_string();
        }
    }

    let mut headers = HeaderMap::new();
    let set_header = |headers: &mut HeaderMap, name: &str, value: String| {
        if let (Ok(key), Ok(v)) = (
            name.parse::<tauri::http::header::HeaderName>(),
            HeaderValue::from_str(&value),
        ) {
            headers.insert(key, v);
        }
    };
    set_header(&mut headers, "Content-Type", mime_type.clone());
    set_header(&mut headers, "Accept-Ranges", "bytes".to_string());
    set_header(
        &mut headers,
        "Cache-Control",
        "private, max-age=0, must-revalidate".to_string(),
    );
    let etag = format!("W/\"{:x}-{:x}\"", size, mtime_ms);
    set_header(&mut headers, "ETag", etag.clone());
    let last_modified: chrono::DateTime<chrono::Utc> = modified.into();
    set_header(
        &mut headers,
        "Last-Modified",
        last_modified
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string(),
    );

    match parsed {
        RangeParse::Invalid | RangeParse::Unsatisfiable => {
            set_header(&mut headers, "Content-Range", format!("bytes */{size}"));
            let body = if is_head {
                Vec::new()
            } else {
                b"Requested Range Not Satisfiable".to_vec()
            };
            return build_response(StatusCode::RANGE_NOT_SATISFIABLE, headers, body);
        }
        RangeParse::Range { start, end } => {
            let has_range = range_header.is_some();
            // 条件付き GET
            let if_none_match = request
                .headers()
                .get("if-none-match")
                .and_then(|v| v.to_str().ok());
            let etag_matches = if_none_match.is_some_and(|header| {
                let header = header.trim();
                header == "*"
                    || header
                        .split(',')
                        .map(|part| part.trim())
                        .any(|part| part == etag || part == etag.trim_start_matches("W/"))
            });
            let if_modified_since = request
                .headers()
                .get("if-modified-since")
                .and_then(|v| v.to_str().ok());
            let modified_since_matches = if_modified_since.is_some_and(|header| {
                chrono::DateTime::parse_from_rfc2822(header)
                    .map(|dt| mtime_ms / 1000 <= dt.timestamp())
                    .unwrap_or(false)
            });
            if etag_matches || (if_none_match.is_none() && !has_range && modified_since_matches) {
                return build_response(StatusCode::NOT_MODIFIED, headers, Vec::new());
            }

            let (is_partial, response_end) = plan_response_range(has_range, start, end, size);
            if is_partial {
                set_header(
                    &mut headers,
                    "Content-Range",
                    format!("bytes {start}-{response_end}/{size}"),
                );
                set_header(
                    &mut headers,
                    "Content-Length",
                    (response_end - start + 1).to_string(),
                );
                if is_head {
                    return build_response(StatusCode::PARTIAL_CONTENT, headers, Vec::new());
                }
                return match read_range(&real_path, start, response_end) {
                    Some(body) => build_response(StatusCode::PARTIAL_CONTENT, headers, body),
                    None => simple_response(StatusCode::INTERNAL_SERVER_ERROR),
                };
            }

            set_header(&mut headers, "Content-Length", size.to_string());
            if is_head || size == 0 {
                return build_response(StatusCode::OK, headers, Vec::new());
            }
            match read_range(&real_path, 0, size - 1) {
                Some(body) => build_response(StatusCode::OK, headers, body),
                None => simple_response(StatusCode::INTERNAL_SERVER_ERROR),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_file_without_range_is_chunked() {
        let size = MAX_RESPONSE_BYTES + 100;
        let (is_partial, end) = plan_response_range(false, 0, size - 1, size);
        assert!(is_partial);
        assert_eq!(end, MAX_RESPONSE_BYTES - 1);
    }

    #[test]
    fn huge_open_ended_range_is_clamped() {
        let size = MAX_RESPONSE_BYTES * 4;
        let (is_partial, end) = plan_response_range(true, 100, size - 1, size);
        assert!(is_partial);
        assert_eq!(end, 100 + MAX_RESPONSE_BYTES - 1);
    }

    #[test]
    fn small_file_without_range_returns_full_body() {
        let size = 1024;
        let (is_partial, end) = plan_response_range(false, 0, size - 1, size);
        assert!(!is_partial);
        assert_eq!(end, size - 1);
    }

    #[test]
    fn parses_byte_ranges() {
        assert!(matches!(
            parse_byte_range(None, 100),
            RangeParse::Range { start: 0, end: 99 }
        ));
        assert!(matches!(
            parse_byte_range(Some("bytes=10-"), 100),
            RangeParse::Range { start: 10, end: 99 }
        ));
        assert!(matches!(
            parse_byte_range(Some("bytes=10-19"), 100),
            RangeParse::Range { start: 10, end: 19 }
        ));
        assert!(matches!(
            parse_byte_range(Some("bytes=100-"), 100),
            RangeParse::Unsatisfiable
        ));
        assert!(matches!(
            parse_byte_range(Some("invalid"), 100),
            RangeParse::Invalid
        ));
    }
}
