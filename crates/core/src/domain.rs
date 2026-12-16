//! Core domain utilities and strict leak-proof DTOs for `postiz-my`.
//!
//! - IANA timezone validation & DST-safe recurring schedule calculation (`chrono-tz`)
//! - Next available posting-time slot calculation
//! - Template variable interpolation & UTM parameter appending
//! - RFC-4180 CSV parser/validator for bulk post import + CSV exporters
//! - RSS 2.0 & Atom feed XML parser (`quick-xml`)
//! - Strict response DTOs structurally incapable of serializing encrypted tokens or hashes

use crate::ports::{AppError, DbRow};
use crate::security::strip_dangerous_html;
use chrono::{
    DateTime, Datelike, Duration, Months, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc,
};
use chrono_tz::Tz;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use url::Url;

/// Validate an IANA timezone name (e.g., `"UTC"`, `"America/New_York"`, `"Asia/Kuala_Lumpur"`).
pub fn validate_timezone(tz_name: &str) -> Result<Tz, AppError> {
    tz_name
        .trim()
        .parse::<Tz>()
        .map_err(|_| AppError::BadRequest(format!("Invalid IANA timezone '{tz_name}'")))
}

/// Parse an ISO-8601 / RFC-3339 timestamp string into UTC `DateTime<Utc>`.
pub fn parse_rfc3339_utc(s: &str) -> Result<DateTime<Utc>, AppError> {
    let trimmed = s.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.with_timezone(&Utc));
    }
    // Also accept "YYYY-MM-DD HH:MM:SS" or "YYYY-MM-DDTHH:MM" as UTC
    for fmt in [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, fmt) {
            return Ok(Utc.from_utc_datetime(&ndt));
        }
    }
    Err(AppError::BadRequest(format!(
        "Invalid timestamp '{s}'; expected ISO-8601 / RFC-3339"
    )))
}

/// Format a `DateTime<Utc>` in the schema's canonical UTC string format (`YYYY-MM-DDTHH:MM:SS.sssZ`).
pub fn format_rfc3339_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// Format a Unix timestamp in seconds as canonical UTC string.
pub fn unix_to_rfc3339(unix_secs: i64) -> String {
    let dt = DateTime::from_timestamp(unix_secs, 0)
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap());
    format_rfc3339_utc(dt)
}

/// Resolve a local wall-clock `NaiveDateTime` in `tz`, handling DST gaps (spring forward)
/// and folds (fall back) deterministically without panicking.
fn resolve_local_in_tz(tz: Tz, ndt: NaiveDateTime) -> DateTime<Utc> {
    match tz.from_local_datetime(&ndt) {
        chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
        chrono::LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
        chrono::LocalResult::None => {
            // Wall-clock time fell into a DST spring-forward gap; shift forward by 1 hour.
            let shifted = ndt + Duration::hours(1);
            match tz.from_local_datetime(&shifted) {
                chrono::LocalResult::Single(dt) => dt.with_timezone(&Utc),
                chrono::LocalResult::Ambiguous(earliest, _) => earliest.with_timezone(&Utc),
                chrono::LocalResult::None => Utc.from_utc_datetime(&shifted),
            }
        }
    }
}

/// Validate a recurrence rule string (`NONE`, `DAILY`, `WEEKLY`, `MONTHLY`,
/// `EVERY_N_DAYS:N`, `RRULE:FREQ=...`, or bare `FREQ=...`).
pub fn validate_recurrence_rule(rule: &str) -> Result<(), AppError> {
    let trimmed = rule.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NONE") {
        return Ok(());
    }
    let _ = next_occurrence("2025-01-01T12:00:00.000Z", "UTC", trimmed)?;
    Ok(())
}

