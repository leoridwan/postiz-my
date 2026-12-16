# postiz-my — Social Platform API Matrix & Rust `SocialProvider` Architecture

> **Status**: Phase 1 Research Specification  
> **Scope**: 13 P0 platforms (full production API implementation) + 9 P1 platforms (secondary/blog/community platforms)  
> **Target Runtimes**: Cloudflare Workers (`workers-rs` / `wasm32-unknown-unknown`, fetch-only outbound HTTP, 128 MB isolate RAM) **and** native self-hosted Rust (`tokio` + `reqwest`)  
> **Sources**: Audited from original Postiz TypeScript providers (`libraries/nestjs-libraries/src/integrations/social/*.provider.ts`, `social.abstract.ts`, `social.integrations.interface.ts`) and cross-checked against current official platform API documentation (2025–2026).

---

## 0. Cross-Cutting Runtime & Cloudflare Workers Constraints

Before diving into individual platforms, four architectural realities govern **every** provider in `postiz-my`:

1. **Fetch-Only Outbound HTTP (No Node SDKs, No Raw Sockets)**:
   - Original Postiz depends on `googleapis`, `twitter-api-v2`, `@atproto/api`, `node-telegram-bot-api`, `axios`, `form-data`, `sharp`, and `image-to-pdf`. None of those run on `wasm32-unknown-unknown`.
   - In `postiz-my`, every provider talks directly to the platform's REST/GraphQL/XRPC endpoints through a runtime-agnostic `HttpClient` trait backed by Cloudflare `worker::Fetch` (Wasm) and `reqwest` (native).
   - Cryptographic helpers (PKCE SHA-256, OAuth 1.0a HMAC-SHA1 if ever needed, Meta webhook HMAC-SHA256, AT Protocol DPoP ES256) use pure-Rust crates (`sha2`, `hmac`, `p256`, `base64`, `url`) that compile cleanly to Wasm.
2. **128 MB Isolate RAM Limit & Media Streaming**:
   - A Cloudflare Worker isolate shares **128 MB total RAM** (V8 + Wasm linear memory) across concurrent requests. Buffering a 50–500 MB video in memory will OOM-kill the isolate.
   - **URL-Pull platforms** (Facebook, Instagram, Threads, TikTok Photos, Pinterest Images, GMB, Slack image blocks, Lemmy thumbnails, Dev.to/Hashnode covers) require a **publicly reachable HTTPS URL with no redirects** — served directly from Cloudflare R2 (custom domain / public bucket / signed URL).
   - **Chunked/Resumable platforms** (X v2 video, LinkedIn video, TikTok `FILE_UPLOAD` video, YouTube resumable video) must read **byte ranges directly from R2 (`Object::get_range`) or HTTP `Range` GET** (1–10 MB per chunk) so only one chunk is ever resident in memory.
   - **Single-shot multipart/binary platforms** (Discord, Telegram, Mastodon, Bluesky, Reddit S3 lease, Pinterest video S3, Tumblr, Dribbble, WordPress) must either stream R2 body streams directly into `fetch` or enforce an honest Wasm ceiling (e.g., <= 25–50 MB on CF Workers Free/Paid, higher on native self-hosted).
   - **No `sharp` / `image-to-pdf` in Wasm**: Image resizing/format conversion (Bluesky 2 MB image cap, LinkedIn 36 MP cap, TikTok 1080px photo cap, LinkedIn PDF carousel) must either happen client-side in the browser before upload, via Cloudflare Images / R2 Transform, or via lightweight pure-Rust crates (`image` / `lopdf`) gated behind size limits (native or dedicated media worker).
3. **Durable Async Publishing (No In-Request `sleep` Loops)**:
   - Original Postiz migrated long polling loops out of `post()` into `postPending()` -> `checkPostStatus()` -> `finalizePost()` because video transcoding on Instagram, Threads, Facebook Stories, TikTok, X, LinkedIn, Pinterest, Mastodon, and Bluesky takes 10 seconds to 10+ minutes.
   - Cloudflare Workers cannot hold a request open for 8 minutes; `postiz-my` **must** use a first-class durable state machine (Cloudflare Workflows / Queues + D1/Postgres or native Tokio job runner) calling `post()` -> `check_post_status()` -> `finalize_post()`.
   - For platforms without idempotency keys (X, LinkedIn, Pinterest, Facebook Stories, Bluesky, Reddit), preserve Postiz's **arm -> confirm -> publish** handshake so an unknown-outcome crash never double-posts.
4. **SSRF Protection**:
   - For user-supplied instance URLs (Mastodon Custom, Bluesky PDS, WordPress, Lemmy) and user-supplied media URLs, validate schemes (`https://` only in prod) and block private/loopback/link-local/metadata IP ranges before every outbound fetch (native via custom DNS resolver; CF Workers inherently block private IPs on external `fetch`, plus explicit hostname/URL validation).

---

## 1. P0 Platforms (Must-Have, Full Production API Implementation)

---

### 1.1 Facebook Pages (`facebook`)

- **API Version**: Meta Graph API `v25.0` (standard; `v27.0` available in late 2026 — AI disclosure edit `is_ai_generated` requires `v27.0+`). Base URL: `https://graph.facebook.com/v25.0`.
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code + Long-Lived User Token exchange + Page Access Token derivation (2-step: `is_between_steps = true`, `multi_add = true`).
  - **Authorize URL**: `https://www.facebook.com/v25.0/dialog/oauth?client_id={FACEBOOK_APP_ID}&redirect_uri={REDIRECT}&state={STATE}&scope={SCOPES_CSV}&auth_type=rerequest`
  - **Token URL (Short-lived)**: `GET https://graph.facebook.com/v25.0/oauth/access_token?client_id={ID}&client_secret={SECRET}&redirect_uri={REDIRECT}&code={CODE}`
  - **Long-Lived User Token Exchange**: `GET https://graph.facebook.com/v25.0/oauth/access_token?grant_type=fb_exchange_token&client_id={ID}&client_secret={SECRET}&fb_exchange_token={SHORT_TOKEN}`
  - **Page Discovery & Page Token**: `GET /me/accounts?fields=id,username,name,access_token,picture.type(large)&limit=100` + Business Manager fallback `GET /me/businesses` -> `/{biz_id}/owned_pages` & `/{biz_id}/client_pages`.
  - **PKCE**: Not required (server-side secret flow).
  - **Required Scopes**: `pages_show_list`, `business_management`, `pages_manage_posts`, `pages_manage_engagement`, `pages_read_engagement`, `read_insights`. Optional (automations): `pages_manage_metadata`, `pages_messaging`.
  - **Token Lifetime**: Short-lived user token ~1–2h; long-lived user token ~60 days; **Page Access Token derived from a long-lived user token does NOT expire** (valid until user changes password, revokes app, or loses Page role). No programmatic refresh endpoint — `no_refresh_before_call = true`; on revocation, user must reconnect.
  - **Env Vars**: `FACEBOOK_APP_ID`, `FACEBOOK_APP_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Text / Link / Multi-Photo Feed Post**:
    1. For each image: `POST /{page_id}/photos?access_token={PAGE_TOKEN}` JSON: `{ "url": "<R2_PUBLIC_URL>", "published": false }` -> returns `{ "id": "<photo_id>" }`.
    2. Publish feed post: `POST /{page_id}/feed?access_token={PAGE_TOKEN}&fields=id,permalink_url` JSON:
       ```json
       {
         "message": "Post body",
         "published": true,
         "link": "https://optional-link.example",
         "text_format_preset_id": "optional_preset_if_no_media_and_len<=130",
         "attached_media": [{ "media_fbid": "<photo_id>" }]
       }
       ```
       Returns `{ "id": "{page_id}_{post_id}", "permalink_url": "..." }`.
    3. Optional AI label (v27.0+): `POST /v27.0/{post_id}?access_token={PAGE_TOKEN}` JSON `{ "is_ai_generated": true }` (best-effort; never fail live post).
  - **Video / Reel Feed Post**:
    - `POST /{page_id}/videos?access_token={PAGE_TOKEN}&fields=id,permalink_url` JSON: `{ "file_url": "<R2_PUBLIC_URL>", "description": "Caption", "title": "Optional title", "published": true }` -> returns `{ "id": "<video_id>" }`. URL: `https://www.facebook.com/reel/{video_id}`.
    - Optional AI label: poll `GET /{video_id}?fields=status` until `status.video_status == "ready"`, then fetch `/{video_id}?fields=post_id` and `POST /v27.0/{page_id}_{post_id}` with `{ "is_ai_generated": true }`.
  - **Photo Story**:
    1. `POST /{page_id}/photos` `{ "url": "<R2_URL>", "published": false }` -> `{ "id": "<photo_id>" }`
    2. `POST /{page_id}/photo_stories?photo_id={photo_id}&is_ai_generated=true&access_token={PAGE_TOKEN}` -> `{ "post_id": "..." }`
  - **Video Story**:
    1. `POST /{page_id}/video_stories?upload_phase=start&access_token={PAGE_TOKEN}` -> `{ "video_id", "upload_url" }`
    2. `POST {upload_url}` Headers: `Authorization: OAuth {PAGE_TOKEN}`, `file_url: <R2_PUBLIC_URL>`
    3. Poll `GET /{video_id}?fields=status` until `status.video_status` is `"upload_complete"` or `"ready"` (error if `"error"`).
    4. `POST /{page_id}/video_stories?upload_phase=finish&video_id={video_id}&access_token={PAGE_TOKEN}` -> `{ "post_id": "..." }`.
  - **First Comment / Reply**:
    - `POST /{post_id_or_comment_id}/comments?access_token={PAGE_TOKEN}&fields=id,permalink_url` JSON: `{ "message": "...", "attachment_url": "optional_image_url" }`.
  - **Media Upload Flow**: **100% URL-pull** (`url` / `file_url`). Requires publicly accessible HTTPS R2 URLs.
  - **Limits**: Text up to **63,206 chars** (~130 chars if using `text_format_preset_id`); Photos < 4 MB (JPG/PNG recommended for `/photos`); Stories require >= 1 media (each media publishes as a separate story); Videos up to 10 GB / 240 min on Graph API (Reels up to 90s).
  - **Rate Limits**: Graph API BUC (Business Use Case) limit: `4800 * number_of_engaged_users` calls/24h (min 200 calls/hr/user); monitored via `X-Business-Use-Case-Usage` header.
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `read_insights`, `pages_read_engagement`. Requires Page to have >= 100 likes/followers for some insights. Max 90-day range per request, 2-year lookback.
  - **Account/Page Analytics**: `GET /{page_id}/insights?metric=page_total_media_view_unique,page_media_view,page_post_engagements,page_daily_follows&period=day&since={unix}&until={unix}`
    - *Important 2026 Deprecation*: `page_impressions_unique`, `page_posts_impressions_unique`, and `page_video_views` were retired by Meta on 2026-06-15; use `page_total_media_view_unique` and `page_media_view` (v23.0+).
  - **Post Analytics**:
    - Feed posts (`{page_id}_{post_id}` contains `_`): `GET /{post_id}/insights?metric=post_total_media_view_unique,post_reactions_by_type_total,post_clicks,post_clicks_by_type`
    - Videos/Reels (bare numeric `video_id`, NO `insights` edge): `GET /{video_id}/video_insights?metric=total_video_views,total_video_reactions_by_type_total,fb_reels_total_plays,post_video_likes_by_reaction_type,post_video_social_actions`
    - Stories: No usable post-level insights edge (returns `(#100) nonexisting field`).
- **Error Codes Classification**:
  - `RefreshNeeded`: `"Error validating access token"`, `REVOKED_ACCESS_TOKEN`, code `190`, subcode `490`, subcode `1404078` (Page Publishing Auth required), `"must be granted before impersonating"`, `"Unpublished posts must be posted to a page as the page itself"`.
  - `RateLimited`: HTTP `429`, code `4` / `17` / `32` / `613`, subcode `1390008` (posting too fast).
  - `Retryable`: HTTP `5xx`, `"Sorry, something went wrong"`, code `1`/`2` transient Graph errors.
  - `Fatal`: `(#200)` missing permissions, subcode `459` (security checkpoint), `492` (user lost Page role), `33` (object does not exist), `1366046` (photo >4MB/invalid), `1366051` (duplicate photos), `1346003`/`1404102` (policy violation), `1404006`/`4854002` (identity check), `1404112` (account limited), `1609008` (fb.com link), `2061006` (invalid URL), `2069019` (invalid file).
- **Cloudflare Workers Notes**:
  - Excellent fit — all media uses URL-pull from R2; zero heavy buffers in Worker memory.
  - Video stories require durable async polling (`check_post_status`) + arm-confirm-publish handshake in `finalize_post` (no API exists to check if a story was already published).
- **Honest Capability Flags**:
  - Supports: Text, single/multi-photo feed posts, single video/reel, photo/video stories, first comment + reply chain, Page & post analytics, AI disclosure, comment/DM webhooks.
  - **Does NOT support**: Mixed photo+video carousels in a single feed post via Graph API; personal Facebook profiles (Meta permanently discontinued personal profile publishing APIs — Pages only); Story analytics; programmatic token refresh without user re-auth.

---

### 1.2 Instagram — Graph API (`instagram`) & Standalone Instagram Login (`instagram-standalone`)

Both variants share the exact same Container Publishing and Insights API (`v25.0`), differing only in **Auth host**, **Graph host**, **Token refresh**, and **2 feature restrictions**.

