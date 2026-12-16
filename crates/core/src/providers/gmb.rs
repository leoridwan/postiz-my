//! Google Business Profile provider (`gmb`).
//!
//! Uses Google OAuth 2.0 (`business.manage`), account/location `list_targets` via
//! Account Management v1 + Business Information v1, Local Posts v4 (`STANDARD`, `EVENT`, `OFFER`),
//! and Business Profile Performance v1 daily metrics.

use crate::ports::{HttpMethod, HttpRequest};
use crate::providers::{
    random_urlsafe, validate_against_capabilities, AnalyticsPoint, AnalyticsSeries, AuthKind,
    AuthTokenDetails, AuthUrlResponse, AuthenticateParams, Capabilities, EditorKind,
    IntegrationContext, MediaUploadMode, PostInput, ProviderError, ProviderRuntime, PublishOutcome,
    SocialProvider, TargetOption, ValidationIssue,
};
use async_trait::async_trait;
use serde_json::{json, Value};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const ACCOUNTS_BASE: &str = "https://mybusinessaccountmanagement.googleapis.com/v1";
const INFO_BASE: &str = "https://mybusinessbusinessinformation.googleapis.com/v1";
const LOCAL_POSTS_BASE: &str = "https://mybusiness.googleapis.com/v4";
const PERF_BASE: &str = "https://businessprofileperformance.googleapis.com/v1";
const PROVIDER_ID: &str = "gmb";

const SCOPES: &[&str] = &[
    "https://www.googleapis.com/auth/userinfo.profile",
    "https://www.googleapis.com/auth/userinfo.email",
    "https://www.googleapis.com/auth/business.manage",
];

pub struct GmbProvider;

fn map_net_err(err: crate::ports::AppError) -> ProviderError {
    ProviderError::Retryable {
        provider: PROVIDER_ID,
        message: err.to_string(),
        raw_body: String::new(),
    }
}