/// Calculate the next DST-safe occurrence in UTC given `publish_at_utc`, an IANA timezone,
/// and a recurrence rule:
/// - `DAILY`
/// - `WEEKLY`
/// - `MONTHLY`
/// - `EVERY_N_DAYS:N`
/// - `RRULE:FREQ=DAILY|WEEKLY|MONTHLY;INTERVAL=N` (or bare `FREQ=DAILY|WEEKLY|MONTHLY;INTERVAL=N`)
pub fn next_occurrence(
    publish_at_utc: &str,
    timezone_name: &str,
    recurrence_rule: &str,
) -> Result<Option<String>, AppError> {
    let rule = recurrence_rule.trim();
    if rule.is_empty() || rule.eq_ignore_ascii_case("NONE") {
        return Ok(None);
    }

    let tz = validate_timezone(timezone_name)?;
    let current_utc = parse_rfc3339_utc(publish_at_utc)?;
    let local = current_utc.with_timezone(&tz);
    let local_naive = local.naive_local();

    let upper = rule.to_ascii_uppercase();
    let (freq, interval): (&str, u32) = if upper == "DAILY" {
        ("DAILY", 1)
    } else if upper == "WEEKLY" {
        ("WEEKLY", 1)
    } else if upper == "MONTHLY" {
        ("MONTHLY", 1)
    } else if let Some(rest) = upper.strip_prefix("EVERY_N_DAYS:") {
        let n: u32 = rest.trim().parse().map_err(|_| {
            AppError::BadRequest(format!("Invalid recurrence interval in '{rule}'"))
        })?;
        if n == 0 || n > 365 {
            return Err(AppError::BadRequest(
                "EVERY_N_DAYS interval must be between 1 and 365".into(),
            ));
        }
        ("DAILY", n)
    } else if upper.starts_with("RRULE:") || upper.starts_with("FREQ=") {
        let rrule_body = upper.strip_prefix("RRULE:").unwrap_or(&upper);
        let mut parsed_freq: Option<&str> = None;
        let mut parsed_interval: u32 = 1;
        for part in rrule_body.split(';') {
            if let Some((k, v)) = part.split_once('=') {
                match k.trim() {
                    "FREQ" => parsed_freq = Some(v.trim()),
                    "INTERVAL" => {
                        parsed_interval = v.trim().parse().map_err(|_| {
                            AppError::BadRequest(format!("Invalid RRULE INTERVAL in '{rule}'"))
                        })?;
                    }
                    _ => {}
                }
            }
        }
        let f = parsed_freq
            .ok_or_else(|| AppError::BadRequest(format!("RRULE missing FREQ in '{rule}'")))?;
        if parsed_interval == 0 || parsed_interval > 365 {
            return Err(AppError::BadRequest(
                "RRULE INTERVAL must be between 1 and 365".into(),
            ));
        }
        (f, parsed_interval)
    } else {
        return Err(AppError::BadRequest(format!(
            "Unsupported recurrence_rule '{rule}'. Expected DAILY, WEEKLY, MONTHLY, EVERY_N_DAYS:N, or [RRULE:]FREQ=..."
        )));
    };

    let next_local_naive = match freq {
        "DAILY" => local_naive + Duration::days(interval as i64),
        "WEEKLY" => local_naive + Duration::weeks(interval as i64),
        "MONTHLY" => {
            let next_date = local_naive
                .date()
                .checked_add_months(Months::new(interval))
                .ok_or_else(|| {
                    AppError::BadRequest("Date overflow computing next monthly occurrence".into())
                })?;
            NaiveDateTime::new(next_date, local_naive.time())
        }
        other => {
            return Err(AppError::BadRequest(format!(
                "Unsupported recurrence frequency '{other}'"
            )));
        }
    };

    let next_utc = resolve_local_in_tz(tz, next_local_naive);
    Ok(Some(format_rfc3339_utc(next_utc)))
}

#[derive(Debug, Clone, Deserialize)]
struct PostingSlot {
    /// Minutes since midnight (0..1439)
    time: u32,
    /// Optional day-of-week filter (0=Sun..6=Sat)
    #[serde(default)]
    day: Option<u32>,
}

/// Find the next available posting slot for a channel in its timezone,
/// avoiding collisions (within 5 minutes) with `existing_publish_ats`.
pub fn find_next_slot(
    posting_times_json: &str,
    existing_publish_ats: &[String],
    timezone_name: &str,
    now_unix: i64,
) -> Result<String, AppError> {
    let tz = validate_timezone(timezone_name)?;
    let mut slots: Vec<PostingSlot> = serde_json::from_str(posting_times_json).unwrap_or_default();
    if slots.is_empty() {
        slots = vec![
            PostingSlot {
                time: 480,
                day: None,
            },
            PostingSlot {
                time: 720,
                day: None,
            },
            PostingSlot {
                time: 1080,
                day: None,
            },
        ];
    }
    slots.sort_by_key(|s| s.time);

    let occupied_unix: Vec<i64> = existing_publish_ats
        .iter()
        .filter_map(|s| parse_rfc3339_utc(s).ok().map(|dt| dt.timestamp()))
        .collect();

    let min_allowed = now_unix + 120; // at least 2 minutes in the future
    let now_dt = DateTime::from_timestamp(now_unix, 0)
        .unwrap_or_else(|| DateTime::from_timestamp(0, 0).unwrap())
        .with_timezone(&tz);
    let start_date = now_dt.date_naive();

    for day_offset in 0..90 {
        let Some(date) = start_date.checked_add_days(chrono::Days::new(day_offset)) else {
            break;
        };
        let dow_sun0 = date.weekday().num_days_from_sunday();
        for slot in &slots {
            if let Some(req_day) = slot.day {
                if req_day != dow_sun0 {
                    continue;
                }
            }
            let mins = slot.time.min(1439);
            let Some(t) = NaiveTime::from_hms_opt(mins / 60, mins % 60, 0) else {
                continue;
            };
            let cand_utc = resolve_local_in_tz(tz, NaiveDateTime::new(date, t));
            let cand_ts = cand_utc.timestamp();
            if cand_ts < min_allowed {
                continue;
            }
            let collides = occupied_unix.iter().any(|&ex| (ex - cand_ts).abs() < 300);
            if !collides {
                return Ok(format_rfc3339_utc(cand_utc));
            }
        }
    }

    // Fallback: next day at 09:00 UTC
    Ok(unix_to_rfc3339(now_unix + 86_400))
}

/// Interpolate `{{key}}` variables in a template string.
pub fn render_template(template: &str, vars: &HashMap<String, String>) -> String {
    let mut result = template.to_string();
    for (key, value) in vars {
        let placeholder = format!("{{{{{key}}}}}");
        result = result.replace(&placeholder, value);
        let spaced = format!("{{{{ {key} }}}}");
        result = result.replace(&spaced, value);
    }
    result
}

