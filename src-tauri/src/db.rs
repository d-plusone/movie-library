//! SQLite データ層（rusqlite）。
//! 既存の Prisma 製 DB ファイル（movie-library.db）のテーブル
//! （videos / directories / tags / video_tags）をそのまま読み書きする。
//! Prisma 固有の _prisma_migrations テーブルには触れない。
//!
//! テーブル定義は prisma/schema.prisma（最終形）と同一にし、
//! 旧 DB で欠けているカラムは起動時に ALTER TABLE で追加する。
//! 日時カラムは旧形式（epoch ミリ秒整数 / "YYYY-MM-DD HH:MM:SS" / ISO 文字列）が
//! 混在しうるため、起動時に ISO 8601（UTC）へ正規化する。

use crate::models::{ChapterThumbnail, Directory, Tag, Video};
use crate::network_mount;
use crate::playback;
use chrono::{DateTime, NaiveDateTime, TimeZone, Utc};
use rusqlite::{params, types::Value, Connection, OptionalExtension};
use serde_json::Value as JsonValue;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const DATE_FMT: &str = "%Y-%m-%dT%H:%M:%S%.3fZ";

pub fn now_iso() -> String {
    Utc::now().format(DATE_FMT).to_string()
}

pub fn systemtime_to_iso(time: SystemTime) -> String {
    let dt: DateTime<Utc> = time.into();
    dt.format(DATE_FMT).to_string()
}

pub fn systemtime_to_millis(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

/// ISO 8601 文字列などを epoch ミリ秒へ変換する（パース不能時は None）
pub fn iso_to_millis(value: &str) -> Option<i64> {
    parse_datetime_text(value).map(|dt| dt.timestamp_millis())
}

fn parse_datetime_text(value: &str) -> Option<DateTime<Utc>> {
    let text = value.trim();
    if text.is_empty() {
        return None;
    }
    // epoch ミリ秒（数字のみ）
    if let Ok(ms) = text.parse::<i64>() {
        if text.len() >= 9 {
            return DateTime::from_timestamp_millis(ms);
        }
    }
    // RFC 3339（"2025-01-01T00:00:00.000Z" / "+00:00" 付き）
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.with_timezone(&Utc));
    }
    // ナイーブな日時（UTC として扱う）
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(text, fmt) {
            return Some(Utc.from_utc_datetime(&naive));
        }
    }
    None
}

/// DB に格納されうる任意の日付表現を canonical な ISO 8601 文字列へ変換する
pub fn canonicalize_date_value(value: &Value) -> Option<String> {
    match value {
        Value::Integer(ms) => {
            DateTime::from_timestamp_millis(*ms).map(|dt| dt.format(DATE_FMT).to_string())
        }
        Value::Real(secs) => DateTime::from_timestamp_millis((*secs * 1000.0) as i64)
            .map(|dt| dt.format(DATE_FMT).to_string()),
        Value::Text(text) => {
            let dt = parse_datetime_text(text)?;
            Some(dt.format(DATE_FMT).to_string())
        }
        _ => None,
    }
}

fn millis_to_iso(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .unwrap_or_else(|| Utc.timestamp_opt(0, 0).unwrap())
        .format(DATE_FMT)
        .to_string()
}