fn date_parts_from_unix(unix: i64) -> (i32, u32, u32) {
    use chrono::Datelike;
    let dt = chrono::DateTime::from_timestamp(unix, 0)
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
    (dt.year(), dt.month(), dt.day())
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
impl SocialProvider for GmbProvider {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            identifier: PROVIDER_ID,
            display_name: "Google Business Profile",
            tier: "P1",
            category: "local",
            color: "#4285F4",
            auth_kind: AuthKind::OAuth2,
            editor: EditorKind::Plain,
            media_upload_mode: MediaUploadMode::UrlPull,
            env_client_id_var: Some("GOOGLE_GMB_CLIENT_ID"),
            env_client_secret_var: Some("GOOGLE_GMB_CLIENT_SECRET"),
            required_scopes: SCOPES,
            custom_fields: &[],
            requires_two_step_target: true,
            supports_multi_target_add: true,
            supports_token_refresh: true,
            requires_proactive_cron_refresh: false,
            supports_idempotency_key: false,
            supports_text_only: true,
            supports_images: true,
            max_images: 1,
            supports_video: false,
            max_videos: 0,
            supports_mixed_media: false,
            supports_carousel: false,
            supports_stories: false,
            supports_threads_or_comments: false,
            supports_media_in_comments: false,
            supports_alt_text: false,
            supports_ai_disclosure: false,
            max_chars_text: 1_500,
            max_chars_with_media: 1_500,
            count_chars_as_graphemes: false,
            supports_account_analytics: true,
            account_analytics_days: &[7, 30, 90],
            supports_post_analytics: false,
            deprecated: false,
            caveats: &[
                "Google Cloud projects start at 0 QPM until approved for Google Business Profile API access.",
                "Local posts support STANDARD, EVENT, and OFFER updates with 0 or 1 photo (no video).",
                "Location-level daily performance metrics are supported; individual post metrics are not exposed by Google.",
            ],
        }
    }

    fn validate_post(
        &self,
        post: &PostInput,
        comments: &[PostInput],
    ) -> Result<(), Vec<ValidationIssue>> {
        let mut issues = validate_against_capabilities(&self.capabilities(), post, comments);
        if post.message.trim().is_empty() {
            issues.push(ValidationIssue {
                field: "content".into(),
                message: "Google Business Profile local posts require summary text.".into(),
            });
        }
        let topic = post
            .settings
            .get("topic_type")
            .and_then(|v| v.as_str())
            .unwrap_or("STANDARD");
        if topic.eq_ignore_ascii_case("EVENT") {
            let has_title = post
                .title
                .as_deref()
                .or_else(|| {
                    post.settings
                        .pointer("/event/title")
                        .and_then(|v| v.as_str())
                })
                .is_some_and(|s| !s.trim().is_empty());
            if !has_title {
                issues.push(ValidationIssue {
                    field: "title".into(),
                    message: "Google Business Profile EVENT posts require an event title.".into(),
                });
            }
        }
        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }

    fn classify_error(
        &self,
        status: u16,
        body: &str,
        retry_after_header: Option<u64>,
    ) -> ProviderError {
        let message = serde_json::from_str::<Value>(body)
            .ok()
            .and_then(|v| {
                v.pointer("/error/message")
                    .or_else(|| v.get("error_description"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| format!("Google Business Profile API error (HTTP {status})"));

        if status == 401 || body.contains("UNAUTHENTICATED") || body.contains("invalid_grant") {
            return ProviderError::RefreshNeeded {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
        if status == 429 || body.contains("RESOURCE_EXHAUSTED") {
            return ProviderError::RateLimited {
                provider: PROVIDER_ID,
                message,
                retry_after_secs: retry_after_header.or(Some(300)),
                raw_body: body.to_string(),
            };
        }
        if status >= 500 {
            return ProviderError::Retryable {
                provider: PROVIDER_ID,
                message,
                raw_body: body.to_string(),
            };
        }
        ProviderError::Fatal {
            provider: PROVIDER_ID,
            message,
            raw_body: body.to_string(),
        }
    }

    async fn generate_auth_url(
        &self,
        rt: &ProviderRuntime<'_>,
    ) -> Result<AuthUrlResponse, ProviderError> {
        let state = random_urlsafe(24);
        let scope = SCOPES.join(" ");
        let url = format!(
            "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&state={}",
            urlencoding::encode(&rt.config.client_id),
            urlencoding::encode(&rt.config.redirect_uri),
            urlencoding::encode(&scope),
            urlencoding::encode(&state),
        );
        Ok(AuthUrlResponse {
            url,
            state,
            code_verifier: None,
        })
    }

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing GOOGLE_GMB_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
                ("client_id".into(), rt.config.client_id.clone()),
                ("client_secret".into(), secret.to_string()),
                ("code".into(), params.code),
                ("grant_type".into(), "authorization_code".into()),
                ("redirect_uri".into(), rt.config.redirect_uri.clone()),
            ]))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Google OAuth response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let refresh_token = tok
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let ui_resp = rt
            .http
            .send(
                HttpRequest::new(
                    HttpMethod::Get,
                    "https://www.googleapis.com/oauth2/v2/userinfo",
                )
                .bearer(&access_token),
            )
            .await
            .map_err(map_net_err)?;
        let ui = ui_resp.json().unwrap_or_default();
        let id = ui
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("gmb-user")
            .to_string();
        let name = ui
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Google Business User")
            .to_string();
        let email = ui
            .get("email")
            .and_then(|v| v.as_str())
            .unwrap_or(&name)
            .to_string();
        let picture = ui
            .get("picture")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        Ok(AuthTokenDetails {
            account_id: id,
            name,
            username: email,
            picture_url: picture,
            access_token,
            refresh_token,
            expires_in_secs: tok
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(3600)),
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({ "requires_location_selection": true }),
        })
    }

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        let secret = rt
            .config
            .client_secret
            .as_deref()
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Missing GOOGLE_GMB_CLIENT_SECRET configuration".into(),
                raw_body: String::new(),
            })?;
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Post, TOKEN_URL).form(vec![
                ("client_id".into(), rt.config.client_id.clone()),
                ("client_secret".into(), secret.to_string()),
                ("refresh_token".into(), refresh_token.to_string()),
                ("grant_type".into(), "refresh_token".into()),
            ]))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let tok = resp.json().unwrap_or_default();
        let access_token = tok
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Google refresh response missing access_token".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        Ok(AuthTokenDetails {
            account_id: ctx.map(|c| c.account_id.clone()).unwrap_or_default(),
            name: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            username: ctx.map(|c| c.profile_handle.clone()).unwrap_or_default(),
            picture_url: None,
            access_token,
            refresh_token: Some(refresh_token.to_string()),
            expires_in_secs: tok
                .get("expires_in")
                .and_then(|v| v.as_i64())
                .or(Some(3600)),
            granted_scopes: SCOPES.iter().map(|s| s.to_string()).collect(),
            instance_url: None,
            metadata: json!({}),
        })
    }

    async fn list_targets(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
    ) -> Result<Vec<TargetOption>, ProviderError> {
        let acc_resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Get, format!("{ACCOUNTS_BASE}/accounts"))
                    .bearer(&ctx.access_token),
            )
            .await
            .map_err(map_net_err)?;
        if acc_resp.status >= 400 {
            return Err(self.classify_error(
                acc_resp.status,
                &acc_resp.text(),
                acc_resp.retry_after_secs(),
            ));
        }
        let mut out = Vec::new();
        let acc_val = acc_resp.json().unwrap_or_default();
        if let Some(accounts) = acc_val.get("accounts").and_then(|v| v.as_array()) {
            for acc in accounts {
                let Some(acc_name) = acc.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let loc_url = format!(
                    "{INFO_BASE}/{acc_name}/locations?readMask=name,title,storeCode&pageSize=100"
                );
                if let Ok(loc_resp) = rt
                    .http
                    .send(HttpRequest::new(HttpMethod::Get, loc_url).bearer(&ctx.access_token))
                    .await
                {
                    if loc_resp.status < 400 {
                        if let Ok(lv) = loc_resp.json() {
                            if let Some(locs) = lv.get("locations").and_then(|v| v.as_array()) {
                                for loc in locs {
                                    let Some(loc_name) = loc.get("name").and_then(|v| v.as_str())
                                    else {
                                        continue;
                                    };
                                    let title = loc
                                        .get("title")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or(loc_name);
                                    let full_resource = if loc_name.starts_with("accounts/") {
                                        loc_name.to_string()
                                    } else {
                                        format!("{acc_name}/{loc_name}")
                                    };
                                    let location_id =
                                        loc_name.rsplit('/').next().unwrap_or(loc_name);
                                    out.push(TargetOption {
                                        id: full_resource.clone(),
                                        name: title.to_string(),
                                        username: loc
                                            .get("storeCode")
                                            .and_then(|v| v.as_str())
                                            .map(|s| s.to_string()),
                                        picture_url: None,
                                        access_token: Some(ctx.access_token.clone()),
                                        metadata: json!({
                                            "account_name": acc_name,
                                            "location_name": loc_name,
                                            "location_id": location_id,
                                            "resource_path": full_resource,
                                        }),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        let resource = ctx
            .metadata
            .get("resource_path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&ctx.account_id);
        let topic_type = post
            .settings
            .get("topic_type")
            .and_then(|v| v.as_str())
            .unwrap_or("STANDARD")
            .to_ascii_uppercase();
        let language_code = post
            .settings
            .get("language_code")
            .and_then(|v| v.as_str())
            .unwrap_or("en");

        let mut body = json!({
            "languageCode": language_code,
            "summary": post.message,
            "topicType": topic_type,
        });

        if let Some(cta) = post
            .settings
            .get("call_to_action")
            .filter(|v| v.is_object())
        {
            body["callToAction"] = cta.clone();
        }
        if let Some(img) = post.media.iter().find(|m| m.is_image()) {
            body["media"] = json!([{
                "mediaFormat": "PHOTO",
                "sourceUrl": rt.media.public_https_url(img)?,
            }]);
        }
        if topic_type == "EVENT" || topic_type == "OFFER" {
            if let Some(ev) = post.settings.get("event").filter(|v| v.is_object()) {
                body["event"] = ev.clone();
            } else if let Some(title) = post.title.as_deref().filter(|s| !s.trim().is_empty()) {
                let (sy, sm, sd) = date_parts_from_unix(rt.now_unix);
                let (ey, em, ed) = date_parts_from_unix(rt.now_unix + 7 * 86_400);
                body["event"] = json!({
                    "title": title,
                    "schedule": {
                        "startDate": { "year": sy, "month": sm, "day": sd },
                        "endDate": { "year": ey, "month": em, "day": ed },
                    }
                });
            }
        }
        if topic_type == "OFFER" {
            if let Some(offer) = post.settings.get("offer").filter(|v| v.is_object()) {
                body["offer"] = offer.clone();
            }
        }

        let url = format!("{LOCAL_POSTS_BASE}/{resource}/localPosts");
        let resp = rt
            .http
            .send(
                HttpRequest::new(HttpMethod::Post, url)
                    .bearer(&ctx.access_token)
                    .json(body),
            )
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        if val.get("state").and_then(|v| v.as_str()) == Some("REJECTED") {
            return Err(ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "Google Business Profile rejected this local post for policy reasons."
                    .into(),
                raw_body: resp.text(),
            });
        }
        let name = val
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::Fatal {
                provider: PROVIDER_ID,
                message: "GMB localPosts response missing name".into(),
                raw_body: resp.text(),
            })?
            .to_string();
        let location_id = resource.rsplit('/').next().unwrap_or(resource);
        let release_url = val
            .get("searchUrl")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://business.google.com/locations/{location_id}"));

        Ok(PublishOutcome::Completed {
            post_id: name,
            release_url,
        })
    }

    async fn analytics(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        let clamped = days.clamp(1, 90) as i64;
        let (sy, sm, sd) = date_parts_from_unix(rt.now_unix - clamped * 86_400);
        let (ey, em, ed) = date_parts_from_unix(rt.now_unix);
        let location_id = ctx
            .metadata
            .get("location_id")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| ctx.account_id.rsplit('/').next().unwrap_or(&ctx.account_id));

        let url = format!(
            "{PERF_BASE}/locations/{location_id}:fetchMultiDailyMetricsTimeSeries?\
            dailyMetrics=WEBSITE_CLICKS&\
            dailyMetrics=CALL_CLICKS&\
            dailyMetrics=BUSINESS_DIRECTION_REQUESTS&\
            dailyMetrics=BUSINESS_IMPRESSIONS_DESKTOP_MAPS&\
            dailyMetrics=BUSINESS_IMPRESSIONS_MOBILE_MAPS&\
            dailyRange.startDate.year={sy}&dailyRange.startDate.month={sm}&dailyRange.startDate.day={sd}&\
            dailyRange.endDate.year={ey}&dailyRange.endDate.month={em}&dailyRange.endDate.day={ed}"
        );
        let resp = rt
            .http
            .send(HttpRequest::new(HttpMethod::Get, url).bearer(&ctx.access_token))
            .await
            .map_err(map_net_err)?;
        if resp.status >= 400 {
            return Err(self.classify_error(resp.status, &resp.text(), resp.retry_after_secs()));
        }
        let val = resp.json().unwrap_or_default();
        let mut out = Vec::new();
        if let Some(multi) = val
            .get("multiDailyMetricTimeSeries")
            .and_then(|v| v.as_array())
        {
            for group in multi {
                if let Some(series_list) = group
                    .get("dailyMetricTimeSeries")
                    .and_then(|v| v.as_array())
                {
                    for s in series_list {
                        let metric = s
                            .get("dailyMetric")
                            .and_then(|v| v.as_str())
                            .unwrap_or("METRIC");
                        let mut pts = Vec::new();
                        let mut total = 0.0;
                        if let Some(dated) = s
                            .pointer("/timeSeries/datedValues")
                            .and_then(|v| v.as_array())
                        {
                            for dv in dated {
                                let y = dv
                                    .pointer("/date/year")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(1970);
                                let m = dv
                                    .pointer("/date/month")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(1);
                                let d = dv
                                    .pointer("/date/day")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(1);
                                let date = format!("{y:04}-{m:02}-{d:02}");
                                let v = dv
                                    .get("value")
                                    .and_then(|x| {
                                        x.as_f64().or_else(|| {
                                            x.as_str().and_then(|st| st.parse::<f64>().ok())
                                        })
                                    })
                                    .unwrap_or(0.0);
                                total += v;
                                pts.push(AnalyticsPoint { date, value: v });
                            }
                        }
                        out.push(AnalyticsSeries {
                            label: metric.replace('_', " "),
                            metric_key: metric.to_ascii_lowercase(),
                            total,
                            points: pts,
                        });
                    }
                }
            }
        }
        Ok(out)
    }
}