/// UTM parameter bundle for automatic link tagging.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UtmParams {
    #[serde(alias = "utm_source")]
    pub source: Option<String>,
    #[serde(alias = "utm_medium")]
    pub medium: Option<String>,
    #[serde(alias = "utm_campaign")]
    pub campaign: Option<String>,
    #[serde(alias = "utm_term")]
    pub term: Option<String>,
    #[serde(alias = "utm_content")]
    pub content: Option<String>,
}

/// Append UTM query parameters to any `http://` or `https://` URLs found in `text`
/// without overwriting existing `utm_*` params on a URL.
pub fn append_utm_params(text: &str, utm: &UtmParams) -> String {
    let pairs: Vec<(&str, &str)> = [
        ("utm_source", utm.source.as_deref()),
        ("utm_medium", utm.medium.as_deref()),
        ("utm_campaign", utm.campaign.as_deref()),
        ("utm_term", utm.term.as_deref()),
        ("utm_content", utm.content.as_deref()),
    ]
    .into_iter()
    .filter_map(|(k, v)| v.filter(|s| !s.trim().is_empty()).map(|s| (k, s.trim())))
    .collect();

    if pairs.is_empty() {
        return text.to_string();
    }

    let mut out = String::with_capacity(text.len() + 64);
    let mut i = 0;
    let bytes = text.as_bytes();
    while i < bytes.len() {
        let slice = &text[i..];
        if slice.starts_with("https://") || slice.starts_with("http://") {
            let mut end = i;
            while end < bytes.len() {
                let c = text[end..].chars().next().unwrap();
                if c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '<') {
                    break;
                }
                end += c.len_utf8();
            }
            // Strip trailing punctuation like '.' or ',' or ';'
            while end > i && matches!(bytes[end - 1], b'.' | b',' | b';' | b'!' | b'?') {
                end -= 1;
            }
            let raw_url = &text[i..end];
            if let Ok(mut parsed) = Url::parse(raw_url) {
                let existing_keys: Vec<String> =
                    parsed.query_pairs().map(|(k, _)| k.into_owned()).collect();
                {
                    let mut qp = parsed.query_pairs_mut();
                    for (k, v) in &pairs {
                        if !existing_keys.iter().any(|ek| ek == k) {
                            qp.append_pair(k, v);
                        }
                    }
                }
                out.push_str(parsed.as_str());
            } else {
                out.push_str(raw_url);
            }
            i = end;
        } else {
            let c = slice.chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    out
}

/// Parsed row from bulk CSV import.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BulkCsvRow {
    pub row_number: usize,
    pub row_no: usize,
    pub valid: bool,
    pub content: String,
    pub title: Option<String>,
    pub publish_at: Option<String>,
    pub integration_ids: Vec<String>,
    pub media_urls: Vec<String>,
    pub tags: Vec<String>,
    pub state: Option<String>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedBulkCsv {
    pub total_rows: usize,
    pub valid_rows: usize,
    pub invalid_rows: usize,
    pub rows: Vec<BulkCsvRow>,
}

/// Full RFC-4180 CSV parser supporting quoted fields, `""` escaping, CRLF/LF, and embedded newlines.
pub fn parse_rfc4180_csv(input: &str) -> Vec<Vec<String>> {
    let cleaned = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let mut chars = cleaned.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    current_field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                current_field.push(c);
            }
        } else {
            match c {
                '"' if current_field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    current_row.push(std::mem::take(&mut current_field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    current_row.push(std::mem::take(&mut current_field));
                    if !(current_row.len() == 1 && current_row[0].trim().is_empty()) {
                        rows.push(std::mem::take(&mut current_row));
                    } else {
                        current_row.clear();
                    }
                }
                '\n' => {
                    current_row.push(std::mem::take(&mut current_field));
                    if !(current_row.len() == 1 && current_row[0].trim().is_empty()) {
                        rows.push(std::mem::take(&mut current_row));
                    } else {
                        current_row.clear();
                    }
                }
                other => current_field.push(other),
            }
        }
    }

    if !current_field.is_empty() || !current_row.is_empty() {
        current_row.push(current_field);
        if !(current_row.len() == 1 && current_row[0].trim().is_empty()) {
            rows.push(current_row);
        }
    }

    rows
}