#[derive(Debug, Clone)]
pub struct VideoCreateData {
    pub path: String,
    pub filename: String,
    pub title: Option<String>,
    pub duration: Option<i64>,
    pub size: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub fps: Option<i64>,
    pub codec: Option<String>,
    pub bitrate: Option<i64>,
    pub created_at: Option<String>,
    pub modified_at: Option<String>,
    pub thumbnail_path: Option<String>,
    pub chapter_thumbnails: Option<Vec<ChapterThumbnail>>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct VideoScanRecord {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub title: String,
    pub duration: i64,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub codec: String,
    pub modified_at: String,
    pub thumbnail_path: Option<String>,
    pub chapter_thumbnails: Vec<ChapterThumbnail>,
}

#[derive(Debug, Clone)]
pub struct VideoScanComparisonRecord {
    pub id: i64,
    pub path: String,
    pub title: String,
    pub duration: i64,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub fps: i64,
    pub codec: String,
    pub modified_at: String,
    pub thumbnail_path: Option<String>,
    pub chapter_thumbnails: Vec<ChapterThumbnail>,
}

#[derive(Debug, Clone)]
pub struct ContainerCheckRecord {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub size: i64,
    pub codec: String,
}

#[derive(Debug, Clone)]
pub struct ThumbnailGenerationRecord {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub duration: i64,
}

#[derive(Debug, Clone)]
pub struct DuplicateDetectionRecord {
    pub id: i64,
    pub path: String,
    pub filename: String,
    pub size: i64,
    pub width: i64,
    pub height: i64,
    pub duration: i64,
    pub partial_hash: String,
    pub thumbnail_path: Option<String>,
}

pub fn safe_parse_chapter_thumbnails(raw: &str) -> Vec<ChapterThumbnail> {
    if raw.is_empty() {
        return Vec::new();
    }
    serde_json::from_str::<Vec<ChapterThumbnail>>(raw).unwrap_or_default()
}

pub fn count_chapter_thumbnails(raw: &str) -> usize {
    if raw.is_empty() {
        return 0;
    }
    serde_json::from_str::<Vec<ChapterThumbnail>>(raw)
        .map(|v| v.len())
        .unwrap_or(0)
}

/// ThumbnailGenerator の期待枚数（20%/35%/50%/65%/80% の 5 枚）と揃える。
pub const EXPECTED_CHAPTER_THUMBNAIL_COUNT: usize = 5;

/// メインサムネイル無し、またはチャプター5枚未満なら再生成対象にする。
pub fn needs_thumbnails(thumbnail_path: Option<&str>, chapter_thumbnails_json: &str) -> bool {
    match thumbnail_path {
        None => return true,
        Some(p) if p.is_empty() => return true,
        _ => {}
    }
    count_chapter_thumbnails(chapter_thumbnails_json) < EXPECTED_CHAPTER_THUMBNAIL_COUNT
}

const VIDEO_COLUMNS: &str = "v.id, v.path, v.filename, v.title, v.duration, v.size, \
    v.width, v.height, v.fps, v.codec, v.bitrate, v.rating, v.thumbnail_path, \
    v.chapter_thumbnails, v.description, v.created_at, v.modified_at, v.added_at, \
    v.updated_at, v.file_hash, v.partial_hash, v.watched_at, v.watch_position, \
    v.hidden, v.original_path";

type VideoDeleteTarget = (i64, String, Option<String>, String);

/// 指定ディレクトリ配下（自身を含む）の動画レコードを集める。
fn collect_video_delete_targets(
    conn: &Connection,
    directory_path: &str,
) -> Result<Vec<VideoDeleteTarget>, String> {
    let mut stmt = conn
        .prepare("SELECT id, path, thumbnail_path, chapter_thumbnails FROM videos")
        .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
    let mut targets: Vec<VideoDeleteTarget> = Vec::new();
    for row in rows {
        let target = row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        if network_mount::is_path_under_directory(&target.1, directory_path) {
            targets.push(target);
        }
    }
    Ok(targets)
}

fn remove_thumbnail_files(targets: &[VideoDeleteTarget]) {
    for (_, _, thumb, chapters) in targets {
        if let Some(t) = thumb {
            let _ = std::fs::remove_file(t);
        }
        for chapter in safe_parse_chapter_thumbnails(chapters) {
            let _ = std::fs::remove_file(&chapter.path);
        }
    }
}

pub struct Db {
    conn: Mutex<Connection>,
    path: PathBuf,
}

impl Db {
    pub fn open(path: &Path) -> Result<Db, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("データディレクトリを作成できません: {e}"))?;
        }
        let conn = Connection::open(path).map_err(|e| format!("データベースを開けません: {e}"))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;\
             PRAGMA foreign_keys=ON;\
             PRAGMA busy_timeout=5000;",
        )
        .map_err(|e| format!("データベースの初期化に失敗しました: {e}"))?;
        ensure_schema(&conn)?;
        let db = Db {
            conn: Mutex::new(conn),
            path: path.to_path_buf(),
        };
        db.normalize_dates()?;
        Ok(db)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
        self.conn
            .lock()
            .map_err(|_| "データベースのロックに失敗しました".to_string())
    }

    pub fn checkpoint(&self) {
        if let Ok(conn) = self.lock() {
            let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
        }
    }

    /// SQLite の Online Backup API で一貫性のあるスナップショットを保存先へ書き出す。
    pub fn backup_to(&self, destination: &str) -> Result<(), String> {
        let target = Path::new(destination);
        let source_abs = std::path::absolute(&self.path)
            .map_err(|e| format!("データベースのパスを解決できません: {e}"))?;
        let target_abs = std::path::absolute(target)
            .map_err(|e| format!("保存先のパスを解決できません: {e}"))?;
        if source_abs == target_abs {
            return Err("現在使用中のDBファイルと同じ場所には保存できません".to_string());
        }
        if target.exists() {
            std::fs::remove_file(target)
                .map_err(|e| format!("既存のバックアップ先ファイルを削除できません: {e}"))?;
        }
        let source = self.lock()?;
        let mut destination_conn = rusqlite::Connection::open(target)
            .map_err(|e| format!("バックアップ先DBを開けません: {e}"))?;
        let backup = rusqlite::backup::Backup::new(&source, &mut destination_conn)
            .map_err(|e| format!("バックアップを開始できません: {e}"))?;
        backup
            .run_to_completion(5, std::time::Duration::from_millis(10), None)
            .map_err(|e| format!("データベースのバックアップに失敗しました: {e}"))?;
        Ok(())
    }

    fn normalize_dates(&self) -> Result<(), String> {
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("データベースの移行に失敗しました: {e}"))?;
        let tables: [(&str, &[&str]); 3] = [
            (
                "videos",
                &[
                    "created_at",
                    "modified_at",
                    "added_at",
                    "updated_at",
                    "watched_at",
                ],
            ),
            ("directories", &["added_at"]),
            ("tags", &["created_at"]),
        ];
        for (table, columns) in tables {
            for column in columns {
                let sql = format!("SELECT id, {column} FROM {table} WHERE {column} IS NOT NULL");
                let mut stmt = tx
                    .prepare(&sql)
                    .map_err(|e| format!("日時列の正規化に失敗しました: {e}"))?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get::<_, i64>(0)?, row.get::<_, Value>(1)?))
                    })
                    .map_err(|e| format!("日時列の正規化に失敗しました: {e}"))?;
                let mut updates: Vec<(i64, String)> = Vec::new();
                for row in rows {
                    let (id, value) = row.map_err(|e| e.to_string())?;
                    if let Some(canonical) = canonicalize_date_value(&value) {
                        let needs_update = match &value {
                            Value::Text(text) => text != &canonical,
                            _ => true,
                        };
                        if needs_update {
                            updates.push((id, canonical));
                        }
                    }
                }
                drop(stmt);
                let update_sql = format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2");
                for (id, canonical) in updates {
                    tx.execute(&update_sql, params![canonical, id])
                        .map_err(|e| format!("日時列の正規化に失敗しました: {e}"))?;
                }
            }
        }
        tx.commit()
            .map_err(|e| format!("データベースの移行を確定できません: {e}"))?;
        Ok(())
    }

    fn row_to_video(&self, row: &rusqlite::Row<'_>) -> Result<Video, rusqlite::Error> {
        let path: String = row.get(1)?;
        let codec: String = row.get(9)?;
        let date_at = |idx: usize| -> Option<String> {
            row.get::<_, Value>(idx)
                .ok()
                .and_then(|v| canonicalize_date_value(&v))
        };
        let opt_string =
            |idx: usize| -> Option<String> { row.get::<_, Option<String>>(idx).ok().flatten() };
        let chapter_raw: String = row.get(13)?;
        let tags_raw: Option<String> = row.get(25).ok().flatten();
        let tags: Vec<String> = match &tags_raw {
            Some(raw) if !raw.is_empty() => raw.split('\u{1f}').map(|s| s.to_string()).collect(),
            _ => Vec::new(),
        };
        let hidden_value: Value = row.get(23)?;
        let hidden = match hidden_value {
            Value::Integer(i) => i != 0,
            Value::Text(s) => s == "true" || s == "1",
            _ => false,
        };
        Ok(Video {
            id: row.get(0)?,
            path: path.clone(),
            title: row.get(3)?,
            filename: row.get(2)?,
            description: opt_string(14),
            rating: Some(row.get(11)?),
            tags: Some(tags),
            duration: row.get(4)?,
            size: row.get(5)?,
            width: row.get(6)?,
            height: row.get(7)?,
            added_at: date_at(17).unwrap_or_else(now_iso),
            modified_at: date_at(16),
            thumbnail_path: opt_string(12),
            chapter_thumbnails: Some(safe_parse_chapter_thumbnails(&chapter_raw)),
            fps: Some(row.get(8)?),
            codec: Some(codec.clone()),
            bitrate: Some(row.get(10)?),
            created_at: date_at(15),
            updated_at: date_at(18),
            watched_at: date_at(21),
            watch_position: Some(row.get(22)?),
            hidden: Some(hidden),
            original_path: opt_string(24),
            internal_playable: Some(
                playback::get_internal_playback_status(&path, Some(&codec)).playable,
            ),
        })
    }

    fn video_query(&self, where_clause: &str, order: &str) -> String {
        format!(
            "SELECT {VIDEO_COLUMNS}, \
             (SELECT group_concat(name, char(31)) FROM \
                (SELECT t.name AS name FROM video_tags vt \
                 JOIN tags t ON t.id = vt.tag_id \
                 WHERE vt.video_id = v.id ORDER BY t.name)) AS tag_names \
             FROM videos v {where_clause} {order}"
        )
    }

    pub fn get_videos(&self) -> Result<Vec<Video>, String> {
        let conn = self.lock()?;
        let sql = self.video_query("WHERE v.hidden = 0", "ORDER BY v.filename ASC, v.id ASC");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map([], |row| self.row_to_video(row))
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut videos = Vec::new();
        for row in rows {
            videos.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(videos)
    }

    pub fn get_video(&self, id: i64) -> Result<Option<Video>, String> {
        let conn = self.lock()?;
        let sql = self.video_query("WHERE v.id = ?1", "");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        stmt.query_row(params![id], |row| self.row_to_video(row))
            .optional()
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))
    }

    pub fn get_video_by_path(&self, path: &str) -> Result<Option<Video>, String> {
        let conn = self.lock()?;
        let sql = self.video_query("WHERE v.path = ?1", "");
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        stmt.query_row(params![path], |row| self.row_to_video(row))
            .optional()
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))
    }

    pub fn add_video(&self, data: &VideoCreateData) -> Result<i64, String> {
        let conn = self.lock()?;
        let now = now_iso();
        let created_at = data
            .created_at
            .clone()
            .and_then(|s| parse_datetime_text(&s).map(|dt| dt.format(DATE_FMT).to_string()))
            .unwrap_or_else(now_iso);
        let modified_at = data
            .modified_at
            .clone()
            .and_then(|s| parse_datetime_text(&s).map(|dt| dt.format(DATE_FMT).to_string()))
            .unwrap_or_else(now_iso);
        let chapters = data
            .chapter_thumbnails
            .as_ref()
            .map(|c| serde_json::to_string(c).unwrap_or_else(|_| "[]".to_string()))
            .unwrap_or_else(|| "[]".to_string());
        let title = data
            .title
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| data.filename.clone());
        // 一意インデックスが旧 DB の重複データ等で作成できなかった場合にも
        // 登録・更新できるよう、ON CONFLICT に依存せず明示的に存在確認する。
        let existing_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM videos WHERE path = ?1 ORDER BY id ASC LIMIT 1",
                params![data.path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("動画の登録に失敗しました: {e}"))?;
        if let Some(id) = existing_id {
            conn.execute(
                "UPDATE videos SET \
                 filename = ?1, title = ?2, duration = ?3, size = ?4, \
                 width = ?5, height = ?6, fps = ?7, codec = ?8, bitrate = ?9, \
                 created_at = ?10, modified_at = ?11, updated_at = ?12, \
                 thumbnail_path = ?13, chapter_thumbnails = ?14 \
                 WHERE id = ?15",
                params![
                    data.filename,
                    title,
                    data.duration.unwrap_or(0),
                    data.size.unwrap_or(0),
                    data.width.unwrap_or(0),
                    data.height.unwrap_or(0),
                    data.fps.unwrap_or(0),
                    data.codec.clone().unwrap_or_default(),
                    data.bitrate.unwrap_or(0),
                    created_at,
                    modified_at,
                    now,
                    data.thumbnail_path,
                    chapters,
                    id,
                ],
            )
            .map_err(|e| format!("動画の登録に失敗しました: {e}"))?;
            return Ok(id);
        }
        conn.execute(
            "INSERT INTO videos \
             (path, filename, title, duration, size, width, height, fps, codec, bitrate, \
              created_at, modified_at, added_at, updated_at, thumbnail_path, chapter_thumbnails) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                data.path,
                data.filename,
                title,
                data.duration.unwrap_or(0),
                data.size.unwrap_or(0),
                data.width.unwrap_or(0),
                data.height.unwrap_or(0),
                data.fps.unwrap_or(0),
                data.codec.clone().unwrap_or_default(),
                data.bitrate.unwrap_or(0),
                created_at,
                modified_at,
                now,
                now,
                data.thumbnail_path,
                chapters,
            ],
        )
        .map_err(|e| format!("動画の登録に失敗しました: {e}"))?;
        Ok(conn.last_insert_rowid())
    }

    /// フロントからの更新データ（JSON オブジェクト）で動画を更新する。
    /// 対象フィールドが無ければ true（何もせず成功）を返す（旧挙動）。
    pub fn update_video(&self, id: i64, data: &JsonValue) -> bool {
        let Some(obj) = data.as_object() else {
            return true;
        };
        let mut sets: Vec<String> = Vec::new();
        let mut values: Vec<Value> = Vec::new();
        for (key, value) in obj {
            match key.as_str() {
                "title" => {
                    if let Some(s) = value.as_str() {
                        sets.push("title = ?".to_string());
                        values.push(Value::Text(s.to_string()));
                    }
                }
                "rating" => {
                    if let Some(n) = value.as_i64() {
                        sets.push("rating = ?".to_string());
                        values.push(Value::Integer(n));
                    }
                }
                "description" => {
                    sets.push("description = ?".to_string());
                    values.push(match value.as_str() {
                        Some(s) => Value::Text(s.to_string()),
                        None => Value::Null,
                    });
                }
                "thumbnailPath" => {
                    if let Some(s) = value.as_str() {
                        sets.push("thumbnail_path = ?".to_string());
                        values.push(Value::Text(s.to_string()));
                    }
                }
                "chapterThumbnails" => {
                    sets.push("chapter_thumbnails = ?".to_string());
                    values.push(Value::Text(value.to_string()));
                }
                "watchedAt" => {
                    sets.push("watched_at = ?".to_string());
                    values.push(match value.as_str() {
                        Some(s) => canonicalize_date_value(&Value::Text(s.to_string()))
                            .map(Value::Text)
                            .unwrap_or_else(|| Value::Text(s.to_string())),
                        None => Value::Null,
                    });
                }
                "watchPosition" => {
                    if let Some(n) = value.as_i64() {
                        sets.push("watch_position = ?".to_string());
                        values.push(Value::Integer(n));
                    }
                }
                _ => {}
            }
        }
        if sets.is_empty() {
            return true;
        }
        sets.push("updated_at = ?".to_string());
        values.push(Value::Text(now_iso()));
        values.push(Value::Integer(id));
        let placeholders: Vec<String> = values
            .iter()
            .enumerate()
            .map(|(i, _)| format!("?{}", i + 1))
            .collect();
        // SET 句のプレースホルダは列挙順に並ぶ（= ?1..?n）
        let set_clause: Vec<String> = sets
            .iter()
            .enumerate()
            .map(|(i, s)| s.replace('?', &placeholders[i]))
            .collect();
        let sql = format!(
            "UPDATE videos SET {} WHERE id = ?{}",
            set_clause.join(", "),
            values.len()
        );
        let rusqlite_values: Vec<Value> = values;
        match self.lock() {
            Ok(conn) => {
                match conn.execute(&sql, rusqlite::params_from_iter(rusqlite_values.iter())) {
                    Ok(affected) => affected == 1,
                    Err(e) => {
                        eprintln!("Error updating video {id}: {e}");
                        false
                    }
                }
            }
            Err(_) => false,
        }
    }

    /// サムネイル生成完了時の内部更新
    pub fn update_thumbnail_fields(
        &self,
        id: i64,
        thumbnail_path: Option<&str>,
        chapters: Option<&[ChapterThumbnail]>,
    ) -> bool {
        let conn = match self.lock() {
            Ok(c) => c,
            Err(_) => return false,
        };
        let mut sets: Vec<&str> = Vec::new();
        if thumbnail_path.is_some() {
            sets.push("thumbnail_path = ?");
        }
        if chapters.is_some() {
            sets.push("chapter_thumbnails = ?");
        }
        if sets.is_empty() {
            return true;
        }
        let mut sql_values: Vec<Value> = Vec::new();
        if let Some(p) = thumbnail_path {
            sql_values.push(Value::Text(p.to_string()));
        }
        if let Some(c) = chapters {
            sql_values.push(Value::Text(
                serde_json::to_string(c).unwrap_or_else(|_| "[]".to_string()),
            ));
        }
        sql_values.push(Value::Text(now_iso()));
        sql_values.push(Value::Integer(id));
        let updated_idx = sql_values.len() - 1; // updated_at のプレースホルダ番号（1-indexed）
        let set_clause: Vec<String> = sets
            .iter()
            .enumerate()
            .map(|(i, s)| s.replace('?', &format!("?{}", i + 1)))
            .collect();
        let sql = format!(
            "UPDATE videos SET {}, updated_at = ?{} WHERE id = ?{}",
            set_clause.join(", "),
            updated_idx,
            updated_idx + 1
        );
        match conn.execute(&sql, rusqlite::params_from_iter(sql_values.iter())) {
            Ok(_) => true,
            Err(_) => false,
        }
    }

    /// 動画のパス表記を実ファイルの表記へ置き換える（Unicode 正規化形の揺れを修復）。
    pub fn update_video_path(&self, id: i64, new_path: &str) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE videos SET path = ?1, updated_at = ?2 WHERE id = ?3",
            params![new_path, now_iso(), id],
        )
        .map_err(|e| format!("動画パスの更新に失敗しました: {e}"))?;
        Ok(())
    }

    /// NFC 正規化したパスキーで動画を探す（表記揺れのフォールバック用）。
    pub fn find_video_id_by_path_key(&self, key: &str) -> Result<Option<(i64, String)>, String> {
        const PAGE_SIZE: i64 = 500;
        let mut after_id = 0i64;
        loop {
            let page = self.get_videos_for_scan_comparison_page(PAGE_SIZE, after_id)?;
            if page.is_empty() {
                break;
            }
            for video in &page {
                if crate::path_resolver::path_key(&video.path) == key {
                    return Ok(Some((video.id, video.path.clone())));
                }
            }
            after_id = page.last().unwrap().id;
            if (page.len() as i64) < PAGE_SIZE {
                break;
            }
        }
        Ok(None)
    }

    pub fn remove_video_by_path(&self, path: &str) -> bool {
        match self.lock() {
            Ok(conn) => conn
                .execute("DELETE FROM videos WHERE path = ?1", params![path])
                .map(|n| n == 1)
                .unwrap_or(false),
            Err(_) => false,
        }
    }

    pub fn delete_video_by_id(&self, id: i64) -> bool {
        match self.lock() {
            Ok(conn) => conn
                .execute("DELETE FROM videos WHERE id = ?1", params![id])
                .map(|n| n == 1)
                .unwrap_or(false),
            Err(_) => false,
        }
    }

    pub fn get_video_for_delete(
        &self,
        id: i64,
    ) -> Result<Option<(String, Option<String>, String)>, String> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT path, thumbnail_path, chapter_thumbnails FROM videos WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("動画の取得に失敗しました: {e}"))
    }

    pub fn video_count(&self) -> Result<i64, String> {
        let conn = self.lock()?;
        conn.query_row("SELECT COUNT(*) FROM videos WHERE hidden = 0", [], |row| {
            row.get(0)
        })
        .map_err(|e| format!("動画件数の取得に失敗しました: {e}"))
    }

    pub fn clear_video_hashes(&self, id: i64) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE videos SET partial_hash = NULL, file_hash = NULL, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), id],
        )
        .map_err(|e| format!("ハッシュの消去に失敗しました: {e}"))?;
        Ok(())
    }

    pub fn set_partial_hash(&self, id: i64, hash: &str) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE videos SET partial_hash = ?1, updated_at = ?2 WHERE id = ?3",
            params![hash, now_iso(), id],
        )
        .map_err(|e| format!("ハッシュの保存に失敗しました: {e}"))?;
        Ok(())
    }

    /// 変換後の新規レコードへ利用者属性を丸ごと引き継ぎ、元レコードを hidden にする。
    pub fn inherit_converted_video(&self, source_id: i64, converted_id: i64) -> Result<(), String> {
        if source_id == converted_id {
            return Err("変換元と変換先が同じ動画です".to_string());
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        let source: Option<(
            String,
            i64,
            Option<String>,
            String,
            Option<String>,
            i64,
            Option<String>,
            String,
            Option<String>,
            String,
            i64,
        )> = tx
            .query_row(
                "SELECT title, rating, description, added_at, watched_at, watch_position, \
                        thumbnail_path, chapter_thumbnails, original_path, path, hidden \
                 FROM videos WHERE id = ?1",
                params![source_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Value>(3)
                            .ok()
                            .and_then(|v| canonicalize_date_value(&v))
                            .unwrap_or_else(now_iso),
                        row.get::<_, Value>(4)
                            .ok()
                            .and_then(|v| canonicalize_date_value(&v)),
                        row.get::<_, i64>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, i64>(10)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        let Some(source) = source else {
            return Err("変換元の動画が見つかりません".to_string());
        };
        if source.10 != 0 {
            return Err("変換元の動画は既に一覧から除外されています".to_string());
        }
        let converted_exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM videos WHERE id = ?1)",
                params![converted_id],
                |row| row.get::<_, i64>(0).map(|v| v != 0),
            )
            .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        if !converted_exists {
            return Err("変換後の動画を登録できませんでした".to_string());
        }
        let mut tag_stmt = tx
            .prepare("SELECT tag_id FROM video_tags WHERE video_id = ?1 ORDER BY tag_id")
            .map_err(|e| e.to_string())?;
        let tag_ids: Vec<i64> = tag_stmt
            .query_map(params![source_id], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(tag_stmt);

        let now = now_iso();
        let original_path = source.8.clone().unwrap_or_else(|| source.9.clone());
        tx.execute(
            "UPDATE videos SET title = ?1, rating = ?2, description = ?3, added_at = ?4, \
                    watched_at = ?5, watch_position = ?6, thumbnail_path = ?7, \
                    chapter_thumbnails = ?8, file_hash = NULL, partial_hash = NULL, \
                    original_path = ?9, updated_at = ?10 \
             WHERE id = ?11",
            params![
                source.0,
                source.1,
                source.2,
                source.3,
                source.4,
                source.5,
                source.6,
                source.7,
                original_path,
                now,
                converted_id,
            ],
        )
        .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        tx.execute(
            "DELETE FROM video_tags WHERE video_id = ?1",
            params![converted_id],
        )
        .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        for tag_id in &tag_ids {
            tx.execute(
                "INSERT OR IGNORE INTO video_tags(video_id, tag_id) VALUES (?1, ?2)",
                params![converted_id, tag_id],
            )
            .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        }
        tx.execute(
            "UPDATE videos SET hidden = 1, updated_at = ?1 WHERE id = ?2",
            params![now_iso(), source_id],
        )
        .map_err(|e| format!("変換属性の引き継ぎに失敗しました: {e}"))?;
        tx.commit()
            .map_err(|e| format!("変換属性の引き継ぎを確定できません: {e}"))?;
        Ok(())
    }

    // ---- ページング取得（ID カーソル） ----

    fn scan_record(row: &rusqlite::Row<'_>) -> Result<VideoScanRecord, rusqlite::Error> {
        Ok(VideoScanRecord {
            id: row.get(0)?,
            path: row.get(1)?,
            filename: row.get(2)?,
            title: row.get(3)?,
            duration: row.get(4)?,
            size: row.get(5)?,
            width: row.get(6)?,
            height: row.get(7)?,
            fps: row.get(8)?,
            codec: row.get(9)?,
            modified_at: row
                .get::<_, Value>(10)
                .ok()
                .and_then(|v| canonicalize_date_value(&v))
                .unwrap_or_else(now_iso),
            thumbnail_path: row.get(11)?,
            chapter_thumbnails: safe_parse_chapter_thumbnails(&row.get::<_, String>(12)?),
        })
    }

    const SCAN_COLUMNS: &str = "id, path, filename, title, duration, size, width, height, \
        fps, codec, modified_at, thumbnail_path, chapter_thumbnails";

    pub fn get_videos_for_scan_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<VideoScanRecord>, String> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {} FROM videos \
             WHERE hidden = 0 AND (?1 = 0 OR id > ?1) ORDER BY id ASC LIMIT ?2",
            Self::SCAN_COLUMNS
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| Self::scan_record(row))
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn get_videos_for_scan_comparison_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<VideoScanComparisonRecord>, String> {
        let conn = self.lock()?;
        let sql =
            "SELECT id, path, title, duration, size, width, height, fps, codec, modified_at, \
                   thumbnail_path, chapter_thumbnails \
                   FROM videos WHERE (?1 = 0 OR id > ?1) ORDER BY id ASC LIMIT ?2";
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| {
                let chapter_raw: String = row.get(11).unwrap_or_default();
                Ok(VideoScanComparisonRecord {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    title: row.get(2)?,
                    duration: row.get(3)?,
                    size: row.get(4)?,
                    width: row.get(5)?,
                    height: row.get(6)?,
                    fps: row.get(7)?,
                    codec: row.get(8)?,
                    modified_at: row
                        .get::<_, Value>(9)
                        .ok()
                        .and_then(|v| canonicalize_date_value(&v))
                        .unwrap_or_else(now_iso),
                    thumbnail_path: row.get(10)?,
                    chapter_thumbnails: safe_parse_chapter_thumbnails(&chapter_raw),
                })
            })
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn get_videos_for_container_check(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<ContainerCheckRecord>, String> {
        let conn = self.lock()?;
        let sql = "SELECT id, path, filename, size, codec FROM videos \
                   WHERE hidden = 0 AND (?1 = 0 OR id > ?1) ORDER BY id ASC LIMIT ?2";
        let mut stmt = conn
            .prepare(sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| {
                Ok(ContainerCheckRecord {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    filename: row.get(2)?,
                    size: row.get(3)?,
                    codec: row.get(4)?,
                })
            })
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn get_videos_without_partial_hash_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<(i64, String)>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, path FROM videos \
                 WHERE hidden = 0 AND partial_hash IS NULL AND (?1 = 0 OR id > ?1) \
                 ORDER BY id ASC LIMIT ?2",
            )
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn count_without_partial_hash(&self) -> Result<i64, String> {
        let conn = self.lock()?;
        conn.query_row(
            "SELECT COUNT(*) FROM videos WHERE hidden = 0 AND partial_hash IS NULL",
            [],
            |row| row.get(0),
        )
        .map_err(|e| format!("動画件数の取得に失敗しました: {e}"))
    }

    pub fn get_videos_for_duplicate_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<DuplicateDetectionRecord>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, path, filename, size, width, height, duration, partial_hash, \
                        thumbnail_path FROM videos \
                 WHERE hidden = 0 AND partial_hash IS NOT NULL AND (?1 = 0 OR id > ?1) \
                 ORDER BY id ASC LIMIT ?2",
            )
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| {
                Ok(DuplicateDetectionRecord {
                    id: row.get(0)?,
                    path: row.get(1)?,
                    filename: row.get(2)?,
                    size: row.get(3)?,
                    width: row.get(4)?,
                    height: row.get(5)?,
                    duration: row.get(6)?,
                    partial_hash: row.get(7)?,
                    thumbnail_path: row.get(8)?,
                })
            })
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn get_thumbnail_references_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<(i64, Option<String>, String)>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, thumbnail_path, chapter_thumbnails FROM videos \
                 WHERE (?1 = 0 OR id > ?1) ORDER BY id ASC LIMIT ?2",
            )
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    /// サムネイル不足（メイン無し／チャプター5枚未満）を ID カーソルでページング取得する。
    pub fn get_videos_without_thumbnails_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<ThumbnailGenerationRecord>, String> {
        if limit <= 0 {
            return Ok(Vec::new());
        }
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, path, filename, duration, thumbnail_path, chapter_thumbnails \
                 FROM videos WHERE hidden = 0 AND (?1 = 0 OR id > ?1) \
                 ORDER BY id ASC LIMIT ?2",
            )
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        // 500 行ずつ読みながら不足分を集める（生成中に不足が解消する一覧でも二重取得しない）
        let mut results: Vec<ThumbnailGenerationRecord> = Vec::new();
        let mut cursor = after_id;
        loop {
            let mut inner = stmt
                .query(params![cursor, 500_i64])
                .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
            let mut page_len = 0usize;
            while let Some(row) = inner
                .next()
                .map_err(|e| format!("動画の取得に失敗しました: {e}"))?
            {
                page_len += 1;
                let err = |e: rusqlite::Error| format!("動画の取得に失敗しました: {e}");
                let id: i64 = row.get(0).map_err(err)?;
                let thumb: Option<String> = row.get(4).map_err(err)?;
                let chapters: String = row.get(5).map_err(err)?;
                cursor = id;
                if needs_thumbnails(thumb.as_deref(), &chapters) {
                    results.push(ThumbnailGenerationRecord {
                        id,
                        path: row.get(1).map_err(err)?,
                        filename: row.get(2).map_err(err)?,
                        duration: row.get(3).map_err(err)?,
                    });
                    if results.len() as i64 >= limit {
                        break;
                    }
                }
            }
            if page_len < 500 || results.len() as i64 >= limit {
                break;
            }
        }
        Ok(results)
    }

    pub fn get_videos_without_thumbnails_count(&self) -> Result<i64, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT thumbnail_path, chapter_thumbnails FROM videos \
                 WHERE hidden = 0 ORDER BY id ASC",
            )
            .map_err(|e| format!("動画件数の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| format!("動画件数の取得に失敗しました: {e}"))?;
        let mut count = 0i64;
        for row in rows {
            let (thumb, chapters) =
                row.map_err(|e| format!("動画件数の取得に失敗しました: {e}"))?;
            if needs_thumbnails(thumb.as_deref(), &chapters) {
                count += 1;
            }
        }
        Ok(count)
    }

    /// 起動時の自動補完の対象条件。
    /// チャプター欠落は「生成を試みても作れない動画（破損など）」が含まれるため、
    /// ここでは対象にしない（毎回リトライし続けてしまう）。
    /// チャプターの補完は明示的な「サムネイル生成」操作（needs_thumbnails）で行う。
    const INCOMPLETE_CONDITION: &str = "(thumbnail_path IS NULL OR thumbnail_path = '')";

    pub fn get_incomplete_thumbnails_count(&self) -> Result<i64, String> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT COUNT(*) FROM videos WHERE hidden = 0 AND {}",
            Self::INCOMPLETE_CONDITION
        );
        conn.query_row(&sql, [], |row| row.get(0))
            .map_err(|e| format!("動画件数の取得に失敗しました: {e}"))
    }

    pub fn get_incomplete_thumbnails_page(
        &self,
        limit: i64,
        after_id: i64,
    ) -> Result<Vec<VideoScanRecord>, String> {
        let conn = self.lock()?;
        let sql = format!(
            "SELECT {} FROM videos \
             WHERE hidden = 0 AND (?1 = 0 OR id > ?1) AND {} \
             ORDER BY id ASC LIMIT ?2",
            Self::SCAN_COLUMNS,
            Self::INCOMPLETE_CONDITION
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map(params![after_id, limit], |row| Self::scan_record(row))
            .map_err(|e| format!("動画の取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("動画の取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    pub fn has_video_updates(&self, last_check_time_ms: i64) -> Result<bool, String> {
        let conn = self.lock()?;
        let check_time = millis_to_iso(last_check_time_ms);
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM videos WHERE hidden = 0 \
             AND (updated_at > ?1 OR added_at > ?1))",
            params![check_time],
            |row| row.get::<_, i64>(0).map(|v| v != 0),
        )
        .map_err(|e| format!("更新チェックに失敗しました: {e}"))
    }

    // ---- ディレクトリ ----

    pub fn add_directory(&self, directory_path: &str) -> Result<i64, String> {
        let conn = self.lock()?;
        let name = Path::new(directory_path)
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| directory_path.to_string());
        let existing_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM directories WHERE path = ?1 ORDER BY id ASC LIMIT 1",
                params![directory_path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("ディレクトリの登録に失敗しました: {e}"))?;
        if let Some(id) = existing_id {
            return Ok(id);
        }
        conn.execute(
            "INSERT INTO directories(path, name, added_at) VALUES (?1, ?2, ?3)",
            params![directory_path, name, now_iso()],
        )
        .map_err(|e| format!("ディレクトリの登録に失敗しました: {e}"))?;
        Ok(conn.last_insert_rowid())
    }

    pub fn get_directories(&self) -> Result<Vec<Directory>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare("SELECT id, path, name, added_at FROM directories ORDER BY name ASC")
            .map_err(|e| format!("ディレクトリの取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Directory {
                    id: Some(row.get(0)?),
                    path: row.get(1)?,
                    name: row.get(2)?,
                    added_at: row
                        .get::<_, Value>(3)
                        .ok()
                        .and_then(|v| canonicalize_date_value(&v))
                        .unwrap_or_else(now_iso),
                })
            })
            .map_err(|e| format!("ディレクトリの取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("ディレクトリの取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    /// ディレクトリ登録解除。配下の Video（孤立レコード）も同一トランザクションで削除し、
    /// アプリ生成物（サムネイル）のみベストエフォートで削除する。元動画ファイルには触れない。
    /// 指定ディレクトリ配下（自身を含む）の動画レコードとサムネイルを削除し、
    /// 削除した動画パス一覧を返す（監視中にサブフォルダが削除されたとき用）。
    pub fn remove_videos_under_directory(
        &self,
        directory_path: &str,
    ) -> Result<Vec<String>, String> {
        let mut conn = self.lock()?;
        let targets = collect_video_delete_targets(&conn, directory_path)?;
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let tx = conn
            .transaction()
            .map_err(|e| format!("動画の削除に失敗しました: {e}"))?;
        for (id, _, _, _) in &targets {
            tx.execute("DELETE FROM videos WHERE id = ?1", params![id])
                .map_err(|e| format!("動画の削除に失敗しました: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("動画の削除を確定できません: {e}"))?;
        drop(conn);
        remove_thumbnail_files(&targets);
        Ok(targets.into_iter().map(|(_, path, _, _)| path).collect())
    }

    pub fn remove_directory(&self, directory_path: &str) -> Result<bool, String> {
        let targets = {
            let conn = self.lock()?;
            let dir_exists: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM directories WHERE path = ?1)",
                    params![directory_path],
                    |row| row.get::<_, i64>(0).map(|v| v != 0),
                )
                .map_err(|e| format!("ディレクトリの削除に失敗しました: {e}"))?;
            if !dir_exists {
                return Ok(false);
            }
            collect_video_delete_targets(&conn, directory_path)?
        };
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("ディレクトリの削除に失敗しました: {e}"))?;
        for (id, _, _, _) in &targets {
            tx.execute("DELETE FROM videos WHERE id = ?1", params![id])
                .map_err(|e| format!("ディレクトリの削除に失敗しました: {e}"))?;
        }
        let deleted = tx
            .execute(
                "DELETE FROM directories WHERE path = ?1",
                params![directory_path],
            )
            .map_err(|e| format!("ディレクトリの削除に失敗しました: {e}"))?;
        tx.commit()
            .map_err(|e| format!("ディレクトリの削除を確定できません: {e}"))?;
        drop(conn);
        // DB の削除が確定してからサムネイルを削除する
        // （トランザクション失敗時にサムネイルだけ消えるのを防ぐ）
        remove_thumbnail_files(&targets);
        Ok(deleted == 1)
    }

    // ---- タグ ----

    pub fn get_tags(&self) -> Result<Vec<Tag>, String> {
        let conn = self.lock()?;
        let mut stmt = conn
            .prepare(
                "SELECT t.id, t.name, t.color, \
                        (SELECT COUNT(*) FROM video_tags vt \
                         JOIN videos v ON v.id = vt.video_id \
                         WHERE vt.tag_id = t.id AND v.hidden = 0) AS cnt \
                 FROM tags t ORDER BY t.name ASC",
            )
            .map_err(|e| format!("タグの取得に失敗しました: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Tag {
                    id: Some(row.get(0)?),
                    name: row.get(1)?,
                    color: row.get(2)?,
                    count: Some(row.get(3)?),
                })
            })
            .map_err(|e| format!("タグの取得に失敗しました: {e}"))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| format!("タグの取得に失敗しました: {e}"))?);
        }
        Ok(out)
    }

    fn ensure_tag(tx: &rusqlite::Transaction<'_>, name: &str) -> Result<i64, String> {
        let existing_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM tags WHERE name = ?1 ORDER BY id ASC LIMIT 1",
                params![name],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("タグの作成に失敗しました: {e}"))?;
        if let Some(id) = existing_id {
            return Ok(id);
        }
        tx.execute(
            "INSERT INTO tags(name, color, created_at) VALUES (?1, '#007AFF', ?2)",
            params![name, now_iso()],
        )
        .map_err(|e| format!("タグの作成に失敗しました: {e}"))?;
        Ok(tx.last_insert_rowid())
    }

    pub fn add_tag_to_video(&self, video_id: i64, tag_name: &str) -> bool {
        let mut conn = match self.lock() {
            Ok(c) => c,
            Err(_) => return false,
        };
        let tx = match conn.transaction() {
            Ok(tx) => tx,
            Err(_) => return false,
        };
        let tag_id = match Self::ensure_tag(&tx, tag_name) {
            Ok(id) => id,
            Err(_) => return false,
        };
        let result = tx.execute(
            "INSERT OR IGNORE INTO video_tags(video_id, tag_id) VALUES (?1, ?2)",
            params![video_id, tag_id],
        );
        match result {
            Ok(_) => tx.commit().is_ok(),
            Err(_) => false,
        }
    }

    pub fn remove_tag_from_video(&self, video_id: i64, tag_name: &str) -> bool {
        let conn = match self.lock() {
            Ok(c) => c,
            Err(_) => return false,
        };
        let tag_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM tags WHERE name = ?1",
                params![tag_name],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        let Some(tag_id) = tag_id else {
            return false;
        };
        conn.execute(
            "DELETE FROM video_tags WHERE video_id = ?1 AND tag_id = ?2",
            params![video_id, tag_id],
        )
        .map(|n| n == 1)
        .unwrap_or(false)
    }

    pub fn add_tags_to_videos(
        &self,
        video_ids: &[i64],
        tag_names: &[String],
    ) -> Result<i64, String> {
        let mut ids: Vec<i64> = video_ids.to_vec();
        ids.sort();
        ids.dedup();
        let mut names: Vec<String> = tag_names
            .iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();
        names.sort();
        names.dedup();
        if ids.is_empty() || names.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("タグの一括追加に失敗しました: {e}"))?;
        let mut tag_ids = Vec::new();
        for name in &names {
            tag_ids.push(Self::ensure_tag(&tx, name)?);
        }
        let mut affected = 0i64;
        for video_id in &ids {
            for tag_id in &tag_ids {
                affected += tx
                    .execute(
                        "INSERT OR IGNORE INTO video_tags(video_id, tag_id) VALUES (?1, ?2)",
                        params![video_id, tag_id],
                    )
                    .map_err(|e| format!("タグの一括追加に失敗しました: {e}"))?
                    as i64;
            }
        }
        tx.commit()
            .map_err(|e| format!("タグの一括追加を確定できません: {e}"))?;
        Ok(affected)
    }

    pub fn remove_tags_from_videos(
        &self,
        video_ids: &[i64],
        tag_names: &[String],
    ) -> Result<i64, String> {
        let mut ids: Vec<i64> = video_ids.to_vec();
        ids.sort();
        ids.dedup();
        let mut names: Vec<String> = tag_names
            .iter()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .collect();
        names.sort();
        names.dedup();
        if ids.is_empty() || names.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("タグの一括削除に失敗しました: {e}"))?;
        let mut tag_ids: Vec<i64> = Vec::new();
        for name in &names {
            if let Some(id) = tx
                .query_row(
                    "SELECT id FROM tags WHERE name = ?1",
                    params![name],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|e| format!("タグの一括削除に失敗しました: {e}"))?
            {
                tag_ids.push(id);
            }
        }
        let mut affected = 0i64;
        for video_id in &ids {
            for tag_id in &tag_ids {
                affected += tx
                    .execute(
                        "DELETE FROM video_tags WHERE video_id = ?1 AND tag_id = ?2",
                        params![video_id, tag_id],
                    )
                    .map_err(|e| format!("タグの一括削除に失敗しました: {e}"))?
                    as i64;
            }
        }
        tx.commit()
            .map_err(|e| format!("タグの一括削除を確定できません: {e}"))?;
        Ok(affected)
    }

    pub fn apply_bulk_tag_changes(
        &self,
        changes: &[crate::models::BulkTagChange],
    ) -> Result<i64, String> {
        let normalized: Vec<&crate::models::BulkTagChange> = changes
            .iter()
            .filter(|c| {
                (c.action == "add" || c.action == "remove") && !c.tag_name.trim().is_empty()
            })
            .collect();
        if normalized.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock()?;
        let tx = conn
            .transaction()
            .map_err(|e| format!("一括タグ操作に失敗しました: {e}"))?;
        let mut affected = 0i64;
        // add を先に処理（タグ作成を含む）。同一ペアの重複は INSERT OR IGNORE で吸収。
        let mut seen_add: HashSet<(i64, String)> = HashSet::new();
        for change in &normalized {
            if change.action != "add" {
                continue;
            }
            let name = change.tag_name.trim().to_string();
            if !seen_add.insert((change.video_id, name.clone())) {
                continue;
            }
            let tag_id = Self::ensure_tag(&tx, &name)?;
            affected +=
                tx.execute(
                    "INSERT OR IGNORE INTO video_tags(video_id, tag_id) VALUES (?1, ?2)",
                    params![change.video_id, tag_id],
                )
                .map_err(|e| format!("一括タグ操作に失敗しました: {e}"))? as i64;
        }
        for change in &normalized {
            if change.action != "remove" {
                continue;
            }
            let name = change.tag_name.trim();
            let tag_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM tags WHERE name = ?1",
                    params![name],
                    |row| row.get::<_, i64>(0),
                )
                .optional()
                .map_err(|e| format!("一括タグ操作に失敗しました: {e}"))?;
            if let Some(tag_id) = tag_id {
                affected += tx
                    .execute(
                        "DELETE FROM video_tags WHERE video_id = ?1 AND tag_id = ?2",
                        params![change.video_id, tag_id],
                    )
                    .map_err(|e| format!("一括タグ操作に失敗しました: {e}"))?
                    as i64;
            }
        }
        tx.commit()
            .map_err(|e| format!("一括タグ操作を確定できません: {e}"))?;
        Ok(affected)
    }

    pub fn delete_tag(&self, tag_name: &str) -> bool {
        match self.lock() {
            Ok(conn) => conn
                .execute("DELETE FROM tags WHERE name = ?1", params![tag_name])
                .map(|n| n == 1)
                .unwrap_or(false),
            Err(_) => false,
        }
    }

    pub fn update_tag(&self, old_name: &str, new_name: &str) -> bool {
        match self.lock() {
            Ok(conn) => conn
                .execute(
                    "UPDATE tags SET name = ?1 WHERE name = ?2",
                    params![new_name, old_name],
                )
                .map(|n| n == 1)
                .unwrap_or(false),
            Err(_) => false,
        }
    }
}

