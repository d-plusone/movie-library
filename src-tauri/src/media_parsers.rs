//! ffprobe 出力のパース用純粋関数群。
//! 旧 src/utils/media-parsers.ts の移植。

use serde_json::Value;

/// ffprobe のフレームレート表現（例: "30000/1001", "29.97"）を fps 数値へ変換する。
/// パースできない場合は 0。小数第 2 位で丸める。
pub fn parse_frame_rate(frame_rate: Option<&str>) -> f64 {
    let Some(frame_rate) = frame_rate else {
        return 0.0;
    };
    if frame_rate.is_empty() {
        return 0.0;
    }
    if let Some((num, den)) = frame_rate.split_once('/') {
        let numerator: f64 = match num.trim().parse() {
            Ok(v) => v,
            Err(_) => return 0.0,
        };
        let denominator: f64 = match den.trim().parse() {
            Ok(v) => v,
            Err(_) => return 0.0,
        };
        if denominator == 0.0 {
            return 0.0;
        }
        let fps = numerator / denominator;
        if fps.is_nan() {
            return 0.0;
        }
        return (fps * 100.0).round() / 100.0;
    }
    match frame_rate.trim().parse::<f64>() {
        Ok(fps) if !fps.is_nan() => fps,
        _ => 0.0,
    }
}

/// 数値または文字列の Value を f64 へ変換する（失敗時は None）
pub fn value_as_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// duration 表現（数値または文字列）を秒数の数値へ変換する。失敗時は 0。
pub fn parse_duration_value(duration: Option<&Value>) -> f64 {
    match duration {
        Some(v) => value_as_f64(v).unwrap_or(0.0),
        None => 0.0,
    }
}

/// bitrate 表現（数値または文字列）を整数へ変換する。失敗時は 0。
pub fn parse_bitrate_value(bitrate: Option<&Value>) -> i64 {
    match bitrate {
        Some(v) => value_as_f64(v).map(|f| f as i64).unwrap_or(0),
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_frame_rates() {
        let cases = [
            ("30000/1001", 29.97),
            ("24000/1001", 23.98),
            ("30/1", 30.0),
            ("25/1", 25.0),
            ("29.97", 29.97),
            ("60", 60.0),
        ];
        for (input, expected) in cases {
            assert_eq!(parse_frame_rate(Some(input)), expected, "input={input}");
        }
        assert_eq!(parse_frame_rate(Some("30/0")), 0.0);
        assert_eq!(parse_frame_rate(Some("")), 0.0);
        assert_eq!(parse_frame_rate(None), 0.0);
        assert_eq!(parse_frame_rate(Some("abc")), 0.0);
    }

    #[test]
    fn parses_duration_and_bitrate_values() {
        assert_eq!(parse_duration_value(Some(&json!(12.5))), 12.5);
        assert_eq!(parse_duration_value(Some(&json!("12.5"))), 12.5);
        assert_eq!(parse_duration_value(None), 0.0);
        assert_eq!(parse_bitrate_value(Some(&json!(1500000))), 1500000);
        assert_eq!(parse_bitrate_value(Some(&json!("1500000"))), 1500000);
        assert_eq!(parse_bitrate_value(None), 0);
    }
}