/// Parse and validate a bulk-import CSV file.
pub fn parse_bulk_csv(csv_text: &str, timezone_name: &str) -> Result<ParsedBulkCsv, AppError> {
    let tz = validate_timezone(timezone_name)?;
    let records = parse_rfc4180_csv(csv_text);
    if records.is_empty() {
        return Err(AppError::BadRequest("CSV file is empty".into()));
    }

    let headers: Vec<String> = records[0]
        .iter()
        .map(|h| h.trim().to_ascii_lowercase().replace(' ', "_"))
        .collect();

    let find_col = |aliases: &[&str]| -> Option<usize> {
        headers.iter().position(|h| aliases.iter().any(|a| h == a))
    };

    let idx_content = find_col(&["content", "message", "text", "body", "caption"]);
    if idx_content.is_none() {
        return Err(AppError::BadRequest(
            "CSV must contain a 'content' (or 'message'/'text'/'caption') column".into(),
        ));
    }
    let idx_title = find_col(&["title", "headline"]);
    let idx_date = find_col(&["publish_at", "date", "scheduled_at", "schedule", "time"]);
    let idx_channels = find_col(&["integration_ids", "integration_id", "channels", "channel"]);
    let idx_media = find_col(&["media_urls", "media_url", "media", "image_url"]);
    let idx_tags = find_col(&["tags", "tag"]);
    let idx_state = find_col(&["state", "status"]);

    let mut rows = Vec::new();
    let mut valid_rows = 0usize;
    let mut invalid_rows = 0usize;

    for (idx, rec) in records.iter().skip(1).enumerate() {
        let row_number = idx + 2; // 1-indexed including header
        let get = |col: Option<usize>| -> String {
            col.and_then(|c| rec.get(c))
                .map(|s| s.trim().to_string())
                .unwrap_or_default()
        };

        let mut errors = Vec::new();
        let content = get(idx_content);
        if content.is_empty() {
            errors.push("Content is required".to_string());
        }

        let title = {
            let t = get(idx_title);
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        };

        let raw_date = get(idx_date);
        let publish_at = if raw_date.is_empty() {
            None
        } else if let Ok(dt) = DateTime::parse_from_rfc3339(&raw_date) {
            Some(format_rfc3339_utc(dt.with_timezone(&Utc)))
        } else {
            // Try local datetime in user's timezone
            let parsed_local = [
                "%Y-%m-%d %H:%M:%S",
                "%Y-%m-%d %H:%M",
                "%Y-%m-%dT%H:%M:%S",
                "%Y-%m-%dT%H:%M",
                "%Y-%m-%d",
            ]
            .iter()
            .find_map(|fmt| {
                if *fmt == "%Y-%m-%d" {
                    NaiveDate::parse_from_str(&raw_date, fmt)
                        .ok()
                        .and_then(|d| d.and_hms_opt(9, 0, 0))
                } else {
                    NaiveDateTime::parse_from_str(&raw_date, fmt).ok()
                }
            });
            match parsed_local {
                Some(ndt) => Some(format_rfc3339_utc(resolve_local_in_tz(tz, ndt))),
                None => {
                    errors.push(format!("Invalid publish_at timestamp '{raw_date}'"));
                    None
                }
            }
        };

        let split_list = |raw: String| -> Vec<String> {
            raw.split(['|', ';'])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };

        let integration_ids = split_list(get(idx_channels));
        let media_urls = split_list(get(idx_media));
        let tags = split_list(get(idx_tags));
        let state = {
            let s = get(idx_state).to_ascii_uppercase();
            if s.is_empty() {
                None
            } else if matches!(s.as_str(), "DRAFT" | "QUEUE" | "PENDING_APPROVAL") {
                Some(s)
            } else {
                errors.push(format!(
                    "Invalid state '{s}'; allowed: DRAFT, QUEUE, PENDING_APPROVAL"
                ));
                None
            }
        };

        let valid = errors.is_empty();
        if valid {
            valid_rows += 1;
        } else {
            invalid_rows += 1;
        }

        rows.push(BulkCsvRow {
            row_number,
            row_no: row_number,
            valid,
            content,
            title,
            publish_at,
            integration_ids,
            media_urls,
            tags,
            state,
            errors,
        });
    }

    Ok(ParsedBulkCsv {
        total_rows: rows.len(),
        valid_rows,
        invalid_rows,
        rows,
    })
}

/// Escape a CSV cell per RFC-4180 and neutralize spreadsheet formula injection.
fn csv_escape(cell: &str) -> String {
    let safe = if cell.starts_with('=')
        || cell.starts_with('+')
        || cell.starts_with('-')
        || cell.starts_with('@')
    {
        format!("'{cell}")
    } else {
        cell.to_string()
    };

    if safe.contains(',') || safe.contains('"') || safe.contains('\n') || safe.contains('\r') {
        format!("\"{}\"", safe.replace('"', "\"\""))
    } else {
        safe
    }
}

#[derive(Debug, Clone)]
pub struct PostCsvExportRow {
    pub id: String,
    pub integration_id: String,
    pub provider_id: String,
    pub channel_name: String,
    pub state: String,
    pub publish_at: String,
    pub published_at: String,
    pub title: String,
    pub content: String,
    pub release_url: String,
}

pub fn export_posts_csv(rows: &[PostCsvExportRow]) -> String {
    let mut out = String::from(
        "id,integration_id,provider_id,channel_name,state,publish_at,published_at,title,content,release_url\r\n",
    );
    for r in rows {
        let fields = [
            csv_escape(&r.id),
            csv_escape(&r.integration_id),
            csv_escape(&r.provider_id),
            csv_escape(&r.channel_name),
            csv_escape(&r.state),
            csv_escape(&r.publish_at),
            csv_escape(&r.published_at),
            csv_escape(&r.title),
            csv_escape(&r.content),
            csv_escape(&r.release_url),
        ];
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
}

#[derive(Debug, Clone)]
pub struct AnalyticsCsvExportRow {
    pub snapshot_date: String,
    pub integration_id: String,
    pub provider_id: String,
    pub channel_name: String,
    pub impressions: i64,
    pub reach: i64,
    pub likes: i64,
    pub comments: i64,
    pub shares: i64,
    pub saves: i64,
    pub clicks: i64,
    pub followers: i64,
    pub video_views: i64,
}

pub fn export_analytics_csv(rows: &[AnalyticsCsvExportRow]) -> String {
    let mut out = String::from(
        "snapshot_date,integration_id,provider_id,channel_name,impressions,reach,likes,comments,shares,saves,clicks,followers,video_views\r\n",
    );
    for r in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{}\r\n",
            csv_escape(&r.snapshot_date),
            csv_escape(&r.integration_id),
            csv_escape(&r.provider_id),
            csv_escape(&r.channel_name),
            r.impressions,
            r.reach,
            r.likes,
            r.comments,
            r.shares,
            r.saves,
            r.clicks,
            r.followers,
            r.video_views
        ));
    }
    out
}