fn ensure_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS videos (\
            id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, \
            path TEXT NOT NULL, \
            filename TEXT NOT NULL, \
            title TEXT NOT NULL, \
            duration INTEGER NOT NULL DEFAULT 0, \
            size BIGINT NOT NULL DEFAULT 0, \
            width INTEGER NOT NULL DEFAULT 0, \
            height INTEGER NOT NULL DEFAULT 0, \
            fps INTEGER NOT NULL DEFAULT 0, \
            codec TEXT NOT NULL DEFAULT '', \
            bitrate INTEGER NOT NULL DEFAULT 0, \
            rating INTEGER NOT NULL DEFAULT 0, \
            thumbnail_path TEXT, \
            chapter_thumbnails TEXT NOT NULL DEFAULT '[]', \
            description TEXT, \
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, \
            modified_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, \
            added_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, \
            updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP, \
            file_hash TEXT, \
            partial_hash TEXT, \
            watched_at DATETIME, \
            watch_position INTEGER NOT NULL DEFAULT 0, \
            hidden BOOLEAN NOT NULL DEFAULT false, \
            original_path TEXT\
        );\
        CREATE TABLE IF NOT EXISTS directories (\
            id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, \
            path TEXT NOT NULL, \
            name TEXT NOT NULL, \
            added_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP\
        );\
        CREATE TABLE IF NOT EXISTS tags (\
            id INTEGER NOT NULL PRIMARY KEY AUTOINCREMENT, \
            name TEXT NOT NULL, \
            color TEXT NOT NULL DEFAULT '#007AFF', \
            created_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP\
        );\
        CREATE TABLE IF NOT EXISTS video_tags (\
            video_id INTEGER NOT NULL, \
            tag_id INTEGER NOT NULL, \
            PRIMARY KEY (video_id, tag_id), \
            CONSTRAINT video_tags_tag_id_fkey FOREIGN KEY (tag_id) REFERENCES tags(id) ON DELETE CASCADE ON UPDATE CASCADE, \
            CONSTRAINT video_tags_video_id_fkey FOREIGN KEY (video_id) REFERENCES videos(id) ON DELETE CASCADE ON UPDATE CASCADE\
        );",
    )
    .map_err(|e| format!("データベースのテーブル作成に失敗しました: {e}"))?;

    // 旧 DB に欠けているカラムを追加する
    let mut stmt = conn
        .prepare("PRAGMA table_info(videos)")
        .map_err(|e| format!("データベースの確認に失敗しました: {e}"))?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("データベースの確認に失敗しました: {e}"))?;
    let mut columns: HashSet<String> = HashSet::new();
    for row in rows {
        columns.insert(row.map_err(|e| e.to_string())?);
    }
    drop(stmt);
    let missing: [(&str, &str); 6] = [
        ("file_hash", "TEXT"),
        ("partial_hash", "TEXT"),
        ("watched_at", "DATETIME"),
        ("watch_position", "INTEGER NOT NULL DEFAULT 0"),
        ("hidden", "BOOLEAN NOT NULL DEFAULT false"),
        ("original_path", "TEXT"),
    ];
    for (name, ddl) in missing {
        if !columns.contains(name) {
            conn.execute_batch(&format!("ALTER TABLE videos ADD COLUMN {name} {ddl}"))
                .map_err(|e| format!("データベースのカラム追加に失敗しました: {e}"))?;
        }
    }

    // インデックス（Prisma 時代と同名。旧 DB に重複データがあると UNIQUE 作成に失敗し得るため、
    // 失敗しても起動は続ける。登録系の処理は一意インデックスに依存しないよう実装している）
    for index_sql in [
        "CREATE UNIQUE INDEX IF NOT EXISTS videos_path_key ON videos(path)",
        "CREATE UNIQUE INDEX IF NOT EXISTS directories_path_key ON directories(path)",
        "CREATE UNIQUE INDEX IF NOT EXISTS tags_name_key ON tags(name)",
        "CREATE INDEX IF NOT EXISTS videos_updated_at_idx ON videos(updated_at)",
        "CREATE INDEX IF NOT EXISTS videos_added_at_idx ON videos(added_at)",
        "CREATE INDEX IF NOT EXISTS videos_thumbnail_path_idx ON videos(thumbnail_path)",
        "CREATE INDEX IF NOT EXISTS videos_created_at_idx ON videos(created_at)",
        "CREATE INDEX IF NOT EXISTS videos_modified_at_idx ON videos(modified_at)",
        "CREATE INDEX IF NOT EXISTS videos_file_hash_idx ON videos(file_hash)",
        "CREATE INDEX IF NOT EXISTS videos_partial_hash_idx ON videos(partial_hash)",
        "CREATE INDEX IF NOT EXISTS videos_rating_idx ON videos(rating)",
        "CREATE INDEX IF NOT EXISTS videos_duration_idx ON videos(duration)",
        "CREATE INDEX IF NOT EXISTS videos_size_idx ON videos(size)",
        "CREATE INDEX IF NOT EXISTS videos_hidden_idx ON videos(hidden)",
        "CREATE INDEX IF NOT EXISTS videos_original_path_idx ON videos(original_path)",
        "CREATE INDEX IF NOT EXISTS video_tags_tag_id_idx ON video_tags(tag_id)",
    ] {
        if let Err(error) = conn.execute_batch(index_sql) {
            if index_sql.contains("UNIQUE") {
                eprintln!("Warning: failed to create unique index ({index_sql}): {error}");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::BulkTagChange;

    fn test_db() -> (Db, std::path::PathBuf) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "movie-library-db-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        (Db::open(&path).unwrap(), dir)
    }

    fn sample_video(path: &str) -> VideoCreateData {
        VideoCreateData {
            path: path.to_string(),
            filename: Path::new(path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string(),
            title: None,
            duration: Some(60),
            size: Some(1024),
            width: Some(1920),
            height: Some(1080),
            fps: Some(30),
            codec: Some("h264".to_string()),
            bitrate: Some(1500),
            created_at: Some("2025-01-01T00:00:00.000Z".to_string()),
            modified_at: Some("2025-01-01T00:00:00.000Z".to_string()),
            thumbnail_path: None,
            chapter_thumbnails: None,
        }
    }

    #[test]
    fn add_and_get_video_with_tags() {
        let (db, dir) = test_db();
        let id = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        assert!(id > 0);
        // upsert: 同じ path の再登録で同じ id が返る
        let id2 = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        assert_eq!(id, id2);
        assert!(db.add_tag_to_video(id, "お気に入り"));
        let video = db.get_video(id).unwrap().unwrap();
        assert_eq!(
            video.tags.as_ref().unwrap(),
            &vec!["お気に入り".to_string()]
        );
        assert_eq!(video.internal_playable, Some(true));
        assert_eq!(db.video_count().unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_video_fields_and_clear_watched() {
        let (db, dir) = test_db();
        let id = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        assert!(db.update_video(
            id,
            &serde_json::json!({"title": "新しいタイトル", "rating": 4, "watchedAt": "2026-01-02T00:00:00.000Z", "watchPosition": 42})
        ));
        let video = db.get_video(id).unwrap().unwrap();
        assert_eq!(video.title, "新しいタイトル");
        assert_eq!(video.rating, Some(4));
        assert_eq!(
            video.watched_at.as_deref(),
            Some("2026-01-02T00:00:00.000Z")
        );
        assert!(db.update_video(id, &serde_json::json!({"watchedAt": null})));
        let video = db.get_video(id).unwrap().unwrap();
        assert_eq!(video.watched_at, None);
        // フィールドが無い更新は成功扱い
        assert!(db.update_video(id, &serde_json::json!({})));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_tag_changes_and_directory_removal() {
        let (db, dir) = test_db();
        let id1 = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        let id2 = db.add_video(&sample_video("/lib/sub/b.mp4")).unwrap();
        let affected = db
            .apply_bulk_tag_changes(&[
                BulkTagChange {
                    action: "add".to_string(),
                    video_id: id1,
                    tag_name: "X".to_string(),
                },
                BulkTagChange {
                    action: "add".to_string(),
                    video_id: id2,
                    tag_name: "X".to_string(),
                },
            ])
            .unwrap();
        assert_eq!(affected, 2);
        let tags = db.get_tags().unwrap();
        assert_eq!(tags[0].count, Some(2));

        db.add_directory("/lib").unwrap();
        assert!(db.remove_directory("/lib").unwrap());
        assert_eq!(db.video_count().unwrap(), 0);
        assert!(db.get_directories().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scan_comparison_page_includes_thumbnails() {
        let (db, dir) = test_db();
        let id = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        let chapters = vec![ChapterThumbnail {
            path: "/thumbs/a_chapter_0.jpg".to_string(),
            timestamp: 12.0,
            index: Some(0),
        }];
        assert!(db.update_thumbnail_fields(id, Some("/thumbs/a_main.jpg"), Some(&chapters)));
        let page = db.get_videos_for_scan_comparison_page(10, 0).unwrap();
        assert_eq!(page.len(), 1);
        assert_eq!(
            page[0].thumbnail_path.as_deref(),
            Some("/thumbs/a_main.jpg")
        );
        assert_eq!(page[0].chapter_thumbnails.len(), 1);
        assert_eq!(
            page[0].chapter_thumbnails[0].path,
            "/thumbs/a_chapter_0.jpg"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn canonicalize_mixed_date_formats() {
        assert_eq!(
            canonicalize_date_value(&Value::Integer(1769955529729)).as_deref(),
            Some("2026-02-01T14:18:49.729Z")
        );
        assert_eq!(
            canonicalize_date_value(&Value::Text("2023-12-02 12:10:00".to_string())).as_deref(),
            Some("2023-12-02T12:10:00.000Z")
        );
        assert_eq!(
            canonicalize_date_value(&Value::Text("2023-12-02T12:10:00.000Z".to_string()))
                .as_deref(),
            Some("2023-12-02T12:10:00.000Z")
        );
    }

    #[test]
    fn backup_to_writes_consistent_database_and_overwrites_existing_target() {
        let (db, dir) = test_db();
        db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        let target = dir.join("backup.db");
        // 既存ファイルがある状態でも上書きできること
        std::fs::write(&target, b"old").unwrap();
        db.backup_to(&target.to_string_lossy()).unwrap();

        let conn = rusqlite::Connection::open(&target).unwrap();
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM videos", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_succeed_even_when_unique_indexes_are_missing() {
        let (db, dir) = test_db();
        {
            let conn = db.lock().unwrap();
            conn.execute_batch(
                "DROP INDEX IF EXISTS videos_path_key;\
                 DROP INDEX IF EXISTS directories_path_key;\
                 DROP INDEX IF EXISTS tags_name_key;",
            )
            .unwrap();
        }
        let id1 = db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        let mut updated = sample_video("/lib/a.mp4");
        updated.title = Some("更新後".to_string());
        let id2 = db.add_video(&updated).unwrap();
        assert_eq!(id1, id2);
        assert_eq!(db.get_video(id1).unwrap().unwrap().title, "更新後");

        let dir_id1 = db.add_directory("/lib").unwrap();
        let dir_id2 = db.add_directory("/lib").unwrap();
        assert_eq!(dir_id1, dir_id2);

        assert!(db.add_tag_to_video(id1, "タグ"));
        assert!(db.add_tag_to_video(id1, "タグ"));
        assert_eq!(db.get_tags().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removes_videos_under_a_subdirectory_only() {
        let (db, dir) = test_db();
        let keep = db.add_video(&sample_video("/lib/keep.mp4")).unwrap();
        db.add_video(&sample_video("/lib/sub/delete.mp4")).unwrap();
        db.add_video(&sample_video("/lib/sub2/also-keep.mp4"))
            .unwrap();
        let removed = db.remove_videos_under_directory("/lib/sub").unwrap();
        assert_eq!(removed, vec!["/lib/sub/delete.mp4".to_string()]);
        assert!(db.get_video(keep).unwrap().is_some());
        assert_eq!(db.video_count().unwrap(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn has_video_updates_after_insert() {
        let (db, dir) = test_db();
        assert!(!db.has_video_updates(0).unwrap() || db.video_count().unwrap() == 0);
        db.add_video(&sample_video("/lib/a.mp4")).unwrap();
        assert!(db.has_video_updates(0).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
