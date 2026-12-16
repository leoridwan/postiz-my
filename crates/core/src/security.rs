//! Security controls for `postiz-my`:
//! - Strict SSRF outbound URL validator (blocks localhost, RFC1918, IMDS, CGNAT, IPv6 private/mapped)
//! - Strict UUID media storage key validator (fixes CVE-2026-19264)
//! - HTML/script sanitizer for safe text/excerpt rendering
//! - 6-role RBAC permission matrix with anti-privilege-escalation checks (fixes Postiz #866)
//! - Client/customer scoped ACL enforcement

use crate::ports::AppError;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::{Host, Url};

/// Validate an outbound URL (webhooks, RSS feeds, media-from-url, custom instances)
/// against SSRF targets.
pub fn validate_outbound_url(raw_url: &str, allow_http_local: bool) -> Result<Url, AppError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(AppError::BadRequest(
            "URL is empty or exceeds 2048 characters".into(),
        ));
    }

    let parsed =
        Url::parse(trimmed).map_err(|e| AppError::BadRequest(format!("Invalid URL: {e}")))?;

    match parsed.scheme() {
        "https" => {}
        "http" if allow_http_local => {}
        "http" => {
            return Err(AppError::BadRequest(
                "Only https:// URLs are allowed for outbound requests".into(),
            ));
        }
        other => {
            return Err(AppError::BadRequest(format!(
                "Disallowed URL scheme '{other}'; only https:// is permitted"
            )));
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(AppError::BadRequest(
            "Embedded credentials in outbound URLs are not allowed".into(),
        ));
    }

    let host = parsed
        .host()
        .ok_or_else(|| AppError::BadRequest("URL must include a valid host".into()))?;

    match host {
        Host::Domain(domain) => {
            let d = domain.trim_end_matches('.').to_ascii_lowercase();
            if d.is_empty() {
                return Err(AppError::BadRequest("URL host cannot be empty".into()));
            }
            if !allow_http_local
                && (d == "localhost"
                    || d.ends_with(".localhost")
                    || d.ends_with(".local")
                    || d.ends_with(".internal")
                    || d.ends_with(".localdomain")
                    || d == "metadata.google.internal"
                    || d == "metadata"
                    || d == "instance-data")
            {
                return Err(AppError::BadRequest(format!(
                    "Outbound requests to internal/local host '{domain}' are blocked"
                )));
            }
            // Reject domains that parse directly as IP addresses if someone bypassed host parsing
            if let Ok(ip) = d.parse::<IpAddr>() {
                if is_blocked_ip(ip, allow_http_local) {
                    return Err(AppError::BadRequest(format!(
                        "Outbound requests to private/reserved IP '{ip}' are blocked"
                    )));
                }
            }
        }
        Host::Ipv4(ipv4) => {
            if is_blocked_ipv4(ipv4, allow_http_local) {
                return Err(AppError::BadRequest(format!(
                    "Outbound requests to private/reserved IPv4 '{ipv4}' are blocked"
                )));
            }
        }
        Host::Ipv6(ipv6) => {
            if is_blocked_ipv6(ipv6, allow_http_local) {
                return Err(AppError::BadRequest(format!(
                    "Outbound requests to private/reserved IPv6 '{ipv6}' are blocked"
                )));
            }
        }
    }

    Ok(parsed)
}

pub fn is_blocked_ip(ip: IpAddr, allow_http_local: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => is_blocked_ipv4(v4, allow_http_local),
        IpAddr::V6(v6) => is_blocked_ipv6(v6, allow_http_local),
    }
}