/// Parsed RSS 2.0 or Atom feed item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedItem {
    pub guid: String,
    pub title: String,
    pub link: String,
    pub summary: String,
    pub image_url: Option<String>,
    pub published_at: Option<String>,
}

/// Parse RSS 2.0 or Atom XML into normalized `FeedItem`s using `quick-xml`.
pub fn parse_feed_xml(xml: &str) -> Result<Vec<FeedItem>, AppError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut items = Vec::new();
    let mut in_item = false;
    let mut current_tag = String::new();

    let mut guid = String::new();
    let mut title = String::new();
    let mut link = String::new();
    let mut summary = String::new();
    let mut image_url: Option<String> = None;
    let mut published_at: Option<String> = None;

    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if tag == "item" || tag == "entry" {
                    in_item = true;
                    guid.clear();
                    title.clear();
                    link.clear();
                    summary.clear();
                    image_url = None;
                    published_at = None;
                } else if in_item {
                    current_tag = tag.clone();
                    extract_feed_attributes(&tag, e, &mut link, &mut image_url);
                }
            }
            Ok(Event::Empty(ref e)) => {
                if in_item {
                    let tag = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                    extract_feed_attributes(&tag, e, &mut link, &mut image_url);
                }
            }
            Ok(Event::Text(e)) => {
                if in_item {
                    let text = e.unescape().map(|s| s.into_owned()).unwrap_or_default();
                    assign_feed_text(
                        &current_tag,
                        &text,
                        &mut guid,
                        &mut title,
                        &mut link,
                        &mut summary,
                        &mut published_at,
                    );
                }
            }
            Ok(Event::CData(e)) => {
                if in_item {
                    let text = String::from_utf8_lossy(e.as_ref()).into_owned();
                    assign_feed_text(
                        &current_tag,
                        &text,
                        &mut guid,
                        &mut title,
                        &mut link,
                        &mut summary,
                        &mut published_at,
                    );
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = String::from_utf8_lossy(e.name().as_ref()).to_ascii_lowercase();
                if tag == "item" || tag == "entry" {
                    in_item = false;
                    let final_guid = if !guid.trim().is_empty() {
                        guid.trim().to_string()
                    } else if !link.trim().is_empty() {
                        link.trim().to_string()
                    } else {
                        title.trim().to_string()
                    };
                    if !final_guid.is_empty() || !title.trim().is_empty() {
                        items.push(FeedItem {
                            guid: final_guid,
                            title: strip_dangerous_html(&title),
                            link: link.trim().to_string(),
                            summary: strip_dangerous_html(&summary),
                            image_url: image_url.take(),
                            published_at: published_at.take(),
                        });
                    }
                }
                current_tag.clear();
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(AppError::BadRequest(format!("Invalid RSS/Atom XML: {e}")));
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(items)
}

fn extract_feed_attributes(
    tag: &str,
    e: &quick_xml::events::BytesStart<'_>,
    link: &mut String,
    image_url: &mut Option<String>,
) {
    let mut href: Option<String> = None;
    let mut rel: Option<String> = None;
    let mut url_attr: Option<String> = None;
    let mut media_type: Option<String> = None;

    for attr in e.attributes().flatten() {
        let k = String::from_utf8_lossy(attr.key.as_ref()).to_ascii_lowercase();
        let v = String::from_utf8_lossy(&attr.value).into_owned();
        match k.as_str() {
            "href" => href = Some(v),
            "rel" => rel = Some(v.to_ascii_lowercase()),
            "url" => url_attr = Some(v),
            "type" => media_type = Some(v.to_ascii_lowercase()),
            _ => {}
        }
    }

    if tag == "link" {
        if let Some(h) = href {
            let is_alt = rel.as_deref().unwrap_or("alternate") == "alternate";
            let is_enclosure_img = rel.as_deref() == Some("enclosure")
                && media_type
                    .as_deref()
                    .map(|t| t.starts_with("image/"))
                    .unwrap_or(false);
            if is_enclosure_img && image_url.is_none() {
                *image_url = Some(h);
            } else if is_alt && link.is_empty() {
                *link = h;
            }
        }
    } else if tag == "enclosure" || tag == "media:content" || tag == "media:thumbnail" {
        if let Some(u) = url_attr {
            let looks_image = tag == "media:thumbnail"
                || media_type
                    .as_deref()
                    .map(|t| t.starts_with("image/"))
                    .unwrap_or(true);
            if looks_image && image_url.is_none() {
                *image_url = Some(u);
            }
        }
    }
}

fn assign_feed_text(
    tag: &str,
    text: &str,
    guid: &mut String,
    title: &mut String,
    link: &mut String,
    summary: &mut String,
    published_at: &mut Option<String>,
) {
    match tag {
        "guid" | "id" => guid.push_str(text),
        "title" => title.push_str(text),
        "link" if link.is_empty() => link.push_str(text),
        "description" | "summary" | "content" | "content:encoded" => {
            if summary.is_empty() || tag == "description" || tag == "summary" {
                summary.push_str(text);
            }
        }
        "pubdate" | "published" | "updated" | "dc:date"
            if published_at.is_none() && !text.trim().is_empty() =>
        {
            *published_at = Some(text.trim().to_string());
        }
        _ => {}
    }
}

// =============================================================================
// Strict API Response DTOs (structurally incapable of leaking secrets/hashes)
// =============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct UserDto {
    pub id: String,
    pub email: String,
    pub name: Option<String>,
    pub avatar_url: Option<String>,
    pub is_super_admin: bool,
    pub timezone_name: String,
    pub email_prefs: Value,
    pub activated: bool,
    pub created_at: String,
}