#### Auth Comparison
| Aspect | `instagram` (Facebook Login / Graph API) | `instagram-standalone` (Instagram Login) |
|---|---|---|
| **Graph Host** | `graph.facebook.com` | `graph.instagram.com` |
| **Authorize URL** | `https://www.facebook.com/v25.0/dialog/oauth` (`auth_type=rerequest`) | `https://www.instagram.com/oauth/authorize?enable_fb_login=0&...` |
| **Token URL** | `GET https://graph.facebook.com/v25.0/oauth/access_token` | `POST https://api.instagram.com/oauth/access_token` (multipart/form) |
| **Long-Lived Exchange** | `GET graph.facebook.com/v25.0/oauth/access_token?grant_type=fb_exchange_token` | `GET graph.instagram.com/access_token?grant_type=ig_exchange_token` |
| **Refresh Token** | None (`no_refresh_before_call = true`; Page token doesn't expire; store `{page_token}___{user_token}` or separate columns) | `GET graph.instagram.com/refresh_access_token?grant_type=ig_refresh_token&access_token={TOKEN}` (must refresh via cron before 60-day expiry; renew at ~58 days) |
| **Scopes** | `instagram_basic`, `pages_show_list`, `pages_read_engagement`, `business_management`, `instagram_content_publish`, `instagram_manage_comments`, `instagram_manage_insights` (+ optional `pages_manage_metadata`, `instagram_manage_messages`) | `instagram_business_basic`, `instagram_business_content_publish`, `instagram_business_manage_comments`, `instagram_business_manage_insights` (+ optional `instagram_business_manage_messages`) |
| **Account Discovery** | 2-step (`is_between_steps = true`): `/me/accounts?fields=instagram_business_account,...` + Business Manager pages | 1-step (`is_between_steps = false`): `GET graph.instagram.com/v25.0/me?fields=user_id,username,name,profile_picture_url` |
| **Env Vars** | `FACEBOOK_APP_ID`, `FACEBOOK_APP_SECRET` | `INSTAGRAM_APP_ID`, `INSTAGRAM_APP_SECRET` |
| **PKCE** | No | No |
| **Exclusive Features** | Supports `is_paid_partnership`, Reels `audio_configuration` & `ig_audio` search, `debug_token` scope inspection | Simpler onboarding (no Facebook Page required!); **does NOT support** `is_paid_partnership` or `audio_configuration` |

- **Publishing Endpoints & Request Shapes** (host = `graph.facebook.com` or `graph.instagram.com`):
  - **Step 1 — Create Media Container**: `POST https://{host}/v25.0/{ig_id}/media` (query params or form-encoded):
    - Single Image: `image_url={R2_URL}&caption={TEXT}&alt_text={ALT<=1000}&collaborators=["handle"]&is_ai_generated=true`
    - Single Video (Reel): `video_url={R2_URL}&media_type=REELS&caption={TEXT}&cover_url={THUMB_URL}` (or `thumb_offset={ms}`) `&collaborators=[...]&trial_params={"graduation_strategy":"MANUAL"|"SS_PERFORMANCE"}&audio_configuration={...}`
    - Story (Image/Video): `image_url={R2_URL}&media_type=STORIES` or `video_url={R2_URL}&media_type=STORIES` (no caption, no alt_text, no collaborators; multiple media = separate story publishes).
    - Carousel Child (2–20 items): `image_url={URL}&is_carousel_item=true&alt_text={ALT}` OR `video_url={URL}&media_type=VIDEO&is_carousel_item=true&thumb_offset={ms}` (do NOT pass `caption`, `collaborators`, `is_ai_generated`, or `is_paid_partnership` on child items — Meta rejects them).
    - Returns `{ "id": "<container_id>" }`. (Retry up to 3x on transient `2207032` during creation.)
  - **Step 2 — Poll Container Status**: `GET https://{host}/v25.0/{container_id}?fields=status_code,status&access_token={TOKEN}`
    - Values: `IN_PROGRESS` (keep polling), `FINISHED` (ready), `PUBLISHED` (already live — idempotency guard!), `ERROR` / `EXPIRED` (fail).
  - **Step 3 (Carousel only) — Create Parent Container**:
    - `POST https://{host}/v25.0/{ig_id}/media?media_type=CAROUSEL&children={id1,id2,...}&caption={TEXT}&collaborators=[...]&is_ai_generated=true` -> poll until `FINISHED`.
  - **Step 4 — Publish Container**:
    - `POST https://{host}/v25.0/{ig_id}/media_publish?creation_id={container_id}&access_token={TOKEN}` -> `{ "id": "<media_id>" }`.
    - *Critical Production Edge Case*: Meta occasionally returns `2207051` ("action blocked") or `2207032` on `media_publish` **even after publishing the container**. Always probe container `status_code` for `PUBLISHED` before marking failed!
    - Fetch permalink best-effort: `GET /{media_id}?fields=permalink`.
  - **First Comment**: `POST https://{host}/v25.0/{media_id}/comments?message={TEXT}&access_token={TOKEN}` -> `{ "id": "<comment_id>" }`.
  - **Media Upload Flow**: **URL-pull** from public HTTPS R2 URL. (Resumable `rupload.facebook.com` exists for Reels, not needed when R2 serves public URLs.)
  - **Limits**: Caption **2,200 chars**; Alt text **1,000 chars** (images only); Carousel **2–20 items** (images + videos); Image max 8 MB, JPEG/PNG, aspect ratio `4:5` to `1.91:1` (max width 1920px); Video/Reels max 300 MB (up to 1 GB resumable), 1920px width, 25 Mbps bitrate, 3s–15min; Stories max 60s video.
  - **Rate Limits**: **25–50 published posts per 24h** (25 standard, 50/100 on newer Graph API tiers — check `GET /{ig_id}/content_publishing_limit`); API calls `200 * active_users / hour`.
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `instagram_manage_insights` (`instagram`) / `instagram_business_manage_insights` (`instagram-standalone`).
  - **Account Analytics** (`[7, 30]` days; `follower_count` only retains last 30 days):
    - `GET /{ig_id}/insights?metric=follower_count,reach&period=day&since={unix}&until={unix}`
    - `GET /{ig_id}/insights?metric_type=total_value&metric=likes,views,comments,shares,saves,replies&period=day&since={unix}&until={unix}`
    - `GET /{ig_id}/insights?metric_type=total_value&metric=accounts_engaged,reposts,total_interactions&period=day&since={unix}&until={unix}`
    - Breakdowns (must be requested separately): `breakdown=media_product_type`, `breakdown=follow_type` (reach), `breakdown=follower_type` (views).
  - **Post Analytics**: First `GET /{media_id}?fields=media_product_type`, then `GET /{media_id}/insights?metric=...`:
    - `REELS`: `views,reach,saved,likes,comments,shares` + `reposts,total_interactions,ig_reels_avg_watch_time,ig_reels_video_view_total_time,reels_skip_rate`.
    - `STORY`: `views,reach,shares` + `replies,total_interactions,follows,profile_visits,navigation` (`breakdown=story_navigation_action_type`).
    - `FEED`/`CAROUSEL`: `views,reach,saved,likes,comments,shares` + `reposts,total_interactions,follows,profile_visits` + `profile_activity` (`breakdown=action_type`).
- **Error Codes Classification**:
  - `RefreshNeeded`: `REVOKED_ACCESS_TOKEN`, subcode `33`, `"session has been invalidated"`, `"the user is not an instagram business"`.
  - `Disconnect`: `"You cannot access the app till you log in to"`, `"Session key is malformed"` (Meta checkpoint — refresh cannot fix).
  - `RateLimited`: HTTP `429`, `2207042` (daily publishing cap), `"Page request limit reached"`, `2207078` (Trial Reel limit).
  - `Retryable`: HTTP `5xx`, `"An unknown error occurred"`, `2207052` (media fetch failed), `2207027` (media not ready), `2207082` (transient video audio processing).
  - `Fatal`: `2207001` (spam), `2207004` (image too large), `2207005`/`2207026`/`2207023` (unsupported format), `2207009`/`36003` (bad aspect ratio), `36001` (invalid resolution), `2207010` (caption too long), `2207018` (bad collaborator handle — strip leading `@`!), `2207028` (carousel invalid), `2207050` (user restricted), `2207051` (blocked — probe status first!), `2207053` (video >300MB/bitrate), `2207081` (no Trial Reels support), `(#200)` missing permissions.
- **Cloudflare Workers Notes**:
  - Full compatibility — URL-pull from R2 + durable polling via `check_post_status`/`finalize_post`.
  - Note `instagram-standalone` requires a scheduled cron refresh every ~50 days (`refresh_access_token` fails once a token has already expired!).
- **Honest Capability Flags**:
  - Supports: Single image, single video (Reel), Trial Reels, carousels (2–20 mixed), Stories (1 media per story), first comment, account & post analytics, collaborator tagging, alt text (images), AI disclosure, comment/DM webhooks.
  - **Does NOT support**: Text-only posts (media is mandatory); personal Instagram accounts (Professional Business/Creator accounts only); video alt text; story captions/links via API; `audio_configuration` or `is_paid_partnership` on `instagram-standalone`.

---

### 1.3 X / Twitter (`x`)

- **API Version**: X API v2 (`https://api.x.com/2/...`).
- **Auth Flow**:
  - **Recommended Type**: **OAuth 2.0 Authorization Code with PKCE** (`S256` challenge). *(Legacy OAuth 1.0a HMAC-SHA1 exists in original Postiz when `X_OAUTH_VERSION !== '2'`, using `X_API_KEY`/`X_API_SECRET`, non-expiring tokens — `postiz-my` should standardize on OAuth 2.0 PKCE + v2 media upload, optionally keeping OAuth 1.0a only if legacy migration is needed.)*
  - **Authorize URL**: `https://x.com/i/oauth2/authorize?response_type=code&client_id={X_CLIENT_ID}&redirect_uri={REDIRECT}&scope={SCOPES_SPACE}&state={STATE}&code_challenge={S256}&code_challenge_method=S256`
  - **Token / Refresh URL**: `POST https://api.x.com/2/oauth2/token` (`Content-Type: application/x-www-form-urlencoded`, `Authorization: Basic base64(X_CLIENT_ID:X_CLIENT_SECRET)` for confidential clients).
  - **PKCE**: **Mandatory** (`code_verifier` 43–128 chars, `code_challenge = BASE64URL(SHA256(verifier))`).
  - **Required Scopes**: `tweet.read`, `tweet.write`, `users.read`, `media.write` (**mandatory for v2 media upload!**), `like.read`, `offline.access` (mandatory for refresh tokens).
  - **Token Lifetime**: Access token **2 hours (7,200s)**. Refresh token valid for **6 months** and **rotates on every refresh** (single-use — must atomically persist the new `refresh_token` immediately; concurrent refresh races invalidate the token!).
  - **Profile Lookup**: `GET https://api.x.com/2/users/me?user.fields=username,verified,verified_type,profile_image_url,name`.
  - **Env Vars**: `X_CLIENT_ID`, `X_CLIENT_SECRET` (optional legacy: `X_API_KEY`, `X_API_SECRET`).
- **Publishing Endpoints & Request Shapes**:
  - **Media Upload (X API v2 Chunked — works with OAuth 2.0 `media.write`!)**:
    1. **Initialize**: `POST https://api.x.com/2/media/upload/initialize` JSON:
       ```json
       { "media_type": "video/mp4", "total_bytes": 10485760, "media_category": "tweet_video" }
       ```
       (`media_category`: `tweet_image`, `tweet_gif`, `tweet_video`). Returns `{ "data": { "id": "<media_id>" } }`.
    2. **Append**: `POST https://api.x.com/2/media/upload/{media_id}/append` (`multipart/form-data`: `segment_index` = `0, 1, ...`, `media` = binary chunk <= 5 MB; Postiz uses 1 MB chunks).
    3. **Finalize**: `POST https://api.x.com/2/media/upload/{media_id}/finalize` -> returns `{ "data": { "id": "...", "processing_info": { "state": "pending"|"in_progress"|"succeeded"|"failed", "check_after_secs": 5 } } }`.
    4. **Poll Status** (if `processing_info` present & != `succeeded`): `GET https://api.x.com/2/media/upload?command=STATUS&media_id={media_id}`.
    - *(For small images <= 5 MB, `POST https://api.x.com/2/media/upload` single-shot multipart with `media`, `media_category`, `media_type` also works, or use the uniform chunked flow.)*
  - **Create Tweet**: `POST https://api.x.com/2/tweets` JSON:
    ```json
    {
      "text": "Hello world",
      "media": { "media_ids": ["1234567890"] },
      "reply": { "in_reply_to_tweet_id": "optional_parent_id_for_threads" },
      "reply_settings": "following|mentionedUsers|subscribers|verified",
      "community_id": "optional_id",
      "share_with_followers": true,
      "made_with_ai": false,
      "paid_partnership": false
    }
    ```
    Returns `{ "data": { "id": "<tweet_id>", "text": "..." } }`. URL: `https://x.com/{username}/status/{id}`.
  - **Threads / Comments**: Chain `POST /2/tweets` with `reply: { in_reply_to_tweet_id: prev_id }`.
  - **Long-Form X Articles (Premium only)**: `POST /2/articles/draft` (Draft.js snake_case `content_state` + `cover_media`) -> `POST /2/articles/{draft_id}/publish` (returns `{ data: { post_id } }`).
  - **Media Upload Flow**: **Chunked multipart upload** (1–4 MB chunks read via R2 range GET). No URL-pull.
  - **Limits**: **280 chars** standard (**4,000–25,000 chars** X Premium; URLs count as 23 chars via t.co); max **4 images** OR **1 GIF** OR **1 video** per tweet; Images <= 5 MB (JPEG/PNG/WebP/GIF); GIF <= 15 MB; Video <= 512 MB / 140s standard (up to 10m–2h+ on Premium).
  - **Rate Limits**: Heavily tier-dependent (Free / Basic / Pro / Pay-per-use). `POST /2/tweets`: ~100–200 req/15m per user (Free tier capped at **500 posts/month** per app/17 posts/24h per user; Basic/Pro 300 posts/3h per user). Media upload: ~1,875 req/15m. Monitor `x-rate-limit-remaining` & `x-rate-limit-reset` headers.
- **Analytics Endpoints & Scopes**:
  - **Warning**: X API v2 **bills / gates read endpoints** on paid tiers (Free tier has almost no read access; `DISABLE_X_ANALYTICS` flag recommended!).
  - **Scopes**: `tweet.read`, `users.read`.
  - **Account Analytics** (aggregated from user timeline): `GET /2/users/{id}/tweets?tweet.fields=public_metrics&exclude=replies,retweets&start_time={ISO}&end_time={ISO}&max_results=100` (paginated up to 3,200 tweets). Sums `impression_count`, `like_count`, `retweet_count`, `reply_count`, `quote_count`, `bookmark_count`.
  - **Post Analytics**: `GET /2/tweets/{id}?tweet.fields=public_metrics,created_at` (plus `non_public_metrics`/`organic_metrics` for own tweets < 30 days old).
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `"Unauthorized"`, `"Unsupported Authentication"`.
  - `RateLimited`: HTTP `429`, `"Too Many Requests"`, `"usage-capped"`.
  - `Retryable`: HTTP `500`/`502`/`503`/`504`, `"Service Unavailable"`.
  - `Fatal`: `"user-suspended"`, `"temporarily locked"`, `"duplicate-rules"`, `"not allowed to create a Tweet"` (duplicate), `"maximum of 4 items"`, `"maximum of one cashtag"`, `"invalid URL"`, `"video longer than 2 minutes"`, `"Your media IDs are invalid"`, `"not authorized to create or publish articles"`, `"Crypto addresses are prohibited"`.
- **Cloudflare Workers Notes**:
  - Chunked upload (1–4 MB R2 ranges) keeps Worker RAM well under 128 MB, **but** uploading a 512 MB video = 512 subrequests (exceeds CF Free plan 50-subrequest cap -> requires Paid plan 10k subrequests OR 4 MB chunks + durable multi-step upload batching).
  - **Do NOT replicate** original Postiz's `sharp().resize(1000).gif()` conversion for tweet images (it used `sharp` and bloated images into GIFs!). Upload original JPEG/PNG/WebP bytes directly to v2 media upload.
  - Must serialize OAuth 2.0 refresh token rotation (single-use refresh tokens) via DB lock / Durable Object!
  - Use **arm -> confirm -> publish** handshake for `POST /2/tweets` (no idempotency key).
- **Honest Capability Flags**:
  - Supports: Text, up to 4 images, 1 GIF, 1 video, threads/replies, reply settings, communities, polls (`poll: { options, duration_minutes }`), AI/paid-partnership flags, long-form Articles (Premium only), post & timeline-aggregated analytics (paid API tier only).
  - **Does NOT support**: Mixed video + image in one tweet (via standard post); editing tweets via Free/Basic API; free-tier analytics reads; non-rotating refresh tokens.

---

### 1.4 LinkedIn — Personal (`linkedin`) & Organization Pages (`linkedin-page`)

- **API Version**: LinkedIn Marketing / Community Management REST API. **Mandatory headers on all `/rest/*` calls**:
  - `LinkedIn-Version: 202611` (YYYYMM format; each monthly version supported ~1–2 years — make configurable via env/constant!).
  - `X-Restli-Protocol-Version: 2.0.0`.
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code (`linkedin`: 1-step; `linkedin-page`: 2-step `is_between_steps = true`, `multi_add = true`).
  - **Authorize URL**: `https://www.linkedin.com/oauth/v2/authorization?response_type=code&client_id={LINKEDIN_CLIENT_ID}&redirect_uri={REDIRECT}&state={STATE}&scope={SCOPES_SPACE}`
  - **Token / Refresh URL**: `POST https://www.linkedin.com/oauth/v2/accessToken` (`application/x-www-form-urlencoded`: `grant_type=authorization_code|refresh_token`, `client_id`, `client_secret`, `code|refresh_token`, `redirect_uri`).
  - **PKCE**: Optional / not required for confidential server apps.
  - **Scopes**:
    - Personal (Share on LinkedIn + Sign In with LinkedIn using OpenID Connect): `openid`, `profile`, `w_member_social` (+ `r_basicprofile` if approved for vanityName via `/v2/me`).
    - Organization Pages (Community Management API — requires LinkedIn App review!): `rw_organization_admin`, `w_organization_social`, `r_organization_social`.
  - **Identity & Org Discovery**:
    - Member: `GET https://api.linkedin.com/v2/userinfo` -> `{ sub, name, picture }` + optional `GET https://api.linkedin.com/v2/me` -> `{ vanityName }`.
    - Orgs: `GET https://api.linkedin.com/v2/organizationalEntityAcls?q=roleAssignee&state=APPROVED&projection=(elements*(role,organizationalTarget~(localizedName,vanityName,logoV2(original~:playableStreams))))` (filter roles `ADMINISTRATOR`, `CONTENT_ADMINISTRATOR`).
  - **Token Lifetime**:
    - Access token: **60 days** (`5,184,000`s).
    - Refresh token: **ONLY issued to approved Marketing Developer Platform (MDP) / Community Management partners** (valid **365 days**; refreshing does not extend root 365-day expiry). Standard self-serve apps receive **NO refresh token** and require user re-authorization every 60 days!
  - **Env Vars**: `LINKEDIN_CLIENT_ID`, `LINKEDIN_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Media Upload**:
    - Endpoint depends on type: `POST https://api.linkedin.com/rest/{images|videos|documents}?action=initializeUpload`
    - Request JSON:
      ```json
      {
        "initializeUploadRequest": {
          "owner": "urn:li:person:{id}", // or "urn:li:organization:{id}"
          "fileSizeBytes": 12345678,     // videos only
          "uploadCaptions": false,       // videos only
          "uploadThumbnail": false       // videos only
        }
      }
      ```
    - **Images / Documents (PDF)**: Single-shot `PUT {uploadUrl}` with full binary body (do NOT chunk — multiple PUTs overwrite the URL!).
    - **Videos**: Chunked `PUT {uploadInstructions[i].uploadUrl}` (use `uploadInstructions` part URLs & ranges returned by LinkedIn — typically ~4 MB parts, or 2 MB chunks), collect `ETag` response header from each PUT, then call:
      `POST https://api.linkedin.com/rest/videos?action=finalizeUpload` JSON `{ "finalizeUploadRequest": { "video": "<urn>", "uploadToken": "", "uploadedPartIds": ["etag1", ...] } }`.
    - **Status Polling**: `GET https://api.linkedin.com/rest/{videos|images|documents}/{url_encoded_urn}` until `status == "AVAILABLE"` (fail on `"PROCESSING_FAILED"`).
      - *Critical Quirk*: Personal (`w_member_social`) tokens are **write-only** on `/rest/images` and `/rest/documents` GET — they can ONLY poll `/rest/videos`; for personal images/docs wait a short grace delay (~5–15s) before publishing. Organization tokens can poll all three.
  - **Create Post**: `POST https://api.linkedin.com/rest/posts` JSON:
    ```json
    {
      "author": "urn:li:person:{id}",
      "commentary": "Escaped Little Text commentary...",
      "visibility": "PUBLIC",
      "distribution": {
        "feedDistribution": "MAIN_FEED",
        "targetEntities": [],
        "thirdPartyDistributionChannels": []
      },
      "content": {
        // Single image/video/document:
        "media": { "id": "urn:li:image:...", "title": "optional_for_pdf" }
        // OR Multi-image (2-20 images):
        // "multiImage": { "images": [{ "id": "urn:li:image:..." }] }
      },
      "lifecycleState": "PUBLISHED",
      "isReshareDisabledByAuthor": false
    }
    ```
    - Returns HTTP `201 Created`; post URN is in the **`x-restli-id` response header** (body is empty!). URL: `https://www.linkedin.com/feed/update/{x-restli-id}`.
    - *Critical Text Quirk*: Post `commentary` uses LinkedIn's **Little Text** format — characters `\ < > # ~ _ | [ ] * ( ) { } @` must be backslash-escaped EXCEPT inside `@[Org Name](urn:li:organization:123)` mention tokens!
  - **First Comment**: `POST https://api.linkedin.com/rest/socialActions/{encoded_post_urn}/comments` JSON: `{ "actor": "urn:li:...", "object": "{post_urn}", "message": { "text": "Plain unescaped text" } }`. (Comments are plain text — do NOT apply Little Text escaping, and comments do NOT support media attachments.)
  - **Limits**: Post commentary **3,000 chars**; Multi-image **2–20 images** (images <= 36,152,320 pixels total, PNG/JPG/GIF); Video max **1 per post** (up to 5 GB, 3s–15min, MP4); PDF Carousel (Document) max 100 MB / 300 pages; Comments text-only.
  - **Rate Limits**: Daily per-member & per-app quotas (typically ~150 posts/day/member, ~100–500 req/day on development tier, higher on Standard Community Management tier).
- **Analytics Endpoints & Scopes**:
  - **Personal (`linkedin`)**: **NO official analytics API** for standard apps (`r_member_postAnalytics` is restricted to select partners). Be honest!
  - **Organization Pages (`linkedin-page`)** (requires `rw_organization_admin` + `r_organization_social`; 12-month lookback):
    - Page views: `GET /v2/organizationPageStatistics?q=organization&organization={urn}&timeIntervals=(timeRange:(start:{ms},end:{ms}),timeGranularityType:DAY)`
    - Followers: `GET /v2/organizationalEntityFollowerStatistics?q=organizationalEntity&organizationalEntity={urn}&timeIntervals=...`
    - Share stats: `GET /v2/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity={urn}&timeIntervals=...`
    - Post stats (lifetime only, no `timeIntervals`): `GET /v2/organizationalEntityShareStatistics?q=organizationalEntity&organizationalEntity={urn}&shares=List({encoded_urn})` + `GET /v2/socialActions/{encoded_urn}` (likes/comments summary).
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `REVOKED_ACCESS_TOKEN`, `EXPIRED_ACCESS_TOKEN`.
  - `RateLimited`: HTTP `429`.
  - `Retryable`: HTTP `5xx`, `"Service Unavailable"`, `"Unable to obtain activity"`, `"resource is forbidden"` (LinkedIn transiently returns 403/forbidden on newly created URNs).
  - `Fatal`: HTTP `400`/`422`, `PROCESSING_FAILED`, invalid/sunset `LinkedIn-Version` (426/400), missing org role.
- **Cloudflare Workers Notes**:
  - Video chunked upload works cleanly on CF Workers via R2 range reads (2–4 MB chunks).
  - **PDF Carousel (`post_as_images_carousel`)**: Original Postiz builds a PDF on-the-fly with `sharp` + `image-to-pdf`. On CF Workers Wasm, either accept user-uploaded PDFs directly, convert images to PDF in the browser before upload, or use a pure-Rust PDF builder (`lopdf`/`printpdf`) for small JPEG sets.
  - Use **arm -> confirm -> publish** handshake for `POST /rest/posts`.
- **Honest Capability Flags**:
  - Supports: Text, single image, multi-image (2–20), single video, PDF document carousel, text-only first comment, org mention tagging, **org-only** account & post analytics.
  - **Does NOT support**: Personal profile analytics (for standard apps); media in comments; mixed image+video posts; refresh tokens on non-MDP apps; polling status of personal image/document uploads.

---

### 1.5 TikTok — Content Posting API v2 (`tiktok`) (+ Note on Business API v1.3)

- **API Version**: TikTok Open API v2 (`https://open.tiktokapis.com/v2/...`). *(Note: Postiz also includes `tiktok-business` targeting `https://business-api.tiktok.com/open_api/v1.3` which uses `Access-Token` header, returns HTTP 200 with non-zero JSON `code`, supports commercial music/location tagging, and requires URL-pull from verified domains. Below focuses on P0 Content Posting API v2.)*
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code (PKCE supported/recommended for desktop/mobile; web uses `client_key` + `client_secret` + optional `code_verifier`).
  - **Authorize URL**: `https://www.tiktok.com/v2/auth/authorize/?client_key={TIKTOK_CLIENT_ID}&redirect_uri={REDIRECT_HTTPS}&state={STATE}&response_type=code&scope={SCOPES_CSV}` (HTTPS redirect required).
  - **Token / Refresh URL**: `POST https://open.tiktokapis.com/v2/oauth/token/` (`application/x-www-form-urlencoded`: `client_key`, `client_secret`, `grant_type=authorization_code|refresh_token`, `code|refresh_token`, `redirect_uri`, optional `code_verifier`).
  - **User Info**: `GET https://open.tiktokapis.com/v2/user/info/?fields=open_id,avatar_url,display_name,union_id,username`.
  - **Required Scopes**: `user.info.basic`, `user.info.profile`, `user.info.stats`, `video.list`, `video.publish` (Direct Post), `video.upload` (Inbox Draft Upload).
  - **Token Lifetime**: Access token **24 hours (86,400s)** (Postiz conservatively refreshes at <= 2h / 7,200s); Refresh token **365 days**.
  - **Env Vars**: `TIKTOK_CLIENT_ID` (TikTok calls it `client_key`), `TIKTOK_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Creator Info Query (Recommended pre-flight)**: `POST https://open.tiktokapis.com/v2/post/publish/creator_info/query/` -> returns `privacy_level_options`, `max_video_post_duration_sec`, `comment_disabled`, `duet_disabled`, `stitch_disabled`.
  - **Direct Post Video (`FILE_UPLOAD`)**:
    1. `POST https://open.tiktokapis.com/v2/post/publish/video/init/` (or `/inbox/video/init/` for Inbox Draft `UPLOAD` mode):
       ```json
       {
         "post_info": {
           "title": "Video caption up to 2200 chars #tags",
           "privacy_level": "PUBLIC_TO_EVERYONE",
           "disable_duet": false,
           "disable_comment": false,
           "disable_stitch": false,
           "is_aigc": false,
           "brand_content_toggle": false,
           "brand_organic_toggle": false,
           "video_cover_timestamp_ms": 1000
         },
         "source_info": {
           "source": "FILE_UPLOAD",
           "video_size": 15728640,
           "chunk_size": 15728640,
           "total_chunk_count": 1
         }
       }
       ```
       - **Chunk math rule**: Each chunk must be **5 MB – 64 MB** (except final chunk which carries the remainder up to 128 MB, OR single chunk if file <= 64 MB). `total_chunk_count = floor(video_size / chunk_size)` when `video_size > 64 MB`. Returns `{ data: { publish_id, upload_url } }` (`upload_url` expires in **1 hour**).
    2. Stream chunks via `PUT {upload_url}` Headers: `Content-Type: video/mp4`, `Content-Length: {len}`, `Content-Range: bytes {start}-{end}/{video_size}`. Expect HTTP `206` (intermediate) or `201`/`200` (final).
  - **Photo Post (1–35 photos — `PULL_FROM_URL` ONLY)**:
    - `POST https://open.tiktokapis.com/v2/post/publish/content/init/` JSON:
      ```json
      {
        "post_mode": "DIRECT_POST", // or "MEDIA_UPLOAD" (inbox draft)
        "media_type": "PHOTO",
        "post_info": {
          "title": "Optional title (<=90 chars)",
          "description": "Caption (<=4000 chars)",
          "privacy_level": "PUBLIC_TO_EVERYONE",
          "disable_comment": false,
          "auto_add_music": true,
          "brand_content_toggle": false,
          "brand_organic_toggle": false
        },
        "source_info": {
          "source": "PULL_FROM_URL",
          "photo_cover_index": 0,
          "photo_images": ["https://verified-r2-domain.example/img1.jpg"]
        }
      }
      ```
    - **Critical Requirement**: Photo `PULL_FROM_URL` **requires domain/URL-prefix verification** in the TikTok Developer Portal, HTTPS, and **no 3xx redirects**.
  - **Status Polling**: `POST https://open.tiktokapis.com/v2/post/publish/status/fetch/` JSON `{ "publish_id": "..." }`.
    - States: `PROCESSING_UPLOAD`, `PROCESSING_DOWNLOAD`, `SEND_TO_USER_INBOX` (draft), `PUBLISH_COMPLETE`, `FAILED`.
    - **Critical Parsing Bug in JS (safe in Rust `u64`/string)**: `publicaly_available_post_id` (yes, TikTok misspelled "publicaly"!) is an `int64` array > $2^{53}$ — parse as `u64` or string, never `f64`! Also only returned for `PUBLIC_TO_EVERYONE` posts after moderation completes.
  - **Limits**: Video caption **2,200 chars** (Postiz caps at 2,000); Photo title **90 chars**, description **4,000 chars**; Video 1 per post (up to 4 GB, min 360px both sides, max duration per creator_info up to 10 min); Photos **1–35 JPG/WebP** (shorter side <= 1080px, max 20 MB each).
  - **Rate Limits**: Init endpoints **6 req/min per user token**; general queries **600 req/min**; creator cap **~15 posts/24h** across all apps; **max 5 pending inbox shares / 24h**; **Unaudited apps** restricted to **5 active posting users/24h** and forced **`SELF_ONLY` privacy**!
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `user.info.stats`, `video.list`.
  - **Account Analytics** (current snapshot only — NO date-range time series in Open API v2!):
    - `GET /v2/user/info/?fields=follower_count,following_count,likes_count,video_count`
    - `POST /v2/video/list/?fields=id` (`{ max_count: 20 }`) -> `POST /v2/video/query/?fields=id,like_count,comment_count,share_count,view_count` (`{ filters: { video_ids } }`).
  - **Post Analytics**: `POST /v2/video/query/?fields=id,like_count,comment_count,share_count,view_count` (`{ filters: { video_ids: [post_id] } }`).
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `access_token_invalid`.
  - `Disconnect`: `reached_active_user_cap` (app-wide daily active user cap).
  - `RateLimited`: HTTP `429`, `rate_limit_exceeded`, `spam_risk_too_many_posts`, `spam_risk_too_many_pending_share`.
  - `Retryable`: HTTP `5xx`, `internal`.
  - `Fatal`: `scope_not_authorized`, `scope_permission_missed`, `unaudited_client_can_only_post_to_private_accounts`, `url_ownership_unverified`, `privacy_level_option_mismatch`, `file_format_check_failed`, `duration_check_failed`, `frame_rate_check_failed`, `picture_size_check_failed`, `video_pull_failed`, `photo_pull_failed`, `spam_risk_user_banned_from_posting`, `spam_risk_text`, `invalid_file_upload`, `invalid_params`.
- **Cloudflare Workers Notes**:
  - Videos use `FILE_UPLOAD` with 10 MB chunks read via R2 range requests (well within 128 MB RAM).
  - Photos use `PULL_FROM_URL` directly from a verified R2 custom domain (must host TikTok's domain-verification file at the root of that R2 bucket/domain!).
  - Publish status polling runs asynchronously via `check_post_status`.
- **Honest Capability Flags**:
  - Supports: Direct Post (video or 1–35 photo carousel), Inbox Draft upload, privacy/duet/stitch/comment/AIGC/branded-content toggles (Direct Post video), post lifetime counts & account snapshot stats.
  - **Does NOT support**: Text-only posts; posting comments via API; historical daily time-series analytics in Open API v2; `FILE_UPLOAD` for photos; public posting from unaudited apps; applying caption/privacy/AI flags in `UPLOAD` (inbox) mode for videos (TikTok silently discards them!).

---

### 1.6 YouTube — Data API v3 & Analytics API v2 (`youtube`)

- **API Version**: YouTube Data API v3 (`https://www.googleapis.com/youtube/v3`, uploads `https://www.googleapis.com/upload/youtube/v3`) + YouTube Analytics API v2 (`https://youtubeanalytics.googleapis.com/v2`).
- **Auth Flow**:
  - **Type**: Google OAuth 2.0 Authorization Code (`is_between_steps = true` to pick YouTube Channel).
  - **Authorize URL**: `https://accounts.google.com/o/oauth2/v2/auth?client_id={YOUTUBE_CLIENT_ID}&redirect_uri={REDIRECT}&response_type=code&scope={SCOPES_SPACE}&access_type=offline&prompt=consent&state={STATE}`
  - **Token / Refresh URL**: `POST https://oauth2.googleapis.com/token` (`application/x-www-form-urlencoded`: `client_id`, `client_secret`, `code|refresh_token`, `grant_type=authorization_code|refresh_token`, `redirect_uri`).
  - **PKCE**: Supported & recommended (`code_challenge`, `code_challenge_method=S256`).
  - **Scopes**: `https://www.googleapis.com/auth/userinfo.profile`, `https://www.googleapis.com/auth/userinfo.email`, `https://www.googleapis.com/auth/youtube`, `https://www.googleapis.com/auth/youtube.force-ssl`, `https://www.googleapis.com/auth/youtube.readonly`, `https://www.googleapis.com/auth/youtube.upload`, `https://www.googleapis.com/auth/youtubepartner`, `https://www.googleapis.com/auth/yt-analytics.readonly`. *(Note: Requesting sensitive/restricted scopes requires Google OAuth Verification for public SaaS.)*
  - **Channel Discovery**: `GET https://www.googleapis.com/youtube/v3/channels?part=snippet,contentDetails,statistics&mine=true`.
  - **Token Lifetime**: Access token **1 hour (3,600s)**; Refresh token **does not expire** in Production mode (expires in **7 days** while Google Cloud OAuth consent screen is in Testing mode; can also be invalidated by Workspace RAPT policy `invalid_rapt` or >50 tokens/user/client).
  - **Env Vars**: `YOUTUBE_CLIENT_ID`, `YOUTUBE_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Resumable Video Upload (Mandatory for CF Workers & large files)**:
    1. **Initiate Session**: `POST https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&part=id,snippet,status&notifySubscribers=true`
       - Headers: `Authorization: Bearer {TOKEN}`, `Content-Type: application/json; charset=UTF-8`, `X-Upload-Content-Type: video/mp4`, `X-Upload-Content-Length: {video_bytes}`.
       - Body JSON:
         ```json
         {
           "snippet": {
             "title": "Video Title (<=100 chars)",
             "description": "Description (<=5000 chars, no < or >)",
             "tags": ["tag1", "tag2"]
           },
           "status": {
             "privacyStatus": "public|private|unlisted",
             "selfDeclaredMadeForKids": false,
             "containsSyntheticMedia": false
           }
         }
         ```
       - Response: HTTP `200`, resumable session URI in `Location` header.
    2. **Upload Chunks** (chunk size **must be a multiple of 256 KiB**, e.g., 8 MiB):
       - `PUT {upload_uri}` Headers: `Authorization: Bearer {TOKEN}`, `Content-Type: video/mp4`, `Content-Length: {chunk_len}`, `Content-Range: bytes {start}-{end}/{total_bytes}`.
       - Expect HTTP `308 Resume Incomplete` (read `Range: bytes=0-{last_byte}` header to advance offset) until final chunk returns HTTP `200`/`201` with `{ "id": "<video_id>" }`.
    3. **Probe Session** (crash recovery): `PUT {upload_uri}` with `Content-Range: bytes */{total_bytes}` -> returns `308` + committed `Range`, or `200` + `{ id }` if already completed!
    4. **Custom Thumbnail** (optional, requires phone-verified channel; for Shorts, wait for `processingStatus != "processing"` via `GET /youtube/v3/videos?part=processingDetails&id={video_id}` first):
       - `POST https://www.googleapis.com/upload/youtube/v3/thumbnails/set?videoId={video_id}&uploadType=media` Headers: `Authorization: Bearer {TOKEN}`, `Content-Type: image/jpeg` (or `image/png`), raw image bytes in body.
       - If thumbnail fails after video succeeded, emit `PublishedWithError` so `video_id` & URL (`https://www.youtube.com/watch?v={video_id}`) are preserved!
  - **Comments**: `POST https://www.googleapis.com/youtube/v3/commentThreads?part=snippet` JSON `{ "snippet": { "videoId": "...", "topLevelComment": { "snippet": { "textOriginal": "..." } } } }` (note: original Postiz did not implement YouTube `comment()`, easily supported with `youtube.force-ssl`).
  - **Limits**: Title **100 chars**; Description **5,000 chars** (no `<` or `>`); Tags total **500 chars**; Video max **256 GB** / 12 hours (15 min if unverified); Shorts <= 3 min vertical/square (auto-detected by YouTube); Thumbnail max **2 MB** (50 MiB API max, 2 MiB studio recommendation, 1280x720 JPG/PNG).
  - **Rate Limits / Quotas**: Default project quota (shared across all tenants of one Google Cloud project, resets midnight PT):
    - `videos.insert`: dedicated bucket (**100 calls/day**, 1 unit each; legacy calculation 1,600 units on older billing docs — check Cloud Console!).
    - Shared pool: **10,000 units/day** (`thumbnails.set` = 50 units, `videos.list` = 1 unit, `channels.list` = 1 unit, `commentThreads.insert` = 50 units).
    - **Unaudited/Unverified API projects**: Videos uploaded by unverified apps created after July 2020 are **forced to `private`** until YouTube API Compliance Audit passes!
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `yt-analytics.readonly` (channel), `youtube.readonly` (video stats).
  - **Channel Analytics** (`[7, 30, 90]` days, unlimited lookback): `GET https://youtubeanalytics.googleapis.com/v2/reports?ids=channel==MINE&startDate={YYYY-MM-DD}&endDate={YYYY-MM-DD}&metrics=views,estimatedMinutesWatched,averageViewDuration,averageViewPercentage,subscribersGained,likes,subscribersLost&dimensions=day&sort=day`.
  - **Post Analytics**: `GET https://www.googleapis.com/youtube/v3/videos?part=statistics,snippet&id={video_id}` -> `viewCount`, `likeCount`, `commentCount`, `favoriteCount`.
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `UNAUTHENTICATED`, `Unauthorized`, `invalid_grant` (note `invalid_rapt` = Google Workspace policy revocation).
  - `RateLimited`: HTTP `429`, `rateLimitExceeded`, `quotaExceeded`, `defaultVideoInsertPerDayPerProject`, `uploadLimitExceeded`.
  - `Retryable`: HTTP `5xx`, resumable upload dropped connection (probe session via `bytes */{total}`).
  - `Fatal`: `invalidTitle`, `invalidDescription`, `invalidTags`, `invalidCategoryId`, `invalidPublishAt`, `invalidVideoMetadata`, `mediaBodyRequired`, `youtubeSignupRequired`, `authenticatedUserAccountSuspended`, HTTP `404`/`410` on expired upload session.
  - `PublishedWithError`: `youtube.thumbnail` (channel not phone-verified), `imageFormatUnsupported`, `imageTooTall`, `imageTooWide`, `failedPrecondition` on `thumbnails.set`.
- **Cloudflare Workers Notes**:
  - **Direct REST `fetch` replaces `googleapis` SDK completely.**
  - Resumable 8 MiB chunks from R2 work natively on CF Workers; use durable multi-invocation batching (`finalize_post` uploads N chunks per invocation, returns `Pending` with `upload_uri` & `uploaded_bytes` to stay well inside Worker CPU/wall-clock limits).
- **Honest Capability Flags**:
  - Supports: Single video upload (standard & Shorts), custom thumbnail (phone-verified channels), privacy/made-for-kids/synthetic-media flags, channel & video analytics, top-level comments.
  - **Does NOT support**: Text-only posts; image-only / Community tab posts (YouTube has NO public API for Community posts); multi-video carousels; public uploads from unaudited Google Cloud projects (forced private).

---

### 1.7 Pinterest (`pinterest`)

- **API Version**: Pinterest API v5 (`https://api.pinterest.com/v5/...`).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code.
  - **Authorize URL**: `https://www.pinterest.com/oauth/?client_id={PINTEREST_CLIENT_ID}&redirect_uri={REDIRECT}&response_type=code&scope=boards:read,boards:write,pins:read,pins:write,user_accounts:read&state={STATE}`
  - **Token / Refresh URL**: `POST https://api.pinterest.com/v5/oauth/token`
    - Headers: `Content-Type: application/x-www-form-urlencoded`, `Authorization: Basic base64(PINTEREST_CLIENT_ID:PINTEREST_CLIENT_SECRET)`.
    - Body: `grant_type=authorization_code|refresh_token`, `code|refresh_token`, `redirect_uri`, `continuous_refresh=true` (recommended on auth code exchange for continuous 60-day refresh rotation).
  - **User Lookup**: `GET https://api.pinterest.com/v5/user_account` -> `{ id, username, profile_image }`.
  - **Boards Lookup**: `GET https://api.pinterest.com/v5/boards?page_size=250`.
  - **PKCE**: Optional.
  - **Required Scopes**: `boards:read`, `boards:write`, `pins:read`, `pins:write`, `user_accounts:read`.
  - **Token Lifetime**: Access token **30 days** (`2,592,000s`); Continuous Refresh Token **60 days** (indefinitely renewable when refreshed before 60-day expiry; legacy 365-day fixed refresh tokens deprecated).
  - **Env Vars**: `PINTEREST_CLIENT_ID`, `PINTEREST_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Video Upload Flow (Required for video Pins)**:
    1. `POST https://api.pinterest.com/v5/media` JSON `{ "media_type": "video" }` -> returns `{ media_id, upload_url, upload_parameters: { ...S3_policy_fields } }`.
    2. `POST {upload_url}` as `multipart/form-data`: append all `upload_parameters` key/value pairs FIRST, then `file` binary stream LAST (standard S3 presigned POST).
    3. Poll `GET https://api.pinterest.com/v5/media/{media_id}` until `status == "succeeded"` (fail on `"failed"`, poll on `"registered"` / `"processing"`).
  - **Create Pin**: `POST https://api.pinterest.com/v5/pins` JSON:
    ```json
    {
      "board_id": "1234567890",
      "title": "Optional title (<=100 chars)",
      "description": "Pin description (<=500 chars; v5 accepts up to 800)",
      "link": "https://destination.example",
      "alt_text": "Up to 500 chars",
      "dominant_color": "#6E7874",
      "media_source": {
        // Single image (URL-pull):
        "source_type": "image_url", "url": "https://r2.example/img.jpg"
        // OR Carousel (2-5 images, ALL MUST have identical width & height!):
        // "source_type": "multiple_image_urls", "items": [{ "url": "..." }, ...]
        // OR Video (MUST include cover_image_url or cover_image_key_frame_time!):
        // "source_type": "video_id", "media_id": "...", "cover_image_url": "https://r2.example/cover.jpg"
      }
    }
    ```
    Returns `{ "id": "<pin_id>" }`. URL: `https://www.pinterest.com/pin/{pin_id}`.
  - **Media Upload Flow**: Images = **URL-pull** from public R2 URLs; Videos = **S3 presigned multipart POST** + async processing poll.
  - **Limits**: Title **100 chars**; Description **500–800 chars**; Alt text **500 chars**; Requires `board_id` (numeric string) + >= 1 media; Images max **5** (carousel requires **identical pixel width & height** across all images, <= 20 MB each); Video max **1** (+ 1 cover image, <= 2 GB, MP4/MOV, 4s–15min).
  - **Rate Limits**: Trial Access: ~1,000 req/day (~300 pin writes/day, sandbox-only visibility!); Standard Access: ~**100 req/min** per user (`org_write`).
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `user_accounts:read`, `pins:read`. **90-day maximum lookback** (use 89 days for UTC safety margin).
  - **Account Analytics** (`[7, 30, 90]` days): `GET /v5/user_account/analytics?start_date={YYYY-MM-DD}&end_date={YYYY-MM-DD}` -> `all.daily_metrics[]` (`PIN_CLICK_RATE`, `IMPRESSION`, `PIN_CLICK`, `ENGAGEMENT`, `SAVE`).
  - **Post Analytics**: `GET /v5/pins/{pin_id}/analytics?start_date={YYYY-MM-DD}&end_date={YYYY-MM-DD}&metric_types=IMPRESSION,PIN_CLICK,OUTBOUND_CLICK,SAVE` -> `all.summary_metrics`.
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`.
  - `RateLimited`: HTTP `429`.
  - `Retryable`: HTTP `5xx`, `"Something went wrong on our end"`, `"Unable to reach the URL"`.
  - `Fatal`: `"constraint: maxItems=5"`, `"Board not found"`, `"does not match '^\\d+$'"`, `"not permitted to access that resource"`, `"blocked this link because it may lead to spam"`, `"cover_image_url or cover_image_content_type"`, media `status == "failed"`.
- **Cloudflare Workers Notes**:
  - Image & carousel pins are 100% URL-pull (trivial on CF Workers).
  - Video S3 presigned POST sends the whole file in one multipart POST (`upload_parameters` + `file`) — stream R2 object body into multipart stream without buffering whole video; on Free/128MB Workers cap video size or stream carefully.
  - Use **arm -> confirm -> publish** handshake for `POST /v5/pins` (probe `GET /v5/user_account` before arming image pins so expired tokens don't false-trip duplicate guard!).
- **Honest Capability Flags**:
  - Supports: Single image Pin, image carousel (2–5 identical-dimension images), single video Pin (with cover image), destination link, board targeting, alt text, account & pin analytics (last 90 days).
  - **Does NOT support**: Text-only Pins; posting comments via API; mixed image+video carousels; Trial-app public Pins; analytics older than 90 days.

---

### 1.8 Reddit (`reddit`)

- **API Version**: Reddit OAuth2 API (`https://oauth.reddit.com/...`, auth on `https://www.reddit.com/api/v1/...`).
- **Mandatory Header**: Unique descriptive `User-Agent: rust:postiz-my:v0.1.0 (by /u/{APP_OWNER})` on **every** request (generic/default HTTP user agents are aggressively blocked/throttled by Reddit).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code (`duration=permanent`).
  - **Authorize URL**: `https://www.reddit.com/api/v1/authorize?client_id={REDDIT_CLIENT_ID}&response_type=code&state={STATE}&redirect_uri={REDIRECT}&duration=permanent&scope=read%20identity%20submit%20flair`
  - **Token / Refresh URL**: `POST https://www.reddit.com/api/v1/access_token`
    - Headers: `Authorization: Basic base64(REDDIT_CLIENT_ID:REDDIT_CLIENT_SECRET)`, `Content-Type: application/x-www-form-urlencoded`, custom `User-Agent`.
    - Body: `grant_type=authorization_code|refresh_token`, `code|refresh_token`, `redirect_uri`.
  - **Identity**: `GET https://oauth.reddit.com/api/v1/me` -> `{ id, name, icon_img }`.
  - **PKCE**: Not used.
  - **Required Scopes**: `read`, `identity`, `submit`, `flair`.
  - **Token Lifetime**: Access token **1 hour (3,600s)**; Refresh token **permanent** (until revoked).
  - **Env Vars**: `REDDIT_CLIENT_ID`, `REDDIT_CLIENT_SECRET`, `REDDIT_USER_AGENT`.
- **Publishing Endpoints & Request Shapes**:
  - **Subreddit & Flair Helpers**:
    - Search: `GET /subreddits/search?show=public&q={word}&sort=activity&limit=10`
    - Rules/Requirements: `GET /r/{sr}/about`, `GET /api/v1/{sr}/post_requirements`, `GET /r/{sr}/api/link_flair_v2`.
  - **Media Lease Upload (Images / Videos)**:
    1. `POST https://oauth.reddit.com/api/media/asset` (`application/x-www-form-urlencoded`: `filepath={filename}&mimetype={mime}`) -> returns `{ args: { action: "//reddit-uploaded-media.s3-accelerate.amazonaws.com", fields: [{ name, value }] } }`.
    2. `POST https:{action}` as `multipart/form-data` with all `fields` + `file` (S3 presigned POST) -> returns HTTP `201` XML containing `<Location>https://...</Location>`.
    3. For videos, **also** upload a poster thumbnail image via `/api/media/asset` to get `video_poster_url`!
  - **Submit Post**: `POST https://oauth.reddit.com/api/submit` (`application/x-www-form-urlencoded`):
    - Fields: `api_type=json`, `sr={subreddit_name}`, `title={title<=300}`, `kind=self|link|image|video|videogif`, `text={markdown_body}` (for `self`), `url={link_or_s3_location}`, `video_poster_url={s3_thumb_url}` (required for `video`), `flair_id={optional}`.
    - **Quirk #1 (HTTP 200 errors)**: Reddit returns HTTP `200` with `{ json: { errors: [["RATELIMIT", "you are doing that too much..."]] } }` on logical rejections — always inspect `json.errors`!
    - **Quirk #2 (Async media submission)**: `self`/`link` posts return `json.data.id` & `json.data.url` immediately; `image`/`video` posts return only a **WebSocket URL** (`websocket_url`). Never hold a WebSocket open inside a Worker/activity — instead, recover the created post asynchronously by polling `GET /user/{username}/submitted?limit=25&sort=new` and matching `(subreddit, title, created_utc > armed_at - 60s)`.
    - **Multi-subreddit posting**: Publish ONE subreddit per durable step (cursor-based) with arm/recovery so crashes never double-post to already-submitted subreddits.
  - **First Comment**: `POST https://oauth.reddit.com/api/comment` (`application/x-www-form-urlencoded`: `api_type=json&thing_id=t3_{post_id}&text={markdown}`). Returns `json.data.things[0].data.{id, permalink}`.
  - **Limits**: Title **300 chars**; Self-post body **40,000 chars** (Postiz caps at 10,000); 1 media per standard `/api/submit` (galleries require `/api/submit_gallery_post.json` JSON endpoint); Video requires `video_poster_url` thumbnail; Image <= 20 MB; Video <= 1 GB / 15 min.
  - **Rate Limits**: **100 QPM** per OAuth client ID (rolling 10-minute window ~1,000 req; inspect `X-Ratelimit-Remaining` / `X-Ratelimit-Reset`), plus per-user/per-subreddit `RATELIMIT` cooldowns for low-karma accounts. **Note**: Commercial/SaaS API access requires compliance with Reddit's Responsible Builder Policy & app approval.
- **Analytics Endpoints & Scopes**:
  - **Account Analytics**: None (no official Reddit account-level analytics endpoint; only karma totals on `/api/v1/me`).
  - **Post Analytics** (scope `read`): `GET https://oauth.reddit.com/api/info?id=t3_{id1},t3_{id2}` -> `score`, `num_comments`, `upvote_ratio`.
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`.
  - `RateLimited`: HTTP `429`, JSON error `RATELIMIT`.
  - `Retryable`: HTTP `5xx`, `"blocked by network security"` (Reddit WAF/CDN flake).
  - `Fatal`: JSON errors `SUBREDDIT_NOEXIST`, `NO_TEXT`, `ALREADY_SUB`, `BAD_URL`, `FLAIR_REQUIRED`, `NOT_WHITELISTED_BY_USER_MESSAGE`, `USER_BLOCKED`, HTTP `403`.
- **Cloudflare Workers Notes**:
  - **Avoid WebSockets** for media confirmation — use Postiz's listing-recovery pattern (`check_post_status` polling `/user/{name}/submitted`), which is 100% fetch-only and CF Workers friendly!
  - Stream S3 presigned multipart upload from R2; enforce custom `User-Agent` header on every call.
- **Honest Capability Flags**:
  - Supports: Self (text/Markdown) posts, link posts, single image, single video (with mandatory thumbnail), flair selection, multi-subreddit sequential publishing, text comments, post score/comment/upvote-ratio stats.
  - **Does NOT support**: Account-level daily analytics; media attachments in comments; synchronous post ID return for image/video submits; anonymous/generic User-Agent requests.

---

### 1.9 Threads (`threads`)

- **API Version**: Meta Threads API `v1.0` (`https://graph.threads.net/v1.0/...`; `graph.threads.com` alias also active).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code + Long-Lived Token Exchange (`is_between_steps = false`).
  - **Authorize URL**: `https://www.threads.net/oauth/authorize?client_id={THREADS_APP_ID}&redirect_uri={REDIRECT_HTTPS}&state={STATE}&scope=threads_basic,threads_content_publish,threads_manage_replies,threads_manage_insights`
  - **Short-Lived Token**: `POST/GET https://graph.threads.net/oauth/access_token?client_id={ID}&client_secret={SECRET}&grant_type=authorization_code&redirect_uri={REDIRECT}&code={CODE}`
  - **Long-Lived Exchange**: `GET https://graph.threads.net/access_token?grant_type=th_exchange_token&client_secret={SECRET}&access_token={SHORT_TOKEN}`
  - **Refresh Token (Cron required!)**: `GET https://graph.threads.net/refresh_access_token?grant_type=th_refresh_token&access_token={LONG_TOKEN}` (only valid while token is still unexpired and >= 24h old!).
  - **User Info**: `GET https://graph.threads.net/v1.0/me?fields=id,username,threads_profile_picture_url`.
  - **PKCE**: No.
  - **Required Scopes**: `threads_basic`, `threads_content_publish`, `threads_manage_replies`, `threads_manage_insights`.
  - **Token Lifetime**: Short-lived **1 hour**; Long-lived **60 days** (refresh proactively via cron at ~50–58 days).
  - **Env Vars**: `THREADS_APP_ID`, `THREADS_APP_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Step 1 — Create Container**: `POST https://graph.threads.net/v1.0/{user_id}/threads`
    - Text: `media_type=TEXT&text={TEXT<=500}` (+ optional `reply_to_id`, `quote_post_id`, `is_made_with_ai=true`, `link_attachment={URL}`).
    - Single Image/Video: `media_type=IMAGE|VIDEO&image_url|video_url={R2_URL}&text={TEXT}` (+ optional `reply_to_id`, `is_made_with_ai=true`, `alt_text`).
    - Carousel (2–20 items, mixed image/video):
      1. Create each child with `media_type=IMAGE|VIDEO&image_url|video_url={R2_URL}&is_carousel_item=true` (do NOT send `is_made_with_ai` on children!).
      2. Poll every child container until `status == "FINISHED"`.
      3. Create parent: `media_type=CAROUSEL&children={id1,id2,...}&text={TEXT}` (+ optional `reply_to_id`, `is_made_with_ai=true`).
  - **Step 2 — Poll Container**: `GET https://graph.threads.net/v1.0/{container_id}?fields=status,error_message&access_token={TOKEN}`
    - States: `IN_PROGRESS`, `FINISHED`, `PUBLISHED` (idempotency guard!), `ERROR`, `EXPIRED`.
  - **Step 3 — Publish**: `POST https://graph.threads.net/v1.0/{user_id}/threads_publish?creation_id={container_id}&access_token={TOKEN}` -> `{ "id": "<thread_id>" }`.
    - Fetch permalink best-effort: `GET /v1.0/{thread_id}?fields=id,permalink`.
  - **Threads / Replies (`comment`)**: Same container -> poll -> publish flow with `reply_to_id={last_comment_id_or_post_id}`.
  - **Media Upload Flow**: **100% URL-pull** from public HTTPS R2 URL.
  - **Limits**: **500 chars** per post; Carousel **2–20 items**; Image <= 8 MB (JPEG/PNG); Video <= 1 GB / 5 min (MP4/MOV).
  - **Rate Limits**: **250 posts / 24h** per profile (carousel = 1 post); **1,000 replies / 24h**; **100 deletions / 24h**; general calls `4800 * impressions / 24h` (min 10 impressions). Query quota via `GET /{user_id}/threads_publishing_limit`.
- **Analytics Endpoints & Scopes**:
  - **Scopes**: `threads_manage_insights`. Lookback back to April 13, 2024.
  - **Account Analytics** (`[7, 30]` days): `GET /v1.0/{user_id}/threads_insights?metric=views,likes,replies,reposts,quotes&period=day&since={unix}&until={unix}` (`views` returns daily series; others return `total_value`).
  - **Post Analytics**: `GET /v1.0/{thread_id}/insights?metric=views,likes,replies,reposts,quotes`.
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `"Error validating access token"`.
  - `RateLimited`: HTTP `429`, publishing limit reached.
  - `Retryable`: HTTP `5xx`, `4279009` (container not found yet — propagation delay).
  - `Fatal`: `2207051` (community restriction), `4279013` (user restricted), `4279047` (invalid link attachment), `"The media could not be fetched from this URI"`, `"text must be at most 500 characters"`, container `ERROR`/`EXPIRED`.
- **Cloudflare Workers Notes**:
  - Ideal fit — 100% URL-pull from R2 + durable container polling (`check_post_status` / `finalize_post`).
  - Schedule cron token refresh before 60-day expiry.
- **Honest Capability Flags**:
  - Supports: Text, single image, single video, mixed carousels (2–20), multi-post reply threads, quote posts, AI disclosure, account & post insights.
  - **Does NOT support**: Stories; posts > 500 chars (text attachments API is separate/limited); refreshing an already-expired token.

---

### 1.10 Telegram (`telegram`)

- **API Version**: Telegram Bot API (`https://api.telegram.org/bot{TELEGRAM_TOKEN}/{method}`).
- **Auth Flow**:
  - **Type**: **Bot Token + Chat Pairing** (NOT OAuth!).
  - **How Pairing Works**:
    1. Operator configures a single platform bot via `TELEGRAM_TOKEN` (from `@BotFather`) — or per-workspace custom bot token.
    2. `generate_auth_url` generates a random pairing token (`word`) and bot deep-links: `https://t.me/{bot_username}?startchannel&admin=post_messages+delete_messages` (channel) and `?startgroup&admin=delete_messages` (group).
    3. User adds bot as channel/group admin and sends `/connect {word}` in the chat.
    4. Backend receives the update via **Webhook** (`setWebhook`, **strongly preferred on Cloudflare Workers** instead of `getUpdates` polling!), validates `/connect {word}`, records `chat_id` in KV/DB, verifies admin rights (`getChatMember`), and fetches metadata (`getChat`, `getFile`).
    5. Stored `accessToken` = `chat_id` (e.g., `-1001234567890`); never expires (valid until bot is removed/kicked).
  - **Env Vars**: `TELEGRAM_TOKEN`, optional `TELEGRAM_WEBHOOK_SECRET`.
- **Publishing Endpoints & Request Shapes** (all `POST https://api.telegram.org/bot{TOKEN}/{method}`):
  - **Text-only**: `sendMessage` JSON: `{ "chat_id": "-100...", "text": "<b>HTML</b> text", "parse_mode": "HTML", "reply_to_message_id": 123 }`.
    - Sanitize HTML to Telegram's supported subset (`<b>`, `<i>`, `<u>`, `<s>`, `<code>`, `<pre>`, `<a href="...">`, `<blockquote>`; escape `<`/`>`/`&` in text!).
  - **Single Media**:
    - Photo: `sendPhoto` `{ "chat_id": "...", "photo": "<R2_URL_or_multipart>", "caption": "...", "parse_mode": "HTML" }`
    - Video: `sendVideo` `{ "chat_id": "...", "video": "<R2_URL_or_multipart>", "caption": "...", "parse_mode": "HTML" }`
    - Document: `sendDocument` `{ "chat_id": "...", "document": "<R2_URL_or_multipart>", "caption": "...", "parse_mode": "HTML" }`
  - **Multiple Media (Album / Carousel, chunks of 2–10 items)**:
    - `sendMediaGroup` JSON: `{ "chat_id": "...", "media": [{ "type": "photo"|"video", "media": "<R2_URL>", "caption": "first item only", "parse_mode": "HTML" }, ...] }`. (Note: Documents cannot be mixed with photos/videos in `sendMediaGroup`.)
  - **Reply / Thread (`comment`)**: Same methods with `reply_to_message_id` (or `reply_parameters: { message_id }`).
  - **Release URL**: Public channel/group: `https://t.me/{username}/{message_id}`; Private supergroup/channel: `https://t.me/c/{chat_id_without_-100}/{message_id}`.
  - **Media Upload Flow**:
    - **Prefer URL-pull** via public R2 URL (fast, zero Worker RAM): Telegram fetches up to **5 MB for photos**, **20 MB for videos/documents**.
    - **Multipart fallback** (`multipart/form-data` streamed from R2): up to **10 MB for photos**, **50 MB for videos/documents** on public `api.telegram.org` (up to **2 GB** only if operator runs a self-hosted Telegram Bot API server).
  - **Limits**: Text message **4,096 chars**; **Media caption ONLY 1,024 chars** (critical: original Postiz `maxLength()` returns 4096 even with media, causing HTTP 400 on captions >1024 chars — `validate_post` in `postiz-my` must enforce 1,024 chars when media is attached!); Album **2–10 items** per `sendMediaGroup`.
  - **Rate Limits**: ~**1 msg/sec** per chat; **20 msg/min** per group/supergroup; **30 msg/sec** global across all chats. Returns HTTP `429` with `parameters.retry_after`.
- **Analytics Endpoints & Scopes**:
  - **None!** Telegram Bot API exposes **NO message views, clicks, forwards, or channel analytics** (only `getChatMemberCount` for subscriber count). Be 100% honest.
- **Error Codes Classification**:
  - `RefreshNeeded`: Never (bot token is global; chat kick is `Fatal`/`Disconnect`).
  - `Disconnect`: HTTP `403` (`"bot was kicked"`, `"bot is not a member"`, `"chat not found"` / removed admin rights).
  - `RateLimited`: HTTP `429` (`parameters.retry_after`).
  - `Retryable`: HTTP `5xx`.
  - `Fatal`: HTTP `400` (`"failed to get HTTP URL content"`, `"message caption is too long"`, `"can't parse entities"`, `"not enough rights to send"`), HTTP `401` (invalid `TELEGRAM_TOKEN` server config).
- **Cloudflare Workers Notes**:
  - **Replace `node-telegram-bot-api` with direct `fetch` calls to `api.telegram.org`.**
  - **Replace `getUpdates` + `setTimeout(deleteMessage, 10000)` with Telegram Webhook** (`POST /webhooks/telegram` verified via `X-Telegram-Bot-Api-Secret-Token` header) — `getUpdates` polling conflicts across multiple Worker isolates and `setTimeout` is killed after Worker response returns.
- **Honest Capability Flags**:
  - Supports: Text (HTML/MarkdownV2), photo, video, document, mixed photo+video albums (2–10), reply chains, public & private channels/groups.
  - **Does NOT support**: Account/post analytics (beyond member count); captions > 1,024 chars on media posts; files > 50 MB on public Telegram Bot API (20 MB via URL); mixing documents with photos/videos in one media group.

---

### 1.11 Discord — Bot API & Webhooks (`discord`)

- **API Version**: Discord HTTP REST API v10 (`https://discord.com/api/v10/...`).
- **Auth Flow** (Two supported modes):
  1. **Bot OAuth2 Flow (Full Server Integration — original Postiz model)**:
     - **Authorize URL**: `https://discord.com/oauth2/authorize?client_id={DISCORD_CLIENT_ID}&permissions=377957124096&response_type=code&redirect_uri={REDIRECT}&integration_type=0&scope=bot+identify+guilds&state={STATE}`
     - **Token / Refresh URL**: `POST https://discord.com/api/v10/oauth2/token` (`Basic base64(CLIENT_ID:CLIENT_SECRET)`, form-urlencoded). Returns `guild.id` directly on initial exchange!
     - **Runtime API Auth**: Uses the app's global **`Authorization: Bot {DISCORD_BOT_TOKEN_ID}`** (does NOT expire!) for channel listing (`GET /guilds/{guild_id}/channels`, filter types `0` text, `5` announcement, `15` forum), posting, threads, roles/mentions.
     - **OAuth User Token Lifetime**: Access token **7 days (604,800s)**; Refresh token rotates on use (only needed if calling user-scoped `/oauth2/@me`).
  2. **Incoming Webhook Mode (Lightweight Self-Hosted / Channel-Only Option — P0 addition)**:
     - User pastes a Discord Channel Webhook URL (`https://discord.com/api/v10/webhooks/{webhook_id}/{webhook_token}`) — OR uses OAuth2 `scope=webhook.incoming` which returns `webhook.{id, token, channel_id, guild_id}` directly in the token response!
     - Zero bot token required, no guild-wide permissions, supports `?wait=true` (returns created `message.id`) and `?thread_id={id}` (for forum/thread replies), custom `username` & `avatar_url` per post.
  - **Env Vars**: `DISCORD_CLIENT_ID`, `DISCORD_CLIENT_SECRET`, `DISCORD_BOT_TOKEN_ID`.
- **Publishing Endpoints & Request Shapes**:
  - **Bot Send Message**: `POST https://discord.com/api/v10/channels/{channel_id}/messages` (`Authorization: Bot {TOKEN}`)
    - Text-only: JSON `{ "content": "Markdown text (<=2000 chars)" }`.
    - With Media (1–10 attachments): `multipart/form-data` with:
      - `payload_json`: `{ "content": "...", "attachments": [{ "id": 0, "description": "alt text", "filename": "img.png" }] }`
      - `files[0]`, `files[1]`, ... binary parts.
    - Returns `{ "id": "<message_id>" }`. URL: `https://discord.com/channels/{guild_id}/{channel_id}/{message_id}`.
  - **Webhook Execute**: `POST https://discord.com/api/v10/webhooks/{id}/{token}?wait=true` (same JSON or `multipart/form-data` payload + optional `username`, `avatar_url`, `thread_name` for forums).
  - **Thread / First Comment (`comment`)** (Bot mode):
    1. On first comment: `POST /api/v10/channels/{channel_id}/messages/{post_id}/threads` JSON `{ "name": "Thread", "auto_archive_duration": 1440 }` -> `{ "id": "<thread_channel_id>" }`.
    2. Send comment message(s) to `POST /api/v10/channels/{thread_channel_id}/messages`.
    - *(Note: Store `thread_channel_id` so subsequent comments post into the same thread! Original Postiz had a subtle bug where `lastCommentId` was the message ID, not the thread channel ID, causing a 2nd comment to post to the parent channel.)*
  - **Media Upload Flow**: **Multipart upload** (`files[n]`) — Discord does not pull media URLs as native attachments (though links unfurl).
  - **Limits**: Message content **2,000 chars** (Postiz uses 1,980 for safety); max **10 attachments** per message; **20 MB per file** for standard bots/unboosted servers (50 MB–1 GB on boosted servers; 25 MB total payload default on older tiers — validate <= 20 MB safely).
  - **Rate Limits**: Global **50 req/sec** per bot; per-route buckets (inspect `X-RateLimit-Remaining`, `X-RateLimit-Reset-After`); Webhooks **30 msg/min** per channel. **Critical**: >= 10,000 invalid requests (401/403/429) in 10 min triggers a **Cloudflare IP ban** from Discord!
- **Analytics Endpoints & Scopes**:
  - **None!** Discord REST API provides **NO message view/click/engagement analytics**.
- **Error Codes Classification**:
  - `RefreshNeeded`: Only for OAuth user token endpoints (never for Bot token — `401` on Bot token is `Fatal` config error!).
  - `RateLimited`: HTTP `429`, JSON code `20028` (respect `retry_after` seconds!).
  - `Retryable`: HTTP `5xx`.
  - `Fatal`: `50001` (Missing Access), `50013` (Missing Permissions), `10003` (Unknown Channel), `10015` (Unknown Webhook), `40005` (Request entity too large), `50035` (Invalid Form Body), `401` on Bot token.
- **Cloudflare Workers Notes**:
  - Direct `fetch` with `multipart/form-data` works cleanly; keep total attachment size per message <= 20 MB (comfortably inside 128 MB RAM).
  - Beware Discord's 10k invalid-request IP ban on shared CF egress IPs — never blindly retry 401/403/404!
- **Honest Capability Flags**:
  - Supports: Markdown text, up to 10 image/video/file attachments (<=20 MB each), thread creation + threaded replies (Bot mode; existing thread replies in Webhook mode), role/user mentions, channel picker, Webhook-only mode.
  - **Does NOT support**: Account or post analytics; attachments > 20 MB on unboosted servers; creating a thread from a message via Webhook without a Bot token (except new Forum posts via `thread_name`).

---

### 1.12 Mastodon — Standard (`mastodon`) & Custom Instances (`mastodon-custom`)

- **API Version**: Mastodon REST API v1/v2 (`https://{instance_url}/api/v1/...`, `/api/v2/media`).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code + **Dynamic App Registration** for custom instances (`POST https://{instance_url}/api/v1/apps`).
  - **Dynamic App Registration (`mastodon-custom`)**:
    - `POST https://{instance_url}/api/v1/apps` (`multipart/form-data` or JSON): `client_name=postiz-my`, `redirect_uris={REDIRECT}`, `scopes=write:statuses profile write:media`, `website={FRONTEND_URL}` -> returns `{ client_id, client_secret }`. (Cache per `instance_url` in DB; enforce SSRF check on `instance_url`!)
  - **Authorize URL**: `https://{instance_url}/oauth/authorize?client_id={ID}&response_type=code&redirect_uri={REDIRECT}&scope=write:statuses+profile+write:media&state={STATE}`
  - **Token URL**: `POST https://{instance_url}/oauth/token` (`client_id`, `client_secret`, `code`, `grant_type=authorization_code`, `redirect_uri`, `scope`).
  - **Identity**: `GET https://{instance_url}/api/v1/accounts/verify_credentials` (`Authorization: Bearer {TOKEN}`) -> `{ id, username, acct, display_name, avatar }`.
  - **PKCE**: Supported by Mastodon 4.3+ (optional for confidential clients).
  - **Required Scopes**: `write:statuses`, `profile`, `write:media` (or `read:accounts` on older Mastodon <4.3 / Pleroma / GoToSocial forks where `profile` scope may not exist — verify compatibility!).
  - **Token Lifetime**: **Does not expire** (valid until user revokes app; no refresh token).
  - **Env Vars** (default instance): `MASTODON_URL` (default `https://mastodon.social`), `MASTODON_CLIENT_ID`, `MASTODON_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Step 1 — Upload Media (Async v2, fallback v1)**:
    - `POST https://{instance_url}/api/v2/media` (`Authorization: Bearer {TOKEN}`, `multipart/form-data`: `file` binary, optional `description` alt text <= 1,500 chars).
    - Expect HTTP `200` (processed immediately — images) or `202 Accepted` (async transcoding — videos/GIFs). Returns `{ "id": "<media_id>" }`.
    - Fallback to `POST /api/v1/media` ONLY if `/api/v2/media` fails with non-429 (older forks).
    - *Note*: Some Mastodon nginx frontends reject `Transfer-Encoding: chunked` multipart — send exact `Content-Length` whenever known!
  - **Step 2 — Poll Media Processing** (if `202`):
    - `GET https://{instance_url}/api/v1/media/{media_id}` (`Authorization: Bearer {TOKEN}`):
      - HTTP `206 Partial Content`: still processing -> stay `Pending`.
      - HTTP `200 OK`: ready to attach!
      - HTTP `422`: processing failed / expired.
      - HTTP `404`/`410`: media may already be attached to a published status — proceed to idempotent `finalize_post`!
  - **Step 3 — Create Status**:
    - `POST https://{instance_url}/api/v1/statuses`
    - Headers: `Authorization: Bearer {TOKEN}`, **`Idempotency-Key: {post_id}-{run_nonce}`** (Mastodon natively deduplicates status creation for ~1 hour!).
    - Body (JSON or FormData):
      ```json
      {
        "status": "Post text (default <=500 chars; instance-configurable!)",
        "visibility": "public",
        "media_ids": ["12345", "67890"],
        "in_reply_to_id": "optional_parent_id_for_threads",
        "spoiler_text": "optional_content_warning",
        "sensitive": false
      }
      ```
    - Returns `{ "id": "<status_id>", "url": "https://{instance}/@{user}/{id}" }`.
  - **Threads / Comments**: Same flow with `in_reply_to_id={last_comment_id_or_post_id}`.
  - **Media Upload Flow**: **Multipart binary upload** streamed from R2.
  - **Limits**: Default **500 chars** (custom instances can query `GET /api/v2/instance` -> `configuration.statuses.max_characters` — e.g. 500–5,000+); max **4 images** OR **1 video/GIF/audio** per status; default image <= 16 MB, video <= 99 MB (instance-dependent, inspect `configuration.media_attachments`).
  - **Rate Limits**: Default **300 req / 5 min** per user; Media upload **30 req / 30 min** per account (configurable per instance via `rack_attack`).
- **Analytics Endpoints & Scopes**:
  - **Account Analytics**: None (only lifetime `followers_count`/`statuses_count` on account object).
  - **Post Analytics**: `GET https://{instance_url}/api/v1/statuses/{post_id}` (**send WITHOUT auth token** for public statuses, because a write-only token without `read:statuses` returns HTTP `403`!) -> `favourites_count`, `reblogs_count`, `replies_count`, `quotes_count` (Mastodon 4.5+).
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `"Your login is currently disabled"`.
  - `RateLimited`: HTTP `429`.
  - `Retryable`: HTTP `5xx`, transient network errors to federated instances.
  - `Fatal`: HTTP `422` (`"not finished processing"`, `"could not be found"`, validation failed), HTTP `403`/`404`.
- **Cloudflare Workers Notes**:
  - **Native `Idempotency-Key` support** makes `finalize_post` retries completely safe without an arm-confirm handshake!
  - Always SSRF-validate user-supplied `instance_url` (HTTPS only, reject private/loopback IPs).
  - Stream media uploads from R2 with explicit `Content-Length` to satisfy Mastodon nginx proxies.
- **Honest Capability Flags**:
  - Supports: Text, up to 4 images (with alt text), 1 video/GIF, threads/replies, visibility & content warnings, dynamic instance registration, public post engagement counts (`favorites`, `boosts`, `replies`).
  - **Does NOT support**: Impressions/views analytics (ActivityPub does not track view counts); account daily analytics; mixing images and video in one status.

---

### 1.13 Bluesky — AT Protocol (`bluesky`)

- **API Version**: AT Protocol XRPC (`https://{pds_host}/xrpc/...`, Video Service `https://video.bsky.app/xrpc/...`, Public AppView `https://public.api.bsky.app/xrpc/...`).
- **Auth Flow** (Two paths — **both important to document honestly**):
  1. **App Passwords (Simple / Self-Hosted / Original Postiz Mode)**:
     - User supplies `service` (default `https://bsky.social`), `identifier` (handle without leading `@`, or email/DID), and an **App Password** (generated at `bsky.app/settings/app-passwords`; avoids 2FA issues!).
     - Login: `POST https://{pds}/xrpc/com.atproto.server.createSession` JSON `{ "identifier": "...", "password": "..." }` -> `{ accessJwt, refreshJwt, did, handle }`.
     - Refresh: `POST https://{pds}/xrpc/com.atproto.server.refreshSession` (`Authorization: Bearer {refreshJwt}`).
     - **Critical Improvement over Original Postiz**: Original Postiz called `agent.login()` on *every* post/mention/plug, risking `createSession` rate-limit lockouts! `postiz-my` should store `accessJwt` (~2h) + `refreshJwt` (~90 days) and use `refreshSession` first, falling back to `createSession` only when `refreshJwt` expires!
  2. **AT Protocol OAuth 2.0 (Mandatory Recommended Standard for Multi-User SaaS)**:
     - Uses **DPoP (ES256 proof-of-possession JWT)** + **PKCE (S256)** + **PAR (Pushed Authorization Requests)**.
     - No static client registration: `client_id` is a public HTTPS URL (`https://{FRONTEND_URL}/oauth/bluesky-client-metadata.json`) serving the OAuth client metadata JSON.
     - Flow: Resolve handle -> DID -> PDS -> `.well-known/oauth-protected-resource` -> `.well-known/oauth-authorization-server` -> `POST {pushed_authorization_request_endpoint}` (with DPoP proof & nonce retry) -> redirect user -> token exchange with DPoP proof.
     - Pure-Rust `p256` + `sha2` makes AT Protocol OAuth 100% Wasm/CF Workers compatible!
  - **Env Vars**: None required for App Passwords; for AT OAuth: `PUBLIC_URL` (to host `client-metadata.json`) + optional ES256 private JWK for confidential client (`BLUESKY_OAUTH_PRIVATE_JWK`).
- **Publishing Endpoints & Request Shapes**:
  - **Image Upload (1–4 images)**:
    - `POST https://{pds}/xrpc/com.atproto.repo.uploadBlob` Headers: `Authorization: Bearer {accessJwt}` (or `DPoP`), `Content-Type: image/jpeg|image/png|image/webp`, raw image bytes.
    - Returns `{ "blob": { "$type": "blob", "ref": { "$link": "bafk..." }, "mimeType": "image/jpeg", "size": 123456 } }`.
  - **Video Upload (1 video, async job)**:
    1. Get service auth JWT from PDS: `GET https://{pds}/xrpc/com.atproto.server.getServiceAuth?aud=did:web:{pds_host}&lxm=com.atproto.repo.uploadBlob&exp={now+1800}` -> `{ token }`.
    2. Upload video stream: `POST https://video.bsky.app/xrpc/app.bsky.video.uploadVideo?did={did}&name={filename}` Headers: `Authorization: Bearer {service_token}`, `Content-Type: video/mp4`, `Content-Length: {bytes}`, raw video body -> returns `{ jobStatus: { jobId, state, blob? } }`.
    3. Poll public endpoint (no login needed!): `GET https://video.bsky.app/xrpc/app.bsky.video.getJobStatus?jobId={jobId}` until `jobStatus.blob` is present (fail on `JOB_STATE_FAILED`).
  - **Create Post Record**:
    - `POST https://{pds}/xrpc/com.atproto.repo.createRecord` JSON:
      ```json
      {
        "repo": "did:plc:...",
        "collection": "app.bsky.feed.post",
        "record": {
          "$type": "app.bsky.feed.post",
          "text": "Hello #bluesky https://example.com @alice.bsky.social",
          "createdAt": "2026-12-16T05:00:00.000Z",
          "facets": [
            // UTF-8 BYTE offsets (byteStart, byteEnd) for links, mentions (resolved DID!), and hashtags!
          ],
          "embed": {
            // Images:
            "$type": "app.bsky.embed.images",
            "images": [{ "alt": "...", "image": { /* blob */ }, "aspectRatio": { "width": 1200, "height": 800 } }]
            // OR Video:
            // "$type": "app.bsky.embed.video", "video": { /* blob */ }, "alt": "..."
          },
          "reply": {
            "root": { "uri": "at://...", "cid": "bafy..." },
            "parent": { "uri": "at://...", "cid": "bafy..." }
          }
        }
      }
      ```
    - **RichText Facets in Rust**: Must implement a pure-Rust facet parser (UTF-8 byte indices, NOT UTF-16 code units!) detecting URLs (`app.bsky.richtext.facet#link`), `#tags` (`#tag`), and `@mentions` (resolving handle -> DID via `com.atproto.identity.resolveHandle`).
    - Returns `{ "uri": "at://did:plc:.../app.bsky.feed.post/{rkey}", "cid": "..." }`. URL: `https://bsky.app/profile/{did_or_handle}/post/{rkey}`.
  - **Threads / Comments**: Fetch parent post's `cid` and `record.reply.root` (via `app.bsky.feed.getPostThread?uri=...&depth=0`), then call `createRecord` with `reply: { root, parent }`.
  - **Limits**: **300 graphemes** (Unicode extended grapheme clusters — use `unicode-segmentation` crate, NOT `.len()` or `.chars().count()`!); max **4 images** (<= **2 MB** each, JPEG/PNG/WebP; legacy 1 MB cap was raised to 2 MB, though keeping <= 976 KB ensures universal PDS compatibility) OR **1 video** (<= **300 MB** / 3–10 min via `video.bsky.app`; raw PDS blob cap 50 MB).
  - **Rate Limits**: Write points per DID: **5,000 pts/hr** & **35,000 pts/day** (CREATE = 3 pts -> max 1,666 posts/hr); `createSession` strictly limited (~30/5min, tighter in practice); IP limit 3,000 req/5min.
- **Analytics Endpoints & Scopes**:
  - **Account Analytics**: None (only profile snapshot `followersCount`, `followsCount`, `postsCount` via `app.bsky.actor.getProfile`).
  - **Post Analytics** (Public AppView — NO auth required!): `GET https://public.api.bsky.app/xrpc/app.bsky.feed.getPosts?uris={encoded_at_uri}` -> `likeCount`, `repostCount`, `replyCount`, `quoteCount`, `bookmarkCount`.
- **Error Codes Classification**:
  - `RefreshNeeded`: HTTP `401`, `ExpiredToken`, `InvalidToken`, `AuthMissing`, 4xx on `createSession`/`refreshSession` (invalid password/revoked).
  - `RateLimited`: HTTP `429`, `RateLimitExceeded`.
  - `Retryable`: HTTP `5xx`, transient PDS/video service timeouts.
  - `Fatal`: HTTP `400` (`InvalidRequest`, `BlobTooLarge`, >300 graphemes), `XRPCNotSupported`, video `JOB_STATE_FAILED`, `AccountTakedown`.
- **Cloudflare Workers Notes**:
  - **Replaces `@atproto/api` and `sharp` with direct XRPC `fetch` calls.**
  - Image auto-downscaling (if image > 1–2 MB): original Postiz used `sharp` in a loop. On CF Workers, prefer browser-side resize or CF Images transform before upload, or reject with a clear validation error in `validate_post` if > 2 MB.
  - Video streaming directly from R2 to `video.bsky.app` works via streaming `fetch`; async polling hits public `getJobStatus`.
  - Use **arm -> confirm -> publish** handshake for `createRecord` (or generate a deterministic TID `rkey` to make `createRecord` idempotent!).
- **Honest Capability Flags**:
  - Supports: Text (with RichText link/mention/tag facets), up to 4 images (with alt text & aspect ratio), 1 video (async), full reply threads, custom PDS URLs, public post engagement counts.
  - **Does NOT support**: Impressions/views analytics (AT Protocol does not track views); account daily time-series analytics; mixing video + images in one post; editing posts in place (immutable records).

---

## 2. P1 Platforms (Secondary, Blog, Community & Local Platforms)

---

### 2.1 Slack (`slack`)

- **API Version**: Slack Web API (`https://slack.com/api/...`).
- **Auth Flow**:
  - **Type**: OAuth 2.0 v2 (Bot Token).
  - **Authorize URL**: `https://slack.com/oauth/v2/authorize?client_id={SLACK_ID}&redirect_uri={REDIRECT_HTTPS}&scope=channels:read,chat:write,users:read,channels:join,chat:write.customize&state={STATE}`
  - **Token URL**: `POST https://slack.com/api/oauth.v2.access` (`application/x-www-form-urlencoded`: `client_id`, `client_secret`, `code`, `redirect_uri`).
  - **Bot Profile**: `GET https://slack.com/api/users.info?user={bot_user_id}`.
  - **Channel Picker**: `GET https://slack.com/api/conversations.list?types=public_channel` (note: intentionally omits `groups:read` for private channels unless workspace-isolated).
  - **Token Lifetime**: Standard Bot tokens (`xoxb-...`) **do not expire** unless Token Rotation is enabled on the Slack App (if enabled, access token lasts **12 hours** and refreshes via `POST /api/oauth.v2.access` with `grant_type=refresh_token`).
  - **Env Vars**: `SLACK_ID`, `SLACK_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Join Public Channel**: `POST https://slack.com/api/conversations.join` JSON `{ "channel": "C..." }`.
  - **Send Message / Thread Reply**: `POST https://slack.com/api/chat.postMessage` JSON:
    ```json
    {
      "channel": "C123456",
      "username": "Optional display name (chat:write.customize)",
      "icon_url": "https://optional-avatar",
      "thread_ts": "optional_parent_ts_for_comment",
      "text": "Fallback plain text for notifications",
      "blocks": [
        { "type": "section", "text": { "type": "mrkdwn", "text": "Message body (<=3000 chars per block)" } },
        { "type": "image", "image_url": "https://r2.example/img.png", "alt_text": "Image" }
      ]
    }
    ```
    - **Quirk**: Slack returns **HTTP 200** with `{ "ok": false, "error": "..." }` on failures! Always check `ok === true`.
    - **Permalink**: `GET https://slack.com/api/chat.getPermalink?channel={ch}&message_ts={ts}`.
  - **Media Upload Flow**: Block Kit `image` blocks use **URL-pull** from public R2 URLs (PNG/JPG/GIF only; no MP4 video in Block Kit!). *(Full file/video upload requires `files:write` scope + `files.getUploadURLExternal` -> PUT bytes -> `files.completeUploadExternal`, not in Postiz's default scopes.)*
  - **Limits**: Section block text **3,000 chars** (split longer text across multiple `section` blocks — max 50 blocks per message; plain `text` up to 40,000 chars; original Postiz `maxLength()` of 400,000 would fail Block Kit's 3,000-char section cap unless chunked!); Images PNG/JPG/GIF only via Block Kit.
  - **Rate Limits**: `chat.postMessage`: **1 message/sec per channel** (short bursts allowed); Tier 3/4 workspace caps; returns HTTP `429` + `Retry-After`.
- **Analytics**: **None** (Slack Web API has no message view/analytics endpoint on standard plans).
- **Error Classification**:
  - `RefreshNeeded`: `invalid_auth`, `token_revoked`, `token_expired`, `account_inactive`.
  - `RateLimited`: HTTP `429`, `ratelimited`.
  - `Retryable`: HTTP `5xx`, `internal_error`, `service_unavailable`.
  - `Fatal`: `channel_not_found`, `not_in_channel`, `is_archived`, `invalid_blocks`, `msg_too_long`, `missing_scope`.
- **CF Workers & Honest Capabilities**: 100% fetch-only & Workers-ready. Supports text (`mrkdwn`), URL-pulled images (PNG/JPG/GIF), threaded replies, custom bot name/icon. **Does NOT support**: video in Block Kit image blocks, private channel listing without `groups:read`, analytics.

---

### 2.2 Dev.to (`devto`)

- **API Version**: Forem API v1 (`https://dev.to/api/...`).
- **Auth Flow**:
  - **Type**: User **API Key** (custom field input — NOT OAuth). Header: `api-key: {API_KEY}` (+ `User-Agent` & `Accept: application/vnd.forem.api-v1+json` recommended).
  - **Verify Identity**: `GET https://dev.to/api/users/me` -> `{ id, name, username, profile_image }`.
  - **Token Lifetime**: Does not expire until user revokes in Dev.to settings.
  - **Env Vars**: None (user-supplied API key).
- **Publishing Endpoints & Request Shapes**:
  - **Publish Article**: `POST https://dev.to/api/articles` JSON:
    ```json
    {
      "article": {
        "title": "Article Title",
        "body_markdown": "# Markdown body...",
        "published": true,
        "main_image": "https://r2.example/cover.png",
        "tags": ["rust", "cloudflare"],
        "organization_id": 12345,
        "canonical_url": "https://blog.example/post"
      }
    }
    ```
    Returns `{ "id": 123456, "url": "https://dev.to/..." }`.
  - **Media Upload Flow**: Cover image (`main_image`) and inline markdown images `![](url)` are **URL-pull** from public R2 URLs. No binary media upload endpoint.
  - **Limits**: Markdown body up to ~100,000 chars; max **4 tags** (lowercase alphanumeric, no spaces); no video attachment field.
  - **Rate Limits**: `POST /api/articles`: **10 requests / 30 seconds**; `PUT /api/articles/{id}`: **30 req / 30s**.
- **Analytics Endpoints**:
  - **Account Analytics**: None.
  - **Post Analytics** (author API key): `GET https://dev.to/api/analytics/totals?article_id={post_id}` -> `page_views.total`, `reactions.total` (subtract `reactions.readinglist` for likes), `reactions.readinglist` (bookmarks), `comments.total`.
- **Error Classification**: `RefreshNeeded` (HTTP `401`), `RateLimited` (HTTP `429`), `Retryable` (HTTP `5xx`), `Fatal` (HTTP `422`, `"Canonical url has already been taken"`, invalid tags > 4).
- **CF Workers & Honest Capabilities**: 100% Workers-ready. Supports Markdown articles, cover image URL, tags (<=4), canonical URL, org publishing, article lifetime analytics. **Does NOT support**: comments posting via API, binary media upload, video posts, account-level daily analytics.

---

### 2.3 Hashnode (`hashnode`)

- **API Version**: Hashnode GraphQL API — **Production endpoint is `https://gql.hashnode.com`** *(Original Postiz pointed at legacy `https://gql-beta.hashnode.com` — migrate to `https://gql.hashnode.com`!)*.
- **Important 2025–2026 Platform Reality**: Hashnode moved GraphQL API access behind a **Pro plan requirement** (free-tier publications receive errors/redirects). Document this prominently in UI & docs!
- **Auth Flow**:
  - **Type**: Personal Access Token (PAT) via custom field. Header: `Authorization: {API_KEY}` (note: Hashnode accepts raw token without `Bearer` prefix).
  - **Verify Identity**: GraphQL `query { me { id name username profilePicture publications(first: 50) { edges { node { id title } } } } }`.
  - **Token Lifetime**: Does not expire until revoked.
  - **Env Vars**: None (user-supplied PAT).
- **Publishing Endpoints & Request Shapes**:
  - **Publish Post**: `POST https://gql.hashnode.com` GraphQL mutation `publishPost(input: PublishPostInput!)`:
    ```graphql
    mutation PublishPost($input: PublishPostInput!) {
      publishPost(input: $input) { post { id url } }
    }
    ```
    Variables `input`: `{ title, subtitle?, publicationId, contentMarkdown, tags: [{ slug, name }], originalArticleURL?, coverImageOptions: { coverImageURL: "https://r2.example/cover.png" } }` *(Note: modern `gql.hashnode.com` uses `coverImageOptions: { coverImageURL }`, whereas legacy `gql-beta` used `coverImage` string — verify against live schema!)*.
  - **Media Upload Flow**: Cover image and inline Markdown images are **URL-pull** via public R2 URLs.
  - **Limits**: Long-form Markdown (~10,000–100,000 chars); max **5 tags**; requires `publicationId`.
  - **Rate Limits**: Pro-tier GraphQL rate limits (~500 req/min); GraphQL returns HTTP `200` with `{ "errors": [...] }` on logical errors!
- **Analytics Endpoints**:
  - **Account Analytics**: None.
  - **Post Analytics**: GraphQL `query($id: ID!) { post(id: $id) { views reactionCount responseCount replyCount } }`.
- **Error Classification**: `RefreshNeeded` (HTTP `401` or GraphQL `UNAUTHENTICATED`), `RateLimited` (HTTP `429`), `Retryable` (HTTP `5xx`), `Fatal` (GraphQL `errors[]`, Pro plan required / `FORBIDDEN`).
- **CF Workers & Honest Capabilities**: 100% Workers-ready (plain JSON GraphQL POST). Supports Markdown articles, cover image URL, canonical URL, tags, publication selection, post lifetime stats. **Does NOT support**: Free Hashnode accounts (Pro plan required), binary video uploads, comments posting, account daily analytics.

---

### 2.4 Medium (`medium`) — ⚠️ DEPRECATED BY MEDIUM

- **API Status (CRITICAL HONESTY DISCLOSURE)**: **Medium's official REST API (`https://api.medium.com/v1/...`) is officially deprecated and unsupported.** Medium archived its API repo, removed self-serve Integration Token generation for new accounts, and frequently blocks API calls behind Cloudflare challenges. Only users who already possess a legacy Integration Token *may* still be able to publish.
- **Auth Flow**:
  - **Type**: Legacy User Integration Token (Bearer) via custom field.
  - **Verify Identity**: `GET https://api.medium.com/v1/me` (`Authorization: Bearer {TOKEN}`) -> `{ data: { id, username, name, imageUrl } }`.
  - **Publications**: `GET https://api.medium.com/v1/users/{id}/publications`.
  - **Token Lifetime**: Legacy tokens do not expire (until revoked or fully sunset by Medium).
  - **Env Vars**: None.
- **Publishing Endpoints & Request Shapes**:
  - `POST https://api.medium.com/v1/users/{id}/posts` (or `/v1/publications/{pub_id}/posts`):
    ```json
    {
      "title": "Article Title",
      "contentFormat": "markdown",
      "content": "# Markdown body...",
      "canonicalUrl": "https://blog.example/post",
      "tags": ["rust", "web"],
      "publishStatus": "public" // "draft" when targeting a publication
    }
    ```
  - **Media Upload Flow**: Inline Markdown image URLs only (public R2 URLs). No binary upload.
  - **Limits**: Markdown up to ~100,000 chars; max **5 tags** (first 3–5 displayed).
- **Analytics**: **None** (Medium never offered a public analytics API).
- **Error Classification**: `RefreshNeeded` (HTTP `401`), `RateLimited` (HTTP `429`), `Retryable` (HTTP `5xx`), `Fatal` (HTTP `403` Cloudflare challenge / API disabled, HTTP `400`).
- **CF Workers & Honest Capabilities**: Mark as **`deprecated: true`** in `Capabilities` with a clear UI warning that Medium no longer issues new API tokens. Supports legacy-token Markdown publishing only. **Does NOT support**: new user onboarding without existing legacy token, comments, editing/deleting posts, analytics, binary video upload.

---

### 2.5 WordPress (`wordpress`)

- **API Version**: Self-hosted WordPress REST API v2 (`https://{domain}/wp-json/wp/v2/...`).
- **Auth Flow**:
  - **Type**: **HTTP Basic Auth via WordPress Application Passwords** (built into WordPress 5.6+, Users -> Profile -> Application Passwords). User enters `domain`, `username`, `password`.
  - **Header**: `Authorization: Basic base64(username:password)` + `User-Agent: postiz-my/1.0` (many WAFs/security plugins block default or empty user agents).
  - **Verify Identity**: `GET https://{domain}/wp-json/wp/v2/users/me` -> `{ id, name, avatar_urls }`.
  - **Metadata Helpers**: `GET /wp-json/wp/v2/types` (custom post types), `GET /wp-json/wp/v2/categories?per_page=100`, `GET /wp-json/wp/v2/tags?per_page=100`.
  - **Token Lifetime**: Does not expire until revoked in WordPress admin.
  - **Env Vars**: None (user-supplied credentials).
- **Publishing Endpoints & Request Shapes**:
  - **Featured Media Upload**: `POST https://{domain}/wp-json/wp/v2/media`
    - Headers: `Authorization: Basic ...`, `Content-Disposition: attachment; filename="cover.jpg"`, `Content-Type: image/jpeg`, raw binary body -> returns `{ "id": 42 }`.
  - **Create Post (or Custom Post Type)**: `POST https://{domain}/wp-json/wp/v2/{rest_base}` (e.g. `posts`, `pages`):
    ```json
    {
      "title": "Post Title",
      "content": "<p>HTML body with inline <img src=\"...\"></p>",
      "slug": "post-title",
      "status": "publish", // or "draft"
      "categories": [1, 2],
      "tags": [5, 8],
      "featured_media": 42
    }
    ```
    Returns `{ "id": 101, "link": "https://{domain}/post-title/" }`.
  - **Media Upload Flow**: Featured image is binary POST to `/wp-json/wp/v2/media`; inline images are `<img src="{R2_URL}">` in HTML content (or optionally uploaded to WP Media Library first).
  - **Limits**: Host-dependent (PHP `upload_max_filesize` / `post_max_size`, typically 2–64 MB); HTML content up to ~100,000+ chars.
  - **Rate Limits**: Controlled by user's own hosting/WAF (e.g., Wordfence, Cloudflare WAF).
- **Analytics**: **None** (WordPress core has no analytics API; Jetpack/GA are external plugins).
- **Error Classification**:
  - `RefreshNeeded`: HTTP `401` (`rest_not_logged_in`, invalid Application Password or WAF stripping `Authorization` header).
  - `RateLimited`: HTTP `429`.
  - `Retryable`: HTTP `5xx`, origin timeouts.
  - `Fatal`: HTTP `403` (`rest_cannot_create` — insufficient WP role), non-JSON HTML maintenance/WAF response, invalid post type.
- **CF Workers & Honest Capabilities**: 100% Workers-ready (enforce SSRF check on user-supplied `domain`!). Supports HTML posts, custom post types, featured image upload, categories, tags, draft/publish status. **Does NOT support**: WordPress.com OAuth (different API `public-api.wordpress.com`), analytics, video transcoding.

---

### 2.6 Tumblr (`tumblr`)

- **API Version**: Tumblr API v2 — Neue Post Format (NPF) (`https://api.tumblr.com/v2/...`).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code (`is_between_steps = true` to pick Blog).
  - **Authorize URL**: `https://www.tumblr.com/oauth2/authorize?client_id={TUMBLR_CLIENT_ID}&response_type=code&scope=write%20offline_access&state={STATE}&redirect_uri={REDIRECT}`
  - **Token / Refresh URL**: `POST https://api.tumblr.com/v2/oauth2/token` (`application/x-www-form-urlencoded`: `grant_type=authorization_code|refresh_token`, `client_id`, `client_secret`, `code|refresh_token`, `redirect_uri`).
  - **User & Blogs**: `GET https://api.tumblr.com/v2/user/info` -> `response.user.{name, blogs[]}`.
  - **Required Scopes**: `write`, `offline_access`.
  - **Token Lifetime**: Access token short-lived (~1–2 hours, use returned `expires_in`); Refresh token rotates on refresh (`offline_access`).
  - **Env Vars**: `TUMBLR_CLIENT_ID`, `TUMBLR_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Create NPF Post**: `POST https://api.tumblr.com/v2/blog/{blog_name}/posts`
    - **Text/Link only**: `Content-Type: application/json`:
      ```json
      {
        "content": [
          { "type": "text", "subtype": "heading1", "text": "Optional Title" },
          { "type": "text", "text": "Paragraph (<=4096 codepoints per block)" },
          { "type": "link", "url": "https://optional.example" }
        ],
        "state": "published",
        "tags": "tag1,tag2",
        "source_url": "https://optional-source.example"
      }
      ```
    - **With Images (up to 30) / Video (max 1)**: `multipart/form-data` containing:
      - Part `json` (`Content-Type: application/json`): NPF payload where image blocks reference `{ "type": "image", "media": [{ "type": "image/jpeg", "identifier": "media-0", "width": 800, "height": 600 }], "alt_text": "..." }` and video blocks reference `{ "type": "video", "provider": "tumblr", "media": { "type": "video/mp4", "identifier": "media-0", "width": 540, "height": 405 } }`.
      - Binary parts named `media-0`, `media-1`, ...
    - Returns `{ response: { id_string, id } }`. URL: `https://www.tumblr.com/{blog_name}/{post_id}`.
  - **Limits**: Up to **32,768 chars** total (**4,096 code points per NPF text block**); up to **30 images** (<= 20 MB each) OR **1 video** (<= 500 MB / 5–10 min).
  - **Rate Limits**: App consumer key: **1,000 req/hr**, **5,000 req/day**; Per-blog daily cap: **250 posts/day**, **250 image uploads/day**; IP: 300 req/min.
- **Analytics Endpoints**:
  - **Account Analytics**: None (only blog `followers` count in `/user/info`).
  - **Post Analytics** (authenticates with `api_key={TUMBLR_CLIENT_ID}`, NOT user token -> `no_refresh_before_call = true`!):
    - `GET /v2/blog/{blog}/posts?id={post_id}&api_key={CLIENT_ID}` -> `note_count`
    - `GET /v2/blog/{blog}/notes?id={post_id}&mode=conversation&api_key={CLIENT_ID}` -> `total_likes`, `total_reblogs`.
- **Error Classification**:
  - `RefreshNeeded`: HTTP `401`, `Unauthorized`, `invalid_grant`, `invalid_token`.
  - `RateLimited`: HTTP `429`, codes `8023` (daily post limit), `8004` (daily media limit), `8011` (daily video limit), `8022` (queue limit).
  - `Retryable`: HTTP `503`/`5xx`, codes `8006` (media upload error), `8009` (video upload error), `8010` (transcoding busy).
  - `Fatal`: Codes `8001` (bad NPF format), `8002`, `8005` (media rejected), `8008`, `8016`.
- **CF Workers & Honest Capabilities**: Multipart NPF upload requires image dimensions (read width/height from image header bytes in pure Rust — tiny `imagesize` crate, zero `sharp` needed!) and streaming from R2 (cap multipart total size on 128 MB CF Workers). Supports rich NPF text/headings/links/up to 30 images/1 video, tags, multi-blog picker, post notes/likes/reblogs. **Does NOT support**: comments/replies via `comment()`, account daily analytics, impressions/views.

---

### 2.7 Dribbble (`dribbble`)

- **API Version**: Dribbble API v2 (`https://api.dribbble.com/v2/...`).
- **Auth Flow**:
  - **Type**: OAuth 2.0 Authorization Code.
  - **Authorize URL**: `https://dribbble.com/oauth/authorize?client_id={DRIBBBLE_CLIENT_ID}&redirect_uri={REDIRECT}&response_type=code&scope=public+upload&state={STATE}`
  - **Token URL**: `POST https://dribbble.com/oauth/token` (`client_id`, `client_secret`, `code`, `redirect_uri`).
  - **User Lookup**: `GET https://api.dribbble.com/v2/user` (`Authorization: Bearer {TOKEN}`) -> `{ id, name, login, avatar_url, teams[] }`.
  - **Required Scopes**: `public`, `upload`.
  - **Token Lifetime**: **Does not expire** (Dribbble OAuth2 does NOT issue refresh tokens!).
    - **Bug in Original Postiz**: `dribbble.provider.ts` lines 54–91 accidentally copy-pasted Pinterest Sandbox's `refreshToken()` (`api-sandbox.pinterest.com`)! Do **NOT** carry this bug over — mark `supports_token_refresh = false`.
  - **Env Vars**: `DRIBBBLE_CLIENT_ID`, `DRIBBBLE_CLIENT_SECRET`.
- **Publishing Endpoints & Request Shapes**:
  - **Create Shot**: `POST https://api.dribbble.com/v2/shots` (`Authorization: Bearer {TOKEN}`, `multipart/form-data`):
    - `image`: binary file (**strictly 400x300 or 800x600 px** — or 4:3 up to 1600x1200 on newer uploads; check dimensions via `imagesize` crate!)
    - `title`: required string
    - `description`: optional HTML/text description
    - `tags[]`, `team_id`: optional
  - **Response**: HTTP `202 Accepted` with `Location: https://api.dribbble.com/v2/shots/{shot_id}` header. Release URL: `https://dribbble.com/shots/{shot_id}`.
  - **Media Upload Flow**: Single-shot **multipart binary upload** (image <= 10 MB, PNG/JPG/GIF).
  - **Limits**: Exactly **1 image** (no MP4 video via v2 shots endpoint); description <= 40,000 chars; 4:3 aspect ratio (400x300 / 800x600).
  - **Rate Limits**: **60 req/min**, **1,440 req/day** per authenticated user (`X-RateLimit-Remaining`, `X-RateLimit-Reset`).
- **Analytics**: **None** (Dribbble API v2 removed shot view/like analytics for public apps; only basic shot metadata exists).
- **Error Classification**: `RefreshNeeded` (HTTP `401`), `RateLimited` (HTTP `429`), `Retryable` (HTTP `5xx`), `Fatal` (HTTP `400`/`422` invalid dimensions or missing `upload` scope, HTTP `403`).
- **CF Workers & Honest Capabilities**: 100% Workers-ready (single <=10 MB image multipart POST). Supports single-image Shot publishing + team selection. **Does NOT support**: text-only posts, videos, multi-image carousels, comments, token refresh, or analytics.

---

### 2.8 Lemmy (`lemmy`)

- **API Version**: Lemmy HTTP API v3 (`https://{instance_url}/api/v3/...`).
- **Auth Flow**:
  - **Type**: **Username/Email + Password -> JWT** (custom fields: `service` default `https://lemmy.world`, `identifier`, `password`).
  - **Login**: `POST https://{service}/api/v3/user/login` JSON `{ "username_or_email": "...", "password": "..." }` -> `{ "jwt": "..." }`.
  - **User Lookup**: `GET https://{service}/api/v3/user?username={identifier}` (`Authorization: Bearer {jwt}`).
  - **Community Search**: `GET https://{service}/api/v3/search?type_=Communities&sort=Active&q={word}`.
  - **Token Lifetime**: Lemmy JWTs are long-lived until password change or logout (re-login via stored encrypted credentials only if `not_logged_in` is returned — avoid logging in on every call because Lemmy rate-limits `/user/login`!).
  - **Env Vars**: None (user-supplied credentials & instance URL; enforce SSRF validation on `service`!).
- **Publishing Endpoints & Request Shapes**:
  - **Create Post**: `POST https://{service}/api/v3/post` (`Authorization: Bearer {jwt}`, JSON):
    ```json
    {
      "community_id": 123,
      "name": "Post Title",
      "body": "Markdown post body",
      "url": "https://optional-link-or-image-url",
      "custom_thumbnail": "https://r2.example/thumb.jpg",
      "nsfw": false
    }
    ```
    Returns `{ post_view: { post: { id } } }`. URL: `https://{service}/post/{id}`.
  - **Comment**: `POST https://{service}/api/v3/comment` JSON `{ "post_id": 456, "content": "Markdown comment" }`.
  - **Media Upload Flow**: External URL (`url` / `custom_thumbnail` pointing to public R2 URL); Lemmy instances also run PictRS (`POST /pictrs/image`), though URL-based thumbnails avoid instance storage quotas.
  - **Limits**: Body up to **10,000–50,000 chars** (instance-dependent); 1 cover/link image (`png`/`jpg`/`jpeg`/`gif`); no native video hosting.
  - **Rate Limits**: Instance-configurable per-IP / per-user (`rate_limit_error`), strict on `/api/v3/user/login`.
- **Analytics Endpoints**:
  - **Account Analytics**: None.
  - **Post Analytics**: `GET https://{service}/api/v3/post?id={post_id}` (works with stored JWT or anonymously for public posts) -> `post_view.counts.{score, upvotes, downvotes, comments}`.
- **Error Classification**:
  - `RefreshNeeded`: `not_logged_in`, `incorrect_login`, HTTP `401`.
  - `RateLimited`: HTTP `429`, `rate_limit_error`.
  - `Retryable`: HTTP `5xx`, federated instance timeouts.
  - `Fatal`: `site_ban`, `"error":"banned"`, `couldnt_find_community`, `blocked_url`, `"error":"deleted"`, `"error":"locked"`.
- **CF Workers & Honest Capabilities**: 100% Workers-ready (pure JSON fetch; never log request body containing password on login failure!). Supports text/link/thumbnail posts across multiple communities, Markdown comments, post score/upvote/downvote/comment counts. **Does NOT support**: OAuth2, native video uploads, multi-image carousels, 2FA TOTP (unless extra field added), account daily analytics.

---

### 2.9 Google Business Profile (`gmb`)

- **API Version**: Google's **Federated Business Profile APIs**:
  - Accounts: `https://mybusinessaccountmanagement.googleapis.com/v1/accounts`
  - Locations & Media: `https://mybusinessbusinessinformation.googleapis.com/v1/{account}/locations`
  - **Local Posts (still v4!)**: `https://mybusiness.googleapis.com/v4/accounts/{accountId}/locations/{locationId}/localPosts`
  - Performance Analytics: `https://businessprofileperformance.googleapis.com/v1/locations/{locationId}:fetchMultiDailyMetricsTimeSeries`
- **Access Prerequisites**: Google Cloud project starts at **0 QPM** until formally approved via Google Business Profile API access request (requires verified business + website).
- **Auth Flow**:
  - **Type**: Google OAuth 2.0 Authorization Code (`is_between_steps = true`, `multi_add = true` to pick business locations).
  - **Authorize URL**: `https://accounts.google.com/o/oauth2/v2/auth?...&access_type=offline&prompt=consent`
  - **Token / Refresh URL**: `POST https://oauth2.googleapis.com/token`.
  - **Required Scopes**: `https://www.googleapis.com/auth/userinfo.profile`, `https://www.googleapis.com/auth/userinfo.email`, `https://www.googleapis.com/auth/business.manage`.
  - **Token Lifetime**: Access token **1 hour**; Refresh token **non-expiring** in Production (7 days in Testing).
  - **Env Vars**: `GOOGLE_GMB_CLIENT_ID`, `GOOGLE_GMB_CLIENT_SECRET` (can fall back to `YOUTUBE_CLIENT_ID`/`YOUTUBE_CLIENT_SECRET` if sharing one Google Cloud project).
- **Publishing Endpoints & Request Shapes**:
  - **Create Local Post**: `POST https://mybusiness.googleapis.com/v4/{account_location_resource}/localPosts` JSON:
    ```json
    {
      "languageCode": "en",
      "summary": "Update text (<=1500 chars)",
      "topicType": "STANDARD", // or "EVENT" | "OFFER"
      "callToAction": { "actionType": "LEARN_MORE|BOOK|ORDER|SHOP|SIGN_UP|CALL", "url": "https://..." },
      "media": [{ "mediaFormat": "PHOTO", "sourceUrl": "https://r2.example/photo.jpg" }],
      "event": { "title": "...", "schedule": { "startDate": {"year":2026,"month":12,"day":20}, "endDate": {...} } },
      "offer": { "couponCode": "...", "redeemOnlineUrl": "...", "termsConditions": "..." }
    }
    ```
    - Check `response.state !== "REJECTED"` and `response.name` is present! Release URL: `response.searchUrl` or `https://business.google.com/locations/{locationId}`.
  - **Media Upload Flow**: **URL-pull** via `sourceUrl` (public R2 HTTPS URL).
  - **Limits**: Summary **1,500 chars**; **0 or 1 photo** (JPG/PNG, <= 5 MB, min 250x250); **NO video** in localPosts (rejected in practice); `EVENT` requires `event.title` & dates.
  - **Rate Limits**: **300 QPM** per approved API service (0 QPM before approval).
- **Analytics Endpoints & Scopes**:
  - **Location (Account) Analytics** (`[7, 30, 90]` days, `business.manage` scope):
    - `GET https://businessprofileperformance.googleapis.com/v1/locations/{locationId}:fetchMultiDailyMetricsTimeSeries?dailyMetrics=WEBSITE_CLICKS&dailyMetrics=CALL_CLICKS&dailyMetrics=BUSINESS_DIRECTION_REQUESTS&dailyMetrics=BUSINESS_IMPRESSIONS_DESKTOP_MAPS&dailyMetrics=BUSINESS_IMPRESSIONS_MOBILE_MAPS&dailyRange.startDate...&dailyRange.endDate...`
    - *Note*: Trailing 2–3 days often arrive empty due to Google reporting lag.
  - **Post Analytics**: **None** (Google Business Profile API does not expose individual Local Post metrics).
- **Error Classification**:
  - `RefreshNeeded`: HTTP `401`, `UNAUTHENTICATED`, `invalid_grant`, `PERMISSION_DENIED`.
  - `RateLimited`: HTTP `429`, `RESOURCE_EXHAUSTED`.
  - `Retryable`: HTTP `5xx`.
  - `Fatal`: `INVALID_ARGUMENT`, `NOT_FOUND`, `state == "REJECTED"` (content policy violation), 0 QPM unapproved project.
- **CF Workers & Honest Capabilities**: 100% Workers-ready (direct REST fetch replaces `googleapis`, URL-pull media from R2). Supports `STANDARD`/`EVENT`/`OFFER` local posts, CTA buttons, 1 photo, location-level daily analytics. **Does NOT support**: video in local posts, multi-photo posts, comments, individual post-level analytics.

---

## 3. Master Summary Matrix (All 22 Platforms)

> Legend: **✓** Supported · **✗** Not supported by API (honest flag) · **◐** Partial / conditional (see platform notes) · **URL** = URL-pull from public R2 · **Chunk** = Ranged chunked/resumable upload · **MP** = Multipart/binary upload

| # | Platform (`id`) | Tier | Auth Flow | Access / Refresh Lifetime | Media Upload | Text | Img | Vid | Car. | Thrd / Cmt | Acct Anl | Post Anl | Max Chars | CF Workers Ready |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1 | **Facebook Pages** (`facebook`) | P0 | OAuth2 + Page token (2-step) | Page token: **Never** (no refresh) | URL (R2) | ✓ | ✓ | ✓ | ◐ (photos) | ✓ (cmt) | ✓ | ✓ (no stories) | 63,206 | ✓ Full |
| 2a | **Instagram Graph** (`instagram`) | P0 | FB OAuth2 + IG Biz (2-step) | Page token: **Never** (no refresh) | URL (R2) | ✗ | ✓ | ✓ | ✓ (2–20) | ✓ (cmt) | ✓ | ✓ | 2,200 | ✓ Full |
| 2b | **Instagram Standalone** (`instagram-standalone`) | P0 | IG Login OAuth2 (1-step) | **60d** / self-refresh cron <60d | URL (R2) | ✗ | ✓ | ✓ | ✓ (2–20) | ✓ (cmt) | ✓ | ✓ | 2,200 | ✓ Full |
| 3 | **X / Twitter** (`x`) | P0 | OAuth2 **PKCE** (S256) | **2h** / **6m** (single-use rotating!) | Chunk (1–5MB) | ✓ | ✓ (4) | ✓ (1) | ✗ | ✓ (thrd) | ◐ (paid) | ◐ (paid) | 280 / 4k+ | ✓ (Paid subreqs for big vid) |
| 4a | **LinkedIn Personal** (`linkedin`) | P0 | OAuth2 (1-step) | **60d** / **None** (MDP only: 365d) | MP (img/pdf) / Chunk (vid) | ✓ | ✓ (20) | ✓ (1) | ✓ (PDF) | ✓ (text cmt) | ✗ | ✗ | 3,000 | ✓ (client/pure-Rust PDF) |
| 4b | **LinkedIn Page** (`linkedin-page`) | P0 | OAuth2 + Org ACL (2-step) | **60d** / **365d** (MDP) | MP / Chunk | ✓ | ✓ (20) | ✓ (1) | ✓ (PDF) | ✓ (text cmt) | ✓ | ✓ | 3,000 | ✓ Full |
| 5 | **TikTok** (`tiktok`) | P0 | OAuth2 (+PKCE) | **24h** / **365d** | Chunk (vid) / URL+Verified Domain (photo) | ✗ | ✓ (35) | ✓ (1) | ✓ (photo) | ✗ | ◐ (snap) | ✓ | 2,000–2,200 | ✓ (R2 domain verify for photos) |
| 6 | **YouTube** (`youtube`) | P0 | Google OAuth2 (2-step) | **1h** / **Never** (prod) | Chunk (8MB resumable) | ✗ | ✗ | ✓ (1) | ✗ | ✓ (cmt) | ✓ | ✓ | 5,000 (desc) | ✓ (multi-step batch upload) |
| 7 | **Pinterest** (`pinterest`) | P0 | OAuth2 (Basic) | **30d** / **60d** continuous | URL (img) / S3 MP (vid) | ✗ | ✓ (5) | ✓ (1+cov) | ✓ (same WxH) | ✗ | ✓ (90d) | ✓ (90d) | 500 | ✓ (stream vid to S3) |
| 8 | **Reddit** (`reddit`) | P0 | OAuth2 (Basic + UA) | **1h** / **Never** (`permanent`) | S3 MP lease | ✓ | ✓ (1) | ✓ (1+cov) | ✗ | ✓ (cmt) | ✗ | ✓ | 10,000+ | ✓ (poll listing, no WS!) |
| 9 | **Threads** (`threads`) | P0 | Meta OAuth2 | **60d** / self-refresh cron <60d | URL (R2) | ✓ | ✓ | ✓ | ✓ (2–20) | ✓ (thrd) | ✓ | ✓ | 500 | ✓ Full |
| 10 | **Telegram** (`telegram`) | P0 | Bot Token + Chat Pair | **Never** (bot token) | URL (<=20MB) / MP (<=50MB) | ✓ | ✓ | ✓ | ✓ (2–10) | ✓ (reply) | ✗ | ✗ | 4,096 / 1,024* | ✓ (use Webhook!) |
| 11 | **Discord** (`discord`) | P0 | Bot OAuth2 **or** Webhook | Bot/Webhook: **Never** (User: 7d) | MP (<=20MB) | ✓ | ✓ (10) | ✓ (10) | ✗ | ✓ (thrd) | ✗ | ✗ | 2,000 | ✓ Full |
| 12 | **Mastodon (+Custom)** (`mastodon`, `mastodon-custom`) | P0 | OAuth2 + Dynamic `/apps` | **Never** (no refresh) | MP (v2 async) | ✓ | ✓ (4) | ✓ (1) | ✗ | ✓ (thrd) | ✗ | ✓ (public) | 500+ (inst) | ✓ (SSRF check!) |
| 13 | **Bluesky** (`bluesky`) | P0 | AT OAuth (DPoP+PKCE+PAR) / App Pw | **2h** / **90d** | Raw blob (img) / Stream (vid) | ✓ | ✓ (4) | ✓ (1) | ✗ | ✓ (thrd) | ✗ | ✓ (public) | 300 graph. | ✓ (pure-Rust facets/DPoP) |
| 14 | **Slack** (`slack`) | P1 | OAuth2 v2 (Bot) | **Never** (or 12h if rotating) | URL (Block Kit img) | ✓ | ✓ | ✗ | ✗ | ✓ (thrd) | ✗ | ✗ | 3,000/blk | ✓ Full |
| 15 | **Dev.to** (`devto`) | P1 | User API Key | **Never** | URL (R2) | ✓ (MD) | ◐ (cov) | ✗ | ✗ | ✗ | ✗ | ✓ | 100,000 | ✓ Full |
| 16 | **Hashnode** (`hashnode`) | P1 | PAT (GraphQL, **Pro tier!**) | **Never** | URL (R2) | ✓ (MD) | ◐ (cov) | ✗ | ✗ | ✗ | ✗ | ✓ | 100,000 | ✓ (Pro required!) |
| 17 | **Medium** (`medium`) | P1 | Legacy Token (**DEPRECATED**) | Legacy only (no new tokens) | URL (MD) | ✓ (MD) | ◐ (MD) | ✗ | ✗ | ✗ | ✗ | ✗ | 100,000 | ⚠️ Deprecated API |
| 18 | **WordPress** (`wordpress`) | P1 | Basic Auth (App Password) | **Never** | Binary POST + inline URL | ✓ (HTML) | ✓ | ✗ | ✗ | ✗ | ✗ | ✗ | 100,000 | ✓ (SSRF check!) |
| 19 | **Tumblr** (`tumblr`) | P1 | OAuth2 (2-step blog) | **~1–2h** / rotating | MP NPF | ✓ | ✓ (30) | ✓ (1) | ✗ | ✗ | ✗ | ✓ (API key) | 32,768 | ✓ (`imagesize` crate) |
| 20 | **Dribbble** (`dribbble`) | P1 | OAuth2 | **Never** (no refresh!) | MP (400x300 / 800x600) | ✗ | ✓ (1) | ✗ | ✗ | ✗ | ✗ | ✗ | 40,000 | ✓ Full |
| 21 | **Lemmy** (`lemmy`) | P1 | Password -> JWT | Long-lived JWT | URL (thumb) | ✓ (MD) | ◐ (1) | ✗ | ✗ | ✓ (cmt) | ✗ | ✓ | 10,000 | ✓ (SSRF check!) |
| 22 | **Google Business Profile** (`gmb`) | P1 | Google OAuth2 (2-step) | **1h** / **Never** (prod) | URL (R2) | ✓ | ✓ (1) | ✗ | ✗ | ✗ | ✓ (loc) | ✗ | 1,500 | ✓ (needs API approval) |

*\*Telegram allows 4,096 chars for text-only messages, but strictly **1,024 chars** for media captions.*

---

## 4. Proposed Rust `SocialProvider` Trait Design (`crates/core`)

### Key Design Decisions for Dual-Target (`wasm32` + Native `tokio`)

1. **`?Send` Compatibility on Wasm**: Cloudflare Workers `worker::Fetch` futures are `!Send` (single-threaded Wasm isolate), whereas native `tokio::spawn` requires `Send + Sync`. Use a small cfg-gated macro (or `#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]` / `#[cfg_attr(not(target_arch = "wasm32"), async_trait)]`) so every provider is written **once** in `postiz-core` with zero runtime forks.
2. **Runtime-Agnostic `HttpClient` & `MediaSource`**:
   - Providers **never** import `reqwest` or `worker::Fetch` directly. They call `ctx.http` (supporting JSON, form, multipart, raw bytes, byte-range streaming, SSRF check) and `ctx.media` (resolving public R2 HTTPS URLs, `head_size()`, `read_range(start, end)`, or streaming bodies).
3. **First-Class Durable Async State Machine**:
   - Every provider returns `PublishOutcome::Completed { ... }` (synchronous platforms like Telegram/Discord/Dev.to) OR `PublishOutcome::Pending { state: serde_json::Value, poll_after_secs }` (async media platforms like Instagram/Threads/TikTok/X/LinkedIn/YouTube/Pinterest/Mastodon/Bluesky/Reddit).
   - `check_post_status` and `finalize_post` have default `Fatal` guards and are implemented only by providers that emit `Pending`.
4. **Honest `Capabilities` + Pure-Rust `validate_post`**:
   - Every provider declares a static `Capabilities` struct surfaced directly to the API & UI (so the frontend never renders a video button for GMB/Slack/Dribbble, or an analytics tab for Telegram/Discord/Medium, and warns about Medium deprecation / Hashnode Pro / TikTok unaudited `SELF_ONLY`).
5. **Typed Error Classification (`ProviderError`)**:
   - Unified classification drives the job scheduler (Queues / Workflows / Tokio worker) without string-matching in generic code:
     - `Retryable` -> exponential backoff retry (safe before mutation or with idempotency key)
     - `RateLimited { retry_after_secs }` -> defer job until window resets
     - `RefreshNeeded` -> acquire per-integration refresh lock -> `refresh_token()` -> retry once
     - `Disconnect` -> mark integration `DISCONNECTED`, notify user (checkpoint / daily active user cap / bot kicked)
     - `PublishedWithError { post_id, release_url, message }` -> persist live post ID & URL, surface partial failure (e.g., YouTube thumbnail rejected after video live)
     - `Fatal` -> mark post `FAILED` permanently with user-actionable message.

### Core Rust Trait & Type Definitions

```rust
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

// ---------------------------------------------------------------------------
// 1. Error Classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
pub enum ProviderError {
    /// Transient 5xx, network flake, or platform propagation delay.
    /// Safe to retry with exponential backoff.
    #[error("retryable error ({provider}): {message}")]
    Retryable {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    /// HTTP 429 or platform quota/cooldown. Scheduler delays by `retry_after`.
    #[error("rate limited ({provider}): {message}")]
    RateLimited {
        provider: &'static str,
        message: String,
        retry_after_secs: Option<u64>,
        raw_body: String,
    },

    /// Expired or invalidated OAuth access token.
    /// Scheduler locks the integration, calls `refresh_token()`, and retries once.
    #[error("token refresh needed ({provider}): {message}")]
    RefreshNeeded {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    /// Refreshing cannot fix this channel (Meta checkpoint, TikTok active-user cap,
    /// Telegram bot kicked). Mark integration disconnected and prompt user reconnect.
    #[error("channel disconnect required ({provider}): {message}")]
    Disconnect {
        provider: &'static str,
        message: String,
        raw_body: String,
    },

    /// Post is LIVE on the platform, but a non-critical follow-up failed
    /// (e.g., YouTube custom thumbnail rejected on unverified channel).
    /// Scheduler MUST persist `post_id` and `release_url` so it never re-publishes.
    #[error("published with follow-up error ({provider}): {message}")]
    PublishedWithError {
        provider: &'static str,
        post_id: String,
        release_url: String,
        message: String,
    },

    /// Permanent client/validation/policy failure (4xx, bad media, missing scope).
    #[error("fatal error ({provider}): {message}")]
    Fatal {
        provider: &'static str,
        message: String,
        raw_body: String,
    },
}

// ---------------------------------------------------------------------------
// 2. Honest Platform Capabilities
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKind {
    OAuth2,
    OAuth2Pkce,
    OAuth2DynamicInstance, // Mastodon custom instances
    AtProtoOAuthDpop,      // Bluesky OAuth (DPoP + PKCE + PAR)
    AtProtoAppPassword,    // Bluesky self-hosted/bot fallback
    ApiKey,                // Dev.to, Hashnode, Medium (legacy)
    BasicAuth,             // WordPress Application Passwords
    BotPairing,            // Telegram
    WebhookOrBot,          // Discord
    UsernamePasswordJwt,   // Lemmy
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaUploadMode {
    None,
    UrlPull,               // Requires public HTTPS R2 URL (no redirects)
    UrlPullVerifiedDomain, // TikTok photos (R2 domain must be verified in portal)
    Multipart,             // Single-shot multipart/binary
    ChunkedResumable,      // Byte-range chunks from R2 (X, LinkedIn vid, TikTok vid, YouTube)
    Hybrid,                // Platform mixes URL-pull & multipart/chunked by media type
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EditorKind {
    Plain,
    Markdown,
    Html,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub identifier: &'static str,
    pub display_name: &'static str,
    pub auth_kind: AuthKind,
    pub editor: EditorKind,
    pub media_upload_mode: MediaUploadMode,

    // Auth & lifecycle honesty
    pub requires_two_step_target: bool, // Pick Page / Channel / Blog / Location
    pub supports_multi_target_add: bool,
    pub supports_token_refresh: bool,
    pub requires_proactive_cron_refresh: bool, // IG standalone, Threads, Pinterest continuous
    pub supports_idempotency_key: bool,        // Mastodon native; others need arm->confirm

    // Publishing honesty
    pub supports_text_only: bool,
    pub supports_images: bool,
    pub max_images: u8,
    pub supports_video: bool,
    pub max_videos: u8,
    pub supports_mixed_media: bool,
    pub supports_carousel: bool,
    pub supports_stories: bool,
    pub supports_threads_or_comments: bool,
    pub supports_media_in_comments: bool,
    pub supports_alt_text: bool,
    pub supports_ai_disclosure: bool,
    pub max_chars_text: usize,
    pub max_chars_with_media: usize, // e.g., Telegram 4096 text vs 1024 media caption
    pub count_chars_as_graphemes: bool, // Bluesky = true

    // Analytics honesty
    pub supports_account_analytics: bool,
    pub account_analytics_days: &'static [u16], // e.g., &[7, 30, 90] or &[]
    pub supports_post_analytics: bool,

    // Platform caveats surfaced in UI
    pub deprecated: bool,
    pub caveats: &'static [&'static str],
}

// ---------------------------------------------------------------------------
// 3. Domain DTOs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub redirect_uri: String,
    pub instance_url: Option<String>, // Mastodon custom, Bluesky PDS, WP, Lemmy
    pub extra: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUrlResponse {
    pub url: String,
    pub state: String,
    pub code_verifier: Option<String>,
    pub dpop_private_jwk: Option<String>, // AT Protocol OAuth
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthenticateParams {
    pub code: String,
    pub code_verifier: Option<String>,
    pub state: Option<String>,
    pub custom_fields: HashMap<String, String>, // API keys, WP domain/user/pw, etc.
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthTokenDetails {
    pub account_id: String,
    pub name: String,
    pub username: String,
    pub picture_url: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in_secs: Option<i64>,
    pub granted_scopes: Vec<String>,
    pub instance_url: Option<String>,
    pub metadata: Value, // e.g., Verified flag, user_token alongside page_token
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaItem {
    pub url: String,                 // Public HTTPS R2 URL (or storage key)
    pub mime_type: String,           // e.g., "image/jpeg", "video/mp4", "application/pdf"
    pub size_bytes: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub alt_text: Option<String>,
    pub thumbnail_url: Option<String>,
    pub thumbnail_timestamp_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PostInput {
    pub post_db_id: String,
    pub account_id: String,
    pub message: String,
    pub media: Vec<MediaItem>,
    pub settings: Value, // Provider-specific typed settings deserialized per provider
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationContext {
    pub integration_id: String,
    pub account_id: String,
    pub profile_handle: String,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub instance_url: Option<String>,
    pub metadata: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PublishOutcome {
    Completed {
        post_id: String,
        release_url: String,
    },
    /// Provider needs durable polling (`check_post_status`) and/or `finalize_post`.
    Pending {
        pending_data: Value,
        poll_after_secs: u64,
    },
    /// Media/preconditions are ready; scheduler invokes `finalize_post`.
    Ready {
        pending_data: Value,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsPoint {
    pub date: String, // YYYY-MM-DD
    pub value: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsSeries {
    pub label: String,
    pub aggregation: AggregationKind, // Sum | Average | Latest | Ratio
    pub points: Vec<AnalyticsPoint>,
    pub breakdowns: Vec<AnalyticsBreakdown>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AggregationKind {
    Sum,
    Average,
    Latest,
    Ratio,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyticsBreakdown {
    pub dimension: String,
    pub values: Vec<(String, f64)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub field: String,
    pub message: String,
}

// ---------------------------------------------------------------------------
// 4. Runtime Abstractions (Workers Fetch / R2 vs Native Reqwest / FS)
// ---------------------------------------------------------------------------

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait HttpClient: Send + Sync {
    async fn send(&self, req: HttpRequest) -> Result<HttpResponse, ProviderError>;
}

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait MediaSource: Send + Sync {
    /// Returns exact byte size (R2 HEAD / HTTP HEAD / stat).
    async fn size_bytes(&self, url_or_key: &str) -> Result<u64, ProviderError>;
    /// Reads `[start..=end]` byte range (1-10 MB chunks for X, LinkedIn, TikTok, YouTube).
    async fn read_range(&self, url_or_key: &str, start: u64, end: u64) -> Result<Vec<u8>, ProviderError>;
    /// Reads small files (images/thumbnails <= 20 MB) into bytes.
    async fn read_all_capped(&self, url_or_key: &str, max_bytes: u64) -> Result<Vec<u8>, ProviderError>;
    /// Resolves a publicly reachable HTTPS URL (no 3xx redirects) for URL-pull APIs.
    fn public_https_url(&self, url_or_key: &str) -> Result<String, ProviderError>;
}

pub struct ProviderRuntime<'a> {
    pub http: &'a dyn HttpClient,
    pub media: &'a dyn MediaSource,
    pub config: &'a ClientConfig,
    pub now_unix: i64,
}

// ---------------------------------------------------------------------------
// 5. The SocialProvider Trait
// ---------------------------------------------------------------------------

#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
pub trait SocialProvider: Send + Sync {
    /// Static, honest capabilities & limits declaration.
    fn capabilities(&self) -> Capabilities;

    /// Pure, synchronous/fast validation before enqueueing or publishing.
    /// Enforces char/grapheme caps, media counts, mime types, dimensions, required settings.
    fn validate_post(&self, post: &PostInput, comments: &[PostInput]) -> Result<(), Vec<ValidationIssue>>;

    /// Classify a raw platform HTTP status + response body into a structured `ProviderError`.
    fn classify_error(&self, status: u16, body: &str, retry_after_header: Option<u64>) -> ProviderError;

    // --- Auth ---

    async fn generate_auth_url(&self, rt: &ProviderRuntime<'_>) -> Result<AuthUrlResponse, ProviderError>;

    async fn authenticate(
        &self,
        rt: &ProviderRuntime<'_>,
        params: AuthenticateParams,
    ) -> Result<AuthTokenDetails, ProviderError>;

    async fn refresh_token(
        &self,
        rt: &ProviderRuntime<'_>,
        refresh_token: &str,
        ctx: Option<&IntegrationContext>,
    ) -> Result<AuthTokenDetails, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "This platform does not support programmatic token refresh; please reconnect.".into(),
            raw_body: String::new(),
        })
    }

    // --- Publishing (Durable Async State Machine) ---

    /// Initiates publishing. Synchronous platforms return `PublishOutcome::Completed`;
    /// async/chunked/media-processing platforms return `PublishOutcome::Pending`.
    async fn post(
        &self,
        rt: &ProviderRuntime<'_>,
        ctx: &IntegrationContext,
        post: &PostInput,
    ) -> Result<PublishOutcome, ProviderError>;

    /// Single, read-only status check (no sleep loops!). Driven by Cloudflare Workflows/Queues or Tokio.
    async fn check_post_status(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "check_post_status not implemented for synchronous provider".into(),
            raw_body: String::new(),
        })
    }

    /// Runs the finalizing mutation (or next resumable upload batch) after `Ready`.
    async fn finalize_post(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _pending_data: &Value,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "finalize_post not implemented for synchronous provider".into(),
            raw_body: String::new(),
        })
    }

    /// Publishes a thread reply or first comment attached to `parent_post_id` / `last_comment_id`.
    async fn comment(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _parent_post_id: &str,
        _last_comment_id: Option<&str>,
        _comment: &PostInput,
    ) -> Result<PublishOutcome, ProviderError> {
        Err(ProviderError::Fatal {
            provider: self.capabilities().identifier,
            message: "Comments/threads are not supported by this platform's API".into(),
            raw_body: String::new(),
        })
    }

    // --- Analytics ---

    async fn analytics(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _days: u16,
        _offset_days: u16,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        Ok(vec![]) // Only called when capabilities().supports_account_analytics == true
    }

    async fn post_analytics(
        &self,
        _rt: &ProviderRuntime<'_>,
        _ctx: &IntegrationContext,
        _post_id: &str,
    ) -> Result<Vec<AnalyticsSeries>, ProviderError> {
        Ok(vec![]) // Only called when capabilities().supports_post_analytics == true
    }
}
```

### Additional Optional Traits (Clean Composition without Bloating `SocialProvider`)

- **`TargetDiscoveryProvider`**: For 2-step platforms (`facebook`, `instagram`, `linkedin-page`, `youtube`, `gmb`, `tumblr`) and resource pickers (`pinterest` boards, `discord`/`slack` channels, `reddit`/`lemmy` subreddits/flairs, `wordpress` post types/categories/tags, `devto`/`hashnode` orgs/publications) — keeps `SocialProvider` focused on Auth, Publishing, and Analytics.
- **`DynamicInstanceProvider`**: For `mastodon-custom` (`register_app(instance_url) -> (client_id, client_secret)`).
- **`WebhookAutomationProvider`**: For Meta comment/DM webhooks (`facebook`, `instagram`, `instagram-standalone`) and Telegram bot pairing webhook (`verify_signature`, `parse_events`, `subscribe`).

### Critical Original-Postiz Bugs Caught & Fixed in `postiz-my` Design

1. **`dribbble.provider.ts` broken `refreshToken`**: Original Postiz copy-pasted Pinterest Sandbox's OAuth refresh code into Dribbble. Fixed: Dribbble tokens never expire (`supports_token_refresh: false`).
2. **`hashnode.provider.ts` outdated beta URL & Pro paywall**: Original Postiz calls `gql-beta.hashnode.com` and uses legacy `coverImage`. Fixed: target `gql.hashnode.com`, `coverImageOptions`, and document Pro plan requirement honestly.
3. **`medium.provider.ts` deprecated API**: Original Postiz presents Medium as a normal provider. Fixed: mark `deprecated: true` with explicit caveat that Medium discontinued new Integration Tokens.
4. **`telegram.provider.ts` media caption limit & polling**: Original Postiz allows 4,096 chars even with media (Telegram rejects captions > 1,024 chars!) and uses `getUpdates` + `setTimeout`. Fixed: `max_chars_with_media: 1024` + Telegram Webhook pairing.
5. **`bluesky.provider.ts` `createSession` on every post**: Original Postiz calls `agent.login()` on every publish/mention, risking rate-limit lockouts. Fixed: persist & reuse `accessJwt`/`refreshJwt` via `refreshSession`, plus first-class AT Protocol OAuth (DPoP + PKCE + PAR) path.
6. **`x.provider.ts` `sharp().gif()` bloat**: Original Postiz converted every tweet image to GIF via `sharp`. Fixed: upload native JPEG/PNG/WebP bytes via X API v2 chunked media upload (`media.write` scope).
7. **`discord.provider.ts` multi-comment thread ID bug**: Track created `thread_channel_id` separately from `message_id` so 2nd+ comments post inside the thread, and add native Webhook mode alongside Bot mode.
8. **`slack.provider.ts` 3,000-char Block Kit section cap**: Original Postiz reports `maxLength() = 400000` while stuffing the whole string into one Block Kit `section` (limit 3,000 chars). Fixed: chunk into multiple `section` blocks or enforce 3,000-char limit per block.