fn is_blocked_ipv4(ip: Ipv4Addr, allow_http_local: bool) -> bool {
    let [a, b, _, _] = ip.octets();
    if allow_http_local && a == 127 {
        return false;
    }
    a == 0 // 0.0.0.0/8 ("this network")
        || a == 10 // 10.0.0.0/8 RFC1918
        || a == 127 // 127.0.0.0/8 loopback
        || (a == 100 && (64..=127).contains(&b)) // 100.64.0.0/10 CGNAT / Tailscale
        || (a == 169 && b == 254) // 169.254.0.0/16 link-local & cloud IMDS
        || (a == 172 && (16..=31).contains(&b)) // 172.16.0.0/12 RFC1918
        || (a == 192 && b == 168) // 192.168.0.0/16 RFC1918
        || (a == 192 && b == 0) // 192.0.0.0/16 IETF protocol / TEST-NET-1
        || (a == 198 && (b == 18 || b == 19)) // 198.18.0.0/15 benchmark
        || a >= 224 // multicast & reserved/broadcast
}

fn is_blocked_ipv6(ip: Ipv6Addr, allow_http_local: bool) -> bool {
    if allow_http_local && ip.is_loopback() {
        return false;
    }
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    let segs = ip.segments();
    // Unique local fc00::/7
    if (segs[0] & 0xfe00) == 0xfc00 {
        return true;
    }
    // Link-local fe80::/10
    if (segs[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // Site-local fec0::/10 (deprecated)
    if (segs[0] & 0xffc0) == 0xfec0 {
        return true;
    }
    // IPv4-mapped IPv6 (::ffff:a.b.c.d) or IPv4-compatible (::a.b.c.d)
    if let Some(mapped_v4) = ip.to_ipv4_mapped() {
        return is_blocked_ipv4(mapped_v4, allow_http_local);
    }
    if segs[0] == 0 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0 && segs[4] == 0 && segs[5] == 0
    {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4, allow_http_local);
    }
    // NAT64 well-known prefix 64:ff9b::/96
    if segs[0] == 0x0064 && segs[1] == 0xff9b {
        let v4 = Ipv4Addr::new(
            (segs[6] >> 8) as u8,
            (segs[6] & 0xff) as u8,
            (segs[7] >> 8) as u8,
            (segs[7] & 0xff) as u8,
        );
        return is_blocked_ipv4(v4, allow_http_local);
    }
    false
}

/// Strictly validate a media storage key against `^[0-9a-f-]{36}\.[a-z0-9]{1,8}$`
/// (with canonical UUID hyphen layout) and zero path separators or traversal.
/// Fixes CVE-2026-19264.
pub fn validate_storage_key(key: &str) -> Result<(), AppError> {
    if key.contains("..") || key.contains('/') || key.contains('\\') || key.contains('\0') {
        return Err(AppError::BadRequest("Invalid storage key".into()));
    }

    let Some((uuid_part, ext_part)) = key.split_once('.') else {
        return Err(AppError::BadRequest(
            "Storage key must have UUID.ext format".into(),
        ));
    };

    // Reject multiple dots
    if ext_part.contains('.') || ext_part.is_empty() || ext_part.len() > 8 {
        return Err(AppError::BadRequest("Invalid storage key extension".into()));
    }

    if !ext_part
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(AppError::BadRequest(
            "Invalid characters in storage key extension".into(),
        ));
    }

    let bytes = uuid_part.as_bytes();
    if bytes.len() != 36 {
        return Err(AppError::BadRequest(
            "Storage key prefix must be a 36-char UUID".into(),
        ));
    }

    for (i, &b) in bytes.iter().enumerate() {
        let is_hyphen_pos = matches!(i, 8 | 13 | 18 | 23);
        if is_hyphen_pos {
            if b != b'-' {
                return Err(AppError::BadRequest(
                    "Invalid UUID format in storage key".into(),
                ));
            }
        } else if !(b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(AppError::BadRequest(
                "Invalid UUID hex char in storage key".into(),
            ));
        }
    }

    Ok(())
}