impl UserDto {
    pub fn from_row(row: &DbRow) -> Result<Self, AppError> {
        let prefs: Value = row
            .get_str("email_prefs")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({"success":true,"failure":true,"streak":true,"info":true}));
        Ok(Self {
            id: row.req_str("id")?,
            email: row.req_str("email")?,
            name: row.get_str("name"),
            avatar_url: row.get_str("avatar_url"),
            is_super_admin: row.get_bool("is_super_admin"),
            timezone_name: row.get_str("timezone_name").unwrap_or_else(|| "UTC".into()),
            email_prefs: prefs,
            activated: row.get_bool("activated"),
            created_at: row.get_str("created_at").unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct OrgDto {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub api_key_prefix: Option<String>,
    pub has_api_key: bool,
    pub shortlink_mode: String,
    pub default_utm: Option<Value>,
    pub streak_since: Option<String>,
    pub role: Option<String>,
    pub created_at: String,
}

impl OrgDto {
    pub fn from_row(row: &DbRow) -> Result<Self, AppError> {
        let default_utm = row
            .get_str("default_utm_json")
            .and_then(|s| serde_json::from_str(&s).ok());
        let api_key_prefix = row.get_str("api_key_prefix");
        Ok(Self {
            id: row.req_str("id")?,
            name: row.req_str("name")?,
            slug: row.req_str("slug")?,
            description: row.get_str("description"),
            has_api_key: api_key_prefix.is_some(),
            api_key_prefix,
            shortlink_mode: row
                .get_str("shortlink_mode")
                .unwrap_or_else(|| "ASK".into()),
            default_utm,
            streak_since: row.get_str("streak_since"),
            role: row.get_str("role"),
            created_at: row.get_str("created_at").unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct IntegrationDto {
    pub id: String,
    pub organization_id: String,
    pub customer_id: Option<String>,
    pub provider_id: String,
    pub internal_id: String,
    pub name: String,
    pub custom_name: Option<String>,
    pub profile_handle: Option<String>,
    pub picture_url: Option<String>,
    pub token_expires_at: Option<String>,
    pub scopes: Vec<String>,
    pub posting_times: Value,
    pub additional_settings: Value,
    pub custom_instance_url: Option<String>,
    pub in_between_steps: bool,
    pub disabled: bool,
    pub refresh_needed: bool,
    pub sandbox_demo: bool,
    pub last_health_check_at: Option<String>,
    pub last_error: Option<String>,
    pub created_at: String,
}

impl IntegrationDto {
    pub fn from_row(row: &DbRow) -> Result<Self, AppError> {
        let scopes: Vec<String> = row
            .get_str("scopes_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let posting_times: Value = row
            .get_str("posting_times_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!([{"time":480},{"time":720},{"time":1080}]));
        let additional_settings: Value = row
            .get_str("additional_settings_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));
        let sandbox_demo = additional_settings
            .get("sandbox_demo")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        Ok(Self {
            id: row.req_str("id")?,
            organization_id: row.req_str("organization_id")?,
            customer_id: row.get_str("customer_id"),
            provider_id: row.req_str("provider_id")?,
            internal_id: row.req_str("internal_id")?,
            name: row.req_str("name")?,
            custom_name: row.get_str("custom_name"),
            profile_handle: row.get_str("profile_handle"),
            picture_url: row.get_str("picture_url"),
            token_expires_at: row.get_str("token_expires_at"),
            scopes,
            posting_times,
            additional_settings,
            custom_instance_url: row.get_str("custom_instance_url"),
            in_between_steps: row.get_bool("in_between_steps"),
            disabled: row.get_bool("disabled"),
            refresh_needed: row.get_bool("refresh_needed"),
            sandbox_demo,
            last_health_check_at: row.get_str("last_health_check_at"),
            last_error: row.get_str("last_error"),
            created_at: row.get_str("created_at").unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PostDto {
    pub id: String,
    pub organization_id: String,
    pub integration_id: String,
    pub provider_id: Option<String>,
    pub channel_name: Option<String>,
    pub channel_picture: Option<String>,
    pub integration_name: Option<String>,
    pub integration_picture: Option<String>,
    pub group_id: String,
    pub batch_id: Option<String>,
    pub parent_post_id: Option<String>,
    pub thread_order: i64,
    pub delay_minutes: i64,
    pub state: String,
    pub content: String,
    pub title: Option<String>,
    pub media_ids: Vec<String>,
    pub media: Vec<MediaDto>,
    pub settings: Value,
    pub publish_at: String,
    pub timezone_name: String,
    pub published_at: Option<String>,
    pub release_id: Option<String>,
    pub release_url: Option<String>,
    pub attempt_count: i64,
    pub max_attempts: i64,
    pub last_error_code: Option<String>,
    pub last_error_message: Option<String>,
    pub remediation_hint: Option<String>,
    pub recurrence_rule: Option<String>,
    pub recurrence_end_at: Option<String>,
    pub recurrence_max_count: Option<i64>,
    pub recurrence_count: i64,
    pub evergreen_queue_id: Option<String>,
    pub creation_method: String,
    pub approved_by: Option<String>,
    pub approved_at: Option<String>,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl PostDto {
    pub fn from_row(row: &DbRow) -> Result<Self, AppError> {
        let media_ids: Vec<String> = row
            .get_str("media_ids_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let settings: Value = row
            .get_str("settings_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_else(|| json!({}));

        let channel_name = row.get_str("channel_name");
        let channel_picture = row.get_str("channel_picture");
        Ok(Self {
            id: row.req_str("id")?,
            organization_id: row.req_str("organization_id")?,
            integration_id: row.req_str("integration_id")?,
            provider_id: row.get_str("provider_id"),
            integration_name: channel_name.clone(),
            integration_picture: channel_picture.clone(),
            channel_name,
            channel_picture,
            group_id: row.req_str("group_id")?,
            batch_id: row.get_str("batch_id"),
            parent_post_id: row.get_str("parent_post_id"),
            thread_order: row.get_i64("thread_order").unwrap_or(0),
            delay_minutes: row.get_i64("delay_minutes").unwrap_or(0),
            state: row.req_str("state")?,
            content: row.get_str("content").unwrap_or_default(),
            title: row.get_str("title"),
            media_ids,
            media: Vec::new(),
            settings,
            publish_at: row.req_str("publish_at")?,
            timezone_name: row.get_str("timezone_name").unwrap_or_else(|| "UTC".into()),
            published_at: row.get_str("published_at"),
            release_id: row.get_str("release_id"),
            release_url: row.get_str("release_url"),
            attempt_count: row.get_i64("attempt_count").unwrap_or(0),
            max_attempts: row.get_i64("max_attempts").unwrap_or(5),
            last_error_code: row.get_str("last_error_code"),
            last_error_message: row.get_str("last_error_message"),
            remediation_hint: row.get_str("remediation_hint"),
            recurrence_rule: row.get_str("recurrence_rule"),
            recurrence_end_at: row.get_str("recurrence_end_at"),
            recurrence_max_count: row.get_i64("recurrence_max_count"),
            recurrence_count: row.get_i64("recurrence_count").unwrap_or(0),
            evergreen_queue_id: row.get_str("evergreen_queue_id"),
            creation_method: row
                .get_str("creation_method")
                .unwrap_or_else(|| "WEB".into()),
            approved_by: row.get_str("approved_by"),
            approved_at: row.get_str("approved_at"),
            created_by: row.get_str("created_by"),
            created_at: row.get_str("created_at").unwrap_or_default(),
            updated_at: row.get_str("updated_at").unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaDto {
    pub id: String,
    pub organization_id: String,
    pub folder_id: Option<String>,
    pub storage_key: String,
    pub url: String,
    pub original_name: String,
    pub mime_type: String,
    pub media_type: String,
    pub file_size: i64,
    pub sha256: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub duration_ms: Option<i64>,
    pub alt_text: Option<String>,
    pub thumbnail_url: Option<String>,
    pub tags: Vec<String>,
    pub status: String,
    pub created_at: String,
}

impl MediaDto {
    pub fn from_row(row: &DbRow, public_url_fn: impl Fn(&str) -> String) -> Result<Self, AppError> {
        let storage_key = row.req_str("storage_key")?;
        let tags: Vec<String> = row
            .get_str("tags_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Ok(Self {
            id: row.req_str("id")?,
            organization_id: row.req_str("organization_id")?,
            folder_id: row.get_str("folder_id"),
            url: public_url_fn(&storage_key),
            storage_key,
            original_name: row.req_str("original_name")?,
            mime_type: row.req_str("mime_type")?,
            media_type: row.req_str("media_type")?,
            file_size: row.get_i64("file_size").unwrap_or(0),
            sha256: row.get_str("sha256"),
            width: row.get_i64("width"),
            height: row.get_i64("height"),
            duration_ms: row.get_i64("duration_ms"),
            alt_text: row.get_str("alt_text"),
            thumbnail_url: row.get_str("thumbnail_url"),
            tags,
            status: row.get_str("status").unwrap_or_else(|| "ready".into()),
            created_at: row.get_str("created_at").unwrap_or_default(),
        })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct WebhookDto {
    pub id: String,
    pub organization_id: String,
    pub name: String,
    pub url: String,
    pub has_secret: bool,
    pub events: Vec<String>,
    pub integration_ids: Option<Vec<String>>,
    pub active: bool,
    pub created_at: String,
}

impl WebhookDto {
    pub fn from_row(row: &DbRow) -> Result<Self, AppError> {
        let events: Vec<String> = row
            .get_str("events_json")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let integration_ids: Option<Vec<String>> = row
            .get_str("integration_ids_json")
            .and_then(|s| serde_json::from_str(&s).ok());
        Ok(Self {
            id: row.req_str("id")?,
            organization_id: row.req_str("organization_id")?,
            name: row.req_str("name")?,
            url: row.req_str("url")?,
            has_secret: row
                .get_str("secret_enc")
                .map(|s| !s.is_empty())
                .unwrap_or(false),
            events,
            integration_ids,
            active: row.get_bool("active"),
            created_at: row.get_str("created_at").unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dst_safe_recurrence_preserves_wall_clock_time() {
        // 2025-03-08 09:00 EST (-05:00) = 2025-03-08T14:00:00.000Z
        // Next day 2025-03-09 is US spring-forward -> 09:00 EDT (-04:00) = 2025-03-09T13:00:00.000Z!
        let next = next_occurrence("2025-03-08T14:00:00.000Z", "America/New_York", "DAILY")
            .unwrap()
            .unwrap();
        assert_eq!(next, "2025-03-09T13:00:00.000Z");

        let rrule = next_occurrence(
            "2025-01-31T10:00:00.000Z",
            "UTC",
            "RRULE:FREQ=MONTHLY;INTERVAL=1",
        )
        .unwrap()
        .unwrap();
        assert_eq!(rrule, "2025-02-28T10:00:00.000Z");

        let every3 = next_occurrence("2025-05-01T08:00:00.000Z", "UTC", "EVERY_N_DAYS:3")
            .unwrap()
            .unwrap();
        assert_eq!(every3, "2025-05-04T08:00:00.000Z");
    }

    #[test]
    fn bulk_csv_handles_quoted_multiline_and_errors() {
        let csv = "content,publish_at,tags,state\r\n\
\"Hello, \"\"world\"\"\nLine 2\",2026-06-01 09:00,launch|promo,QUEUE\r\n\
,bad-date,,INVALID\r\n";
        let parsed = parse_bulk_csv(csv, "UTC").unwrap();
        assert_eq!(parsed.total_rows, 2);
        assert_eq!(parsed.valid_rows, 1);
        assert_eq!(parsed.invalid_rows, 1);
        assert_eq!(parsed.rows[0].content, "Hello, \"world\"\nLine 2");
        assert_eq!(parsed.rows[0].tags, vec!["launch", "promo"]);
        assert_eq!(
            parsed.rows[0].publish_at.as_deref(),
            Some("2026-06-01T09:00:00.000Z")
        );
        assert_eq!(parsed.rows[1].errors.len(), 3);
    }

    #[test]
    fn rss_and_atom_feed_parsing() {
        let rss = r#"<?xml version="1.0"?>
        <rss version="2.0" xmlns:media="http://search.yahoo.com/mrss/">
          <channel>
            <item>
              <guid>post-1</guid>
              <title>Shipped &amp; Ready</title>
              <link>https://blog.example.com/1</link>
              <description><![CDATA[<p>Big <b>news</b><script>bad()</script></p>]]></description>
              <enclosure url="https://cdn.example.com/img.jpg" type="image/jpeg" />
            </item>
          </channel>
        </rss>"#;
        let items = parse_feed_xml(rss).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].guid, "post-1");
        assert_eq!(items[0].title, "Shipped & Ready");
        assert_eq!(items[0].summary, "Big news");
        assert_eq!(
            items[0].image_url.as_deref(),
            Some("https://cdn.example.com/img.jpg")
        );

        let atom = r#"<?xml version="1.0"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <entry>
            <id>urn:uuid:123</id>
            <title>Atom Entry</title>
            <link rel="alternate" href="https://example.com/atom-1"/>
            <summary>Clean summary</summary>
          </entry>
        </feed>"#;
        let aitems = parse_feed_xml(atom).unwrap();
        assert_eq!(aitems.len(), 1);
        assert_eq!(aitems[0].link, "https://example.com/atom-1");
    }

    #[test]
    fn utm_builder_preserves_existing_utm_and_punctuation() {
        let utm = UtmParams {
            source: Some("postiz".into()),
            medium: Some("social".into()),
            campaign: Some("spring".into()),
            ..Default::default()
        };
        let out = append_utm_params("Check https://example.com/post?ref=1. Nice!", &utm);
        assert!(out.contains("https://example.com/post?ref=1&utm_source=postiz&utm_medium=social&utm_campaign=spring."));
    }

    #[test]
    fn h14_h15_recurrence_bare_freq_utm_aliases_and_csv_fields() {
        // Bare FREQ=... without RRULE: prefix works identically
        let next = next_occurrence("2025-05-01T08:00:00.000Z", "UTC", "FREQ=DAILY;INTERVAL=2")
            .unwrap()
            .unwrap();
        assert_eq!(next, "2025-05-03T08:00:00.000Z");
        assert!(validate_recurrence_rule("FREQ=WEEKLY;INTERVAL=1").is_ok());
        assert!(validate_recurrence_rule("INVALID_RULE").is_err());

        // UtmParams accepts both utm_* and short keys
        let u1: UtmParams = serde_json::from_str(
            r#"{"utm_source":"ig","utm_medium":"social","utm_campaign":"q4"}"#,
        )
        .unwrap();
        assert_eq!(u1.source.as_deref(), Some("ig"));
        assert_eq!(u1.medium.as_deref(), Some("social"));
        assert_eq!(u1.campaign.as_deref(), Some("q4"));

        // BulkCsvRow populates row_no and valid
        let parsed =
            parse_bulk_csv("content,publish_at\nHello,2026-06-01 09:00\n,bad", "UTC").unwrap();
        assert_eq!(parsed.rows[0].row_no, 2);
        assert!(parsed.rows[0].valid);
        assert_eq!(parsed.rows[1].row_no, 3);
        assert!(!parsed.rows[1].valid);
    }
}