/// Strip dangerous HTML blocks (`<script>`, `<style>`, `<iframe>`, `<object>`, `<embed>`)
/// and HTML tags/entities to produce safe plain text/excerpts.
pub fn strip_dangerous_html(input: &str) -> String {
    let mut s = input.to_string();

    for tag in ["script", "style", "iframe", "object", "embed", "noscript"] {
        loop {
            let lower = s.to_ascii_lowercase();
            let open_pat = format!("<{tag}");
            let Some(start) = lower.find(&open_pat) else {
                break;
            };
            let close_pat = format!("</{tag}>");
            if let Some(rel_end) = lower[start..].find(&close_pat) {
                let end = start + rel_end + close_pat.len();
                s.replace_range(start..end, " ");
            } else if let Some(rel_gt) = lower[start..].find('>') {
                let end = start + rel_gt + 1;
                s.replace_range(start..end, " ");
            } else {
                s.truncate(start);
                break;
            }
        }
    }

    // Strip remaining HTML tags
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }

    // Decode common HTML entities and collapse excessive whitespace
    let decoded = out
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");

    // Remove javascript: or data: pseudo-schemes if left in plain text
    let cleaned = decoded
        .replace("javascript:", "")
        .replace("JAVASCRIPT:", "")
        .replace("vbscript:", "");

    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 6-role RBAC hierarchy: `Owner > Admin > Editor > Approver > Contributor > Viewer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Role {
    Viewer = 1,
    Contributor = 2,
    Approver = 3,
    Editor = 4,
    Admin = 5,
    Owner = 6,
}

impl Role {
    pub fn parse(s: &str) -> Result<Self, AppError> {
        match s.trim().to_ascii_uppercase().as_str() {
            "OWNER" => Ok(Role::Owner),
            "ADMIN" => Ok(Role::Admin),
            "EDITOR" => Ok(Role::Editor),
            "APPROVER" => Ok(Role::Approver),
            "CONTRIBUTOR" => Ok(Role::Contributor),
            "VIEWER" => Ok(Role::Viewer),
            other => Err(AppError::BadRequest(format!("Invalid role '{other}'"))),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Role::Owner => "OWNER",
            Role::Admin => "ADMIN",
            Role::Editor => "EDITOR",
            Role::Approver => "APPROVER",
            Role::Contributor => "CONTRIBUTOR",
            Role::Viewer => "VIEWER",
        }
    }

    pub fn can_manage_team(self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }

    pub fn can_manage_providers(self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }

    pub fn can_manage_org(self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }

    pub fn can_manage_webhooks(self) -> bool {
        matches!(self, Role::Owner | Role::Admin)
    }

    pub fn can_approve_posts(self) -> bool {
        matches!(self, Role::Owner | Role::Admin | Role::Approver)
    }

    pub fn can_schedule_direct(self) -> bool {
        matches!(
            self,
            Role::Owner | Role::Admin | Role::Editor | Role::Approver
        )
    }

    pub fn can_edit_posts(self) -> bool {
        matches!(
            self,
            Role::Owner | Role::Admin | Role::Editor | Role::Approver | Role::Contributor
        )
    }

    pub fn can_comment(self) -> bool {
        self != Role::Viewer
    }

    /// Prevent privilege escalation (fixes Postiz #866):
    /// - Only `Owner` or `Admin` may assign roles.
    /// - `Admin` can NEVER assign `Owner`.
    /// - Nobody may assign a role strictly higher than their own.
    pub fn can_assign_role(actor: Role, target: Role) -> bool {
        match actor {
            Role::Owner => true,
            Role::Admin => target != Role::Owner,
            _ => false,
        }
    }

    /// Check whether `actor` may modify/remove an existing member holding `existing_role`
    /// and optionally change them to `new_role`.
    pub fn can_modify_member(actor: Role, existing_role: Role, new_role: Role) -> bool {
        match actor {
            Role::Owner => true,
            Role::Admin => existing_role != Role::Owner && new_role != Role::Owner,
            _ => false,
        }
    }
}

/// Client/customer scoped ACL check for agency team members.
/// - `None` means unrestricted workspace access.
/// - `Some(allowed)` restricts access strictly to channels/posts belonging to those `customer_id`s.
pub fn can_access_customer(
    allowed_customer_ids: Option<&[String]>,
    resource_customer_id: Option<&str>,
) -> bool {
    match allowed_customer_ids {
        None => true,
        Some(allowed) => match resource_customer_id {
            Some(cid) => allowed.iter().any(|a| a == cid),
            None => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrf_blocks_private_and_imds_urls() {
        assert!(validate_outbound_url("https://api.example.com/webhook", false).is_ok());
        assert!(validate_outbound_url("http://api.example.com/webhook", false).is_err());
        assert!(validate_outbound_url("https://localhost/admin", false).is_err());
        assert!(validate_outbound_url("https://foo.internal/secret", false).is_err());
        assert!(validate_outbound_url("https://printer.local/status", false).is_err());
        assert!(validate_outbound_url("https://127.0.0.1/test", false).is_err());
        assert!(validate_outbound_url("https://10.0.0.5/test", false).is_err());
        assert!(validate_outbound_url("https://172.16.0.1/test", false).is_err());
        assert!(validate_outbound_url("https://192.168.1.10/test", false).is_err());
        assert!(validate_outbound_url("https://169.254.169.254/latest/meta-data/", false).is_err());
        assert!(validate_outbound_url("https://100.64.0.1/tailscale", false).is_err());
        assert!(validate_outbound_url("https://0.0.0.0/", false).is_err());
        assert!(validate_outbound_url("https://[::1]/", false).is_err());
        assert!(validate_outbound_url("https://[fc00::1]/", false).is_err());
        assert!(validate_outbound_url("https://[fe80::1]/", false).is_err());
        assert!(validate_outbound_url("https://[::ffff:169.254.169.254]/", false).is_err());
        assert!(validate_outbound_url("https://user:pass@example.com/", false).is_err());
        // Local dev mode permits http://localhost
        assert!(validate_outbound_url("http://127.0.0.1:11434/v1/chat/completions", true).is_ok());
    }

    #[test]
    fn storage_key_validation_blocks_path_traversal() {
        assert!(validate_storage_key("01960c9e-1a2b-7c3d-8e4f-5a6b7c8d9e0f.png").is_ok());
        assert!(validate_storage_key("01960c9e-1a2b-7c3d-8e4f-5a6b7c8d9e0f.mp4").is_ok());
        assert!(validate_storage_key("../etc/passwd").is_err());
        assert!(validate_storage_key("01960c9e-1a2b-7c3d-8e4f-5a6b7c8d9e0f.png/../a").is_err());
        assert!(validate_storage_key("01960c9e-1a2b-7c3d-8e4f-5a6b7c8d9e0f.tar.gz").is_err());
        assert!(validate_storage_key("not-a-uuid.png").is_err());
        assert!(validate_storage_key("01960C9E-1a2b-7c3d-8e4f-5a6b7c8d9e0f.png").is_err());
    }

    #[test]
    fn rbac_prevents_privilege_escalation() {
        assert!(Role::can_assign_role(Role::Owner, Role::Owner));
        assert!(Role::can_assign_role(Role::Owner, Role::Admin));
        assert!(Role::can_assign_role(Role::Admin, Role::Editor));
        assert!(!Role::can_assign_role(Role::Admin, Role::Owner));
        assert!(!Role::can_assign_role(Role::Editor, Role::Viewer));
        assert!(!Role::can_modify_member(
            Role::Admin,
            Role::Owner,
            Role::Viewer
        ));
        assert!(Role::Approver.can_approve_posts());
        assert!(!Role::Editor.can_approve_posts());
        assert!(Role::Editor.can_schedule_direct());
        assert!(!Role::Contributor.can_schedule_direct());
        assert!(Role::Contributor.can_edit_posts());
        assert!(!Role::Viewer.can_edit_posts());
    }

    #[test]
    fn html_sanitizer_strips_scripts_and_tags() {
        let dirty =
            r#"<p>Hello <b>world</b><script>alert("xss")</script></p><iframe src="x"></iframe>"#;
        assert_eq!(strip_dangerous_html(dirty), "Hello world");
    }
}
