# Postiz Feature-Parity Inventory

> Source audited: `c:\Users\Ridwan\Downloads\postiz-app-main\postiz-app-main` (`apps/backend`, `apps/orchestrator`, `apps/frontend`, `libraries/nestjs-libraries`)
> Target project: **postiz-my** (AGPL-3.0 Rust + React rewrite of Postiz)

---

## 1. Data Model (Prisma / PostgreSQL)

Source: `libraries/nestjs-libraries/src/database/prisma/schema.prisma`

### Enums
| Enum | Values |
|---|---|
| `State` | `QUEUE`, `PUBLISHED`, `ERROR`, `DRAFT` |
| `Role` | `SUPERADMIN`, `ADMIN`, `USER` |
| `Provider` | `LOCAL`, `GITHUB`, `GOOGLE`, `APPLE`, `FARCASTER`, `WALLET`, `GENERIC` |
| `CreationMethod` | `UNKNOWN`, `WEB`, `MCP`, `API`, `AUTOPOST`, `CLI` |
| `AutomationRunStatus` | `QUEUED`, `SENT`, `SKIPPED`, `FAILED` |
| `ShortLinkPreference` | `ASK`, `YES`, `NO` |
| `AnnouncementColor` | `INFO`, `WARNING`, `ERROR` |
| `SubscriptionTier` | `STANDARD`, `PRO`, `TEAM`, `ULTIMATE` (plus `FREE` in code) |
| `Period` | `MONTHLY`, `YEARLY` |
| `OrderStatus` | `PENDING`, `ACCEPTED`, `CANCELED`, `COMPLETED` *(legacy marketplace)* |
| `From` | `BUYER`, `SELLER` *(legacy marketplace)* |
| `APPROVED_SUBMIT_FOR_ORDER` | `NO`, `WAITING_CONFIRMATION`, `YES` *(legacy marketplace)* |

### Core Domain Models
| Model | Key Fields | Key Relations / Constraints |
|---|---|---|
| `Organization` | `id` (uuid), `name`, `description?`, `apiKey?` (encrypted), `paymentId?`, `streakSince?`, `allowTrial`, `isTrailing`, `shortlink` (`ShortLinkPreference`), `deletedAt?` | Has many `UserOrganization`, `Integration`, `Customer`, `Post`, `Media`, `Tags`, `Signatures`, `Sets`, `Webhooks`, `AutoPost`, `Plugs`, `Automation`, `AutomationRun`, `Notifications`, `Comments`, `Errors`, `Credits`, `Clipping`, `ThirdParty`, `OAuthApp`, `OAuthAuthorization`; optional `Subscription`. |
| `User` | `id` (uuid), `email`, `password?`, `providerName` (`Provider`), `providerId?`, `name?`, `lastName?`, `isSuperAdmin`, `bio?`, `pictureId?`, `timezone` (Int offset), `timezoneName?` (IANA), `lastReadNotifications`, `inviteId?`, `activated`, `lastOnline`, `ip?`, `agent?`, `sendSuccessEmails`, `sendFailureEmails`, `sendStreakEmails`, `sendInfoEmails`, `reviewAsk*`, `sessionsValidAfter?`, `deletedAt?` | `@@unique([email, providerName])`; belongs to `Media` (`picture`); has many `UserOrganization`, `Comments`, `OAuthAuthorization`. |
| `UserOrganization` | `id`, `userId`, `organizationId`, `role` (`Role`), `disabled` | `@@unique([userId, organizationId])`. Join table with per-org role. |
| `Integration` | `id` (cuid), `internalId`, `organizationId`, `name`, `customName?`, `picture?`, `providerIdentifier`, `type` (`social`), `token` (encrypted), `refreshToken?` (encrypted), `tokenExpiration?`, `profile?`, `disabled`, `inBetweenSteps`, `refreshNeeded`, `postingTimes` (JSON array of `{time: minutes}`), `customInstanceDetails?` (encrypted JSON), `customerId?`, `rootInternalId?`, `additionalSettings?` (JSON), `scopes?` (JSON array), `deletedAt?` | `@@unique([organizationId, internalId])`; belongs to `Organization`, optional `Customer`; has many `Post`, `Plugs`, `ExisingPlugData`, `IntegrationsWebhooks`. |
| `Customer` | `id`, `name`, `orgId`, `deletedAt?` | `@@unique([orgId, name, deletedAt])`. Groups channels into client/brand folders. |
| `Post` | `id` (cuid), `state` (`State`), `publishDate`, `organizationId`, `integrationId`, `content`, `delay` (minutes for child comments), `group` (groups multi-channel/thread posts), `batchId?`, `title?`, `description?`, `parentPostId?` (self-relation for thread/comments), `releaseId?`, `releaseURL?`, `publishedAt?`, `automationId?` (unconstrained FK), `settings?` (JSON provider DTO), `image?` (JSON `MediaDto[]`), `creationMethod`, `intervalInDays?` (recurring posts), `error?`, `deletedAt?` | Belongs to `Organization`, `Integration`, self `parentPost`/`childrenPost`; has many `TagsPosts`, `Comments`, `Errors`. |
| `Tags` / `TagsPosts` | `Tags`: `id`, `name`, `color`, `orgId`, `deletedAt?`. `TagsPosts`: `(postId, tagId)` PK | Many-to-many color-coded tags on `Post`. |
| `Media` | `id`, `name`, `originalName?`, `path`, `organizationId`, `fileSize`, `type` (`image`/`video`), `thumbnail?`, `alt?`, `thumbnailTimestamp?`, `status` (`ready`/`processing`/`error`), `processingError?`, `deletedAt?` | Indexed `(organizationId, createdAt, deletedAt, status)` for fast newest-first library pagination. |
| `Signatures` | `id`, `organizationId`, `content`, `autoAdd`, `deletedAt?` | Reusable footer text auto-appended or inserted in posts. |
| `Sets` | `id`, `organizationId`, `name`, `content` (JSON) | Reusable post templates / channel presets. |
| `Comments` | `id`, `content`, `organizationId`, `postId`, `userId?`, `displayName?` (guest preview commenter), `parentId?` (threaded replies), `anchorStart?`, `anchorEnd?`, `anchorQuote?`, `resolvedAt?`, `deletedAt?` | Supports inline text-anchored review comments on public post previews (`/p/[id]`) and in-app. |
| `Notifications` | `id`, `organizationId`, `content`, `link?`, `deletedAt?` | In-app notification feed; unread count determined against `User.lastReadNotifications`. |
| `Webhooks` / `IntegrationsWebhooks` | `Webhooks`: `id`, `name`, `organizationId`, `url`, `deletedAt?`. Join table `(integrationId, webhookId)` | Outbound HTTP webhooks fired when a post publishes on linked channels. |
| `AutoPost` | `id`, `organizationId`, `title`, `content?`, `onSlot`, `syncLast`, `url` (RSS/Atom), `lastUrl`, `active`, `addPicture`, `generateContent` (AI rewrite), `integrations` (JSON), `deletedAt?` | Hourly RSS-to-social auto-poster. |
| `Plugs` / `ExisingPlugData` | `Plugs`: `id`, `organizationId`, `plugFunction`, `data` (JSON), `integrationId`, `activated` (`@@unique([plugFunction, integrationId])`). `ExisingPlugData`: dedup log `(integrationId, methodName, value)` | Automated engagement triggers (auto-repost / auto-plug when likes hit threshold). |
| `Automation` / `AutomationRun` / `AutomationOptOut` | `Automation`: `id`, `organizationId`, `name`, `platform`, `data` (JSON trigger/reply/dm), `channels` (`String[]`), `activated`, `deletedAt?`. `AutomationRun`: per-comment/sender execution log with `status`, `reason`, `replyId`, `messageId`, `recipientId`, dedup `@@unique([integrationId, eventId])` & `@@unique([automationId, releaseId, senderId])`. `AutomationOptOut`: `STOP` opt-outs by `(platform, accountId, senderId)`. | Comment-to-DM / auto-reply workflow (Instagram & Facebook webhooks). |
| `Errors` | `id`, `message`, `platform`, `organizationId`, `postId`, `body` (JSON) | Publish failure diagnostics (queried in SuperAdmin errors dashboard). |
| `Mentions` | Composite PK `(name, username, platform, image)` | Cross-org mention autocomplete cache. |
| `Announcement` | `id`, `title`, `description`, `color` (`AnnouncementColor`), `createdAt` | Global top banner announcements (SuperAdmin managed). |

### AI, Media Processing, Third-Party & OAuth Models
- **`Credits`**: `organizationId`, `credits` (Int, positive or negative usage/grants), `type` (`ai_images`, `ai_videos`, `clipping`), `mediaId?`, `source?`.
- **`Clipping` / `ClippingClip`**: Long-form video URL clipping jobs (`url`, `status`, `duration`, `maxClips`, `fit` (`crop`/`blur`), `integrations`, `creditsId`) and individual extracted short clips (`start`, `end`, `trimStart`, `title`, `content`, `mediaId`, `path`, `thumbnail`, `draftedAt`).
- **`ThirdParty`**: Org API keys for external media/video providers (`identifier`: `heygen`, `reelfarm`, `hubspot`; `internalId`, `apiKey`).
- **`OAuthApp` / `OAuthAuthorization` / `OAuthSelfHostedAuthorization`**: OAuth 2.0 + PKCE + Dynamic Client Registration (RFC 7591) server enabling external apps and MCP clients (including self-hosted MCP bridge) to act on behalf of a Postiz org with `pos_`-prefixed tokens.
- **`PopularPosts`**: Curated hook/content templates by `category`/`topic` used by AI generator.
- **`mastra_*` (~25 tables)**: Mastra AI framework storage (`mastra_threads`, `mastra_messages`, `mastra_resources`, `mastra_agents`, `mastra_workflow_snapshot`, `mastra_ai_spans`, `mastra_knowledge_*`, etc.) backing Copilot/Agent chat memory and tracing.

### Cloud Billing & Legacy Gitroom Models *(non-core for self-hosted)*
- **`Subscription`** (`organizationId`, `subscriptionTier`, `provider` (`stripe`/`revenuecat`), `identifier`, `cancelAt`, `period`, `totalChannels`, `isLifetime`), **`UsedCodes`** (lifetime/AppSumo codes).
- **Legacy Gitroom**: `GitHub`, `Star`, `Trending`, `TrendingLog`, `ItemUser`, `SocialMediaAgency`, `SocialMediaAgencyNiche`, `MessagesGroup`, `Messages`, `Orders`, `OrderItems`, `PayoutProblems`.

---

## 2. HTTP API Surface

### Middleware & Auth Layers (`apps/backend/src/api/api.module.ts`, `apps/backend/src/public-api/public.api.module.ts`)
- **Authenticated App API (`AuthMiddleware`)**: JWT in `auth` cookie or `auth` header + optional `showorg` org selector + optional `impersonate` (SuperAdmin). Runs `PoliciesGuard` globally for `@CheckPolicies(...)`.
- **Public / Integration API (`/public/v1/*`, `PublicAuthMiddleware`)**: `Authorization: <apiKey>` or `Authorization: Bearer pos_<oauthToken>`. Supports `x-postiz-org` & `x-postiz-include-deleted` headers for SuperAdmin API keys.
- **Widget APIs**: `UploadWidgetAuthMiddleware` (`/media-widget`), `ClippingWidgetAuthMiddleware` (`/clipping-widget`) using signed short-lived tickets for MCP/embedded widgets.
- **Unauthenticated**: `/`, `/auth/*`, `/public/*`, `/oauth/*` (except `POST /oauth/authorize` which uses `AuthMiddleware`), `/integrations` (`NoAuthIntegrationsController`), `/payment/*`, `/stripe`, `/monitor/*`, `/enterprise/*`.

### Controllers in `apps/backend/src/api/routes`

#### 1. `AuthController` (`/auth`) — *Public*
- `GET /auth/can-register` — Check if registration is allowed (`DISABLE_REGISTRATION`).
- `GET /auth/attribution` — Read signup attribution cookie.
- `POST /auth/register` — Register local/OAuth user + create default org (`CreateOrgUserDto`: `email`, `password`, `company`, `provider`, `providerToken`, `attribution`).
- `POST /auth/login` — Login local/OAuth (`LoginUserDto`: `email`, `password`, `provider`, `providerToken`). Sets `auth` cookie.
- `POST /auth/forgot` / `POST /auth/forgot-return` — Request & complete password reset (`ForgotPasswordDto`, `ForgotReturnPasswordDto`).
- `POST /auth/activate` / `POST /auth/resend-activation` — Activate email account (`code`).
- `GET /auth/oauth/:provider`, `POST /auth/oauth/:provider/redirect`, `POST /auth/oauth/:provider/exists`, `GET /auth/oauth-mobile-callback` — Social/SSO login providers (`GITHUB`, `GOOGLE`, `APPLE`, `FARCASTER`, `WALLET`, `GENERIC` OIDC/OAuth).
- `POST /auth/farcaster/signer`, `GET /auth/farcaster/signer` — Farcaster Neynar signer polling (`ThrottlerRealIpGuard`).

#### 2. `UsersController` (`/user`) — *AuthMiddleware*
- `GET /user/self` — Current user, active org, role, tier/limits, impersonation state, API key visibility.
- `GET /user/personal`, `POST /user/personal` — Profile name, bio, avatar (`UserDetailDto`).
- `GET /user/email-notifications`, `POST /user/email-notifications` — Toggle `sendSuccessEmails`, `sendFailureEmails`, `sendStreakEmails`, `sendInfoEmails`.
- `POST /user/timezone` — Save user UTC offset + IANA `timezoneName`.
- `GET /user/organizations`, `POST /user/change-org`, `POST /user/join-org` — Multi-org switching & invite acceptance.
- `POST /user/api-key/rotate` — Rotate org API key (`@CheckPolicies([Create, ADMIN])`).
- `GET /user/subscription`, `GET /user/subscription/tiers` — Current plan & pricing tiers (`ADMIN`).
- `GET /user/delete-account-info`, `POST /user/delete-account`, `POST /user/delete-account-link/check`, `POST /user/delete-account-link` — Self-service & tokenized account deletion.
- `GET /user/impersonate`, `POST /user/impersonate`, `POST /user/switch`, `POST /user/impersonate/send-deletion-link` — SuperAdmin user search/impersonation.
- `GET /user/review-ask`, `POST /user/review-ask`, `GET /user/chatbase-token`, `POST /user/t`, `POST /user/logout` — Review prompt, support widget token, analytics tracking, logout.

#### 3. `PostsController` (`/posts`) — *AuthMiddleware*
- `GET /posts` — Calendar window query (`GetPostsDto`: `startDate`, `endDate`, `customer`).
- `GET /posts/list` — Paginated list view (`GetPostsListDto`).
- `GET /posts/search` — Full-text post search (`SearchPostsDto`).
- `GET /posts/find-slot`, `GET /posts/find-slot/:id` — Next available posting slot across org or single channel.
- `GET /posts/:id`, `GET /posts/group/:group`, `GET /posts/group/:group/debug-export`, `GET /posts/old` — Single post, grouped cross-channel post, debug JSON export, legacy history.
- `POST /posts` (`@CheckPolicies([Create, POSTS_PER_MONTH])`) — Create/update/schedule/draft/publish-now posts (`CreatePostDto`: `type` (`draft`|`schedule`|`now`|`update`), `date`, `shortLink`, `inter` (repeat interval days), `republish`, `tags[]`, `posts[]` with per-channel `integration.id`, `group`, `automationId`, discriminated `settings` DTO, and `value[]` array of `{id, content, delay, image[]}` for threads/comments).
- `POST /posts/valid` — Dry-run validate post payloads against provider limits & media checks.
- `PUT /posts/:id/date` — Drag-and-drop reschedule (`date`, optional group scope).
- `DELETE /posts/:group` — Soft-delete post group and cancel Temporal workflows.
- `POST /posts/separate-posts` — Split a multi-channel post group into independent posts.
- `POST /posts/should-shortlink` — Detect URLs needing shortening.
- `GET /posts/:id/statistics`, `GET /posts/:id/missing`, `GET /posts/:id/release-url`, `PUT /posts/:id/release-id` — Post stats, missing release linking (for manual/TikTok inbox posts), release URL resolution.
- `POST /posts/:id/comments`, `PUT /posts/comments/:commentId/resolve` — Create/reply/resolve review comments.
- `GET/POST /posts/tags`, `PUT/DELETE /posts/tags/:id` — CRUD org post tags (`name`, `color`).
- `POST /posts/generator`, `POST /posts/generator/draft` (`POSTS_PER_MONTH`) — AI post generator & draft creation.

#### 4. `IntegrationsController` (`/integrations`) — *AuthMiddleware*
- `GET /integrations/list` — All connected channels for org (plus missing scopes/features).
- `GET /integrations/:id` — Single channel details & pages (for `inBetweenSteps` channels).
- `GET /integrations/social/:integration` (`@CheckPolicies([Create, CHANNEL])`) — Generate OAuth URL (supports `refresh`, `externalUrl`, `timezone`, `state`).
- `POST /integrations/provider/:id/connect` (`CHANNEL`) — Finish multi-step page selection (Facebook/IG/LinkedIn Page/YouTube/GMB/Tumblr).
- `POST /integrations/:id/settings`, `POST /integrations/:id/time` (`IntegrationTimeDto`), `POST /integrations/:id/nickname`, `PUT /integrations/:id/custom-name`, `PUT /integrations/:id/group`, `PUT /integrations/:id/customer-name` — Channel settings, posting slot times, nickname/avatar, customer folder assignment.
- `GET /integrations/customers`, `PUT /integrations/customers/:id` — List/rename customer groups.
- `POST /integrations/disable`, `POST /integrations/enable`, `DELETE /integrations` — Toggle or soft-delete channel.
- `POST /integrations/mentions`, `POST /integrations/function` (`IntegrationFunctionDto`) — Live provider mention autocomplete & dynamic provider actions (e.g., list Discord channels, Reddit subreddits, Pinterest boards, WordPress taxonomies, Slack channels).
- `GET /integrations/plug/list`, `GET/POST /integrations/:id/plugs` (`PlugDto`), `PUT /integrations/plugs/:id/activate`, `GET /integrations/:identifier/internal-plugs` — Global & post-level plugs CRUD.
- `GET /integrations/telegram/links`, `GET /integrations/telegram/updates`, `POST /integrations/moltbook/register`, `GET /integrations/moltbook/status` — Provider-specific pairing helpers.

#### 5. `NoAuthIntegrationsController` (`/integrations`) — *Public / Tokenized*
- `GET /integrations` — List available social & article provider metadata.
- `POST /integrations/social-connect/:integration` (`CHANNEL`) — Complete OAuth callback (`ConnectIntegrationDto`: `state`, `code`, `timezone`, `refresh?`).
- `GET/POST /integrations/public/connect/:token`, `POST /integrations/public/provider/:id/connect` — Shareable client connect links (`ThrottlerRealIpGuard`).
- `POST /integrations/extension-refresh` — Chrome extension cookie sync (e.g., Skool).

#### 6. `MediaController` (`/media`) — *AuthMiddleware*
- `GET /media` — Paginated media library (`page`, `search`).
- `GET /media/:id/status` — Poll async video transcoding/normalization status.
- `POST /media/upload-simple`, `POST /media/upload-server`, `POST /media/save-media`, `POST /media/:endpoint` — Direct multipart upload, Uppy S3/R2 multipart presign endpoints, and save metadata.
- `POST /media/information` (`SaveMediaInformationDto`: `id`, `alt`, `thumbnail`, `thumbnailTimestamp`) — Update alt text & video thumbnail.
- `DELETE /media/:id` — Soft-delete media asset.
- `POST /media/generate-image`, `POST /media/generate-image-with-prompt` — AI image generation.
- `GET /media/video-options`, `GET /media/generate-video/:type/allowed`, `POST /media/generate-video` (`VideoDto`), `POST /media/video/function` — AI video generation (`images-slides`, `seedance`).

#### 7. `AnalyticsController` (`/analytics`) — *AuthMiddleware*
- `GET /analytics/:integration?date=` — Channel time-series metrics + previous-period comparison + breakdowns.
- `GET /analytics/:integration/posts?date=` — Top posts for channel in date window.
- `GET /analytics/post/:postId?date=` — Single post analytics.

#### 8. `AutomationsController` (`/automations`) — *AuthMiddleware*
- `GET /automations/types`, `GET /automations`, `GET /automations/:id`, `GET /automations/post/:id` — Supported platforms, list rules, detail + run logs, per-post runs.
- `POST /automations`, `PUT /automations/:id` (`AutomationDto`: `name`, `platform`, `trigger: {match, keywords[], exclude[]}`, `reply[]`, `dm[]`, `channels[]`, `activated`), `PUT /automations/:id/activate`, `DELETE /automations/:id`.

#### 9. `AutopostController` (`/autopost`) — *AuthMiddleware*
- `GET /autopost`, `POST /autopost` (`@CheckPolicies([Create, WEBHOOKS], [Create, AUTO_POST])`), `PUT /autopost/:id` (`[Update, AUTO_POST]`), `DELETE /autopost/:id`, `POST /autopost/:id/active`, `POST /autopost/send` (test RSS URL).
- `AutopostDto`: `title`, `content`, `url`, `lastUrl`, `onSlot`, `syncLast`, `active`, `addPicture`, `generateContent`, `integrations[]`.

#### 10. `WebhookController` (`/webhooks`) — *AuthMiddleware*
- `GET /webhooks`, `POST /webhooks` (`@CheckPolicies([Create, WEBHOOKS])`), `PUT /webhooks`, `DELETE /webhooks/:id`, `POST /webhooks/send` (test webhook). `WebhooksDto`: `name`, `url`, `integrations[]`.

#### 11. `SignatureController` (`/signatures`) — *AuthMiddleware*
- `GET /signatures`, `GET /signatures/default`, `POST /signatures`, `PUT /signatures/:id`, `DELETE /signatures/:id`. `SignatureDto`: `content`, `autoAdd`.

#### 12. `SetsController` (`/sets`) — *AuthMiddleware*
- `GET /sets`, `POST /sets`, `PUT /sets`, `DELETE /sets/:id`. `SetsDto`: `name`, `content` (JSON).

#### 13. `SettingsController` (`/settings`) — *AuthMiddleware*
- `GET /settings/team`, `POST /settings/team` (`AddTeamMemberDto`: `email`, `role`, `sendEmail`), `PUT /settings/team/:id` (`UpdateTeamMemberRoleDto`), `DELETE /settings/team/:id` — All require `@CheckPolicies([Create, TEAM_MEMBERS], [Create, ADMIN])`.
- `POST /settings/team/add` — SuperAdmin direct team add.
- `GET /settings/shortlink`, `POST /settings/shortlink` (`ADMIN`) — Org shortlink preference (`ASK`/`YES`/`NO`).

#### 14. `NotificationsController` (`/notifications`) — *AuthMiddleware*
- `GET /notifications` — Unread indicator + recent summary.
- `GET /notifications/list` — Notification list (also advances `User.lastReadNotifications`).

#### 15. `CopilotController` (`/copilot`) — *AuthMiddleware*
- `POST /copilot/chat` — CopilotKit runtime streaming endpoint.
- `POST /copilot/agent`, `GET /copilot/:thread/list` (`@CheckPolicies([Create, AI])`), `GET /copilot/list`, `GET /copilot/credits` — Mastra AI agent chat threads & credit balance.

#### 16. `ClippingController` (`/clipping`) & `ClippingWidgetController` (`/clipping-widget`)
- `POST /clipping` (`ClippingDto`: `url`, `integrations[]`, `clips`, `fit`), `GET /clipping`, `GET /clipping/:id` — AI long-to-short video clipping jobs.
- `GET /clipping-widget/status` (`ClippingWidgetAuthMiddleware`) — MCP widget polling.

#### 17. `MediaWidgetController` (`/media-widget`) — *UploadWidgetAuthMiddleware*
- `POST /media-widget/upload`, `GET /media-widget/status` — Sandboxed upload widget for MCP/ChatGPT.

#### 18. `ThirdPartyController` (`/third-party`) — *AuthMiddleware*
- `GET /third-party/list`, `GET /third-party`, `POST /third-party/:identifier` (add API key), `DELETE /third-party/:id`, `POST /third-party/:id/submit`, `POST /third-party/function/:id/:functionName`, `POST /third-party/:id/import` (`ImportMediaDto`). Covers **HeyGen**, **ReelFarm**, **HubSpot**.

#### 19. `OAuthAppController` (`/user/oauth-app`), `ApprovedAppsController` (`/user/approved-apps`), `OAuthController` (`/oauth`)
- `/user/oauth-app` (`ADMIN`): `GET/POST/PUT/DELETE /`, `POST /rotate-secret` — Manage org's OAuth client app.
- `/user/approved-apps`: `GET /`, `DELETE /:id` — User's granted OAuth app tokens.
- `/oauth`: `POST /register` (RFC 7591 dynamic client registration), `GET /authorize`, `POST /authorize` (*AuthMiddleware*), `POST /authorize/self-hosted`, `POST /token` (auth code + PKCE exchange), `GET/POST /userinfo`, `GET /hubspot/callback`.

#### 20. `PublicController` (`/public`) — *Public*
- `GET /public/posts/:id` — Public post preview payload.
- `GET /public/posts/:id/comments`, `POST /public/posts/:id/comments` (`CreatePublicCommentDto`: `content`, `anchorStart`, `anchorEnd`, `anchorQuote`, `parentId`, `displayName`, `recaptchaToken`) — Public preview commenting.
- `GET/POST /public/automations/:platform` — Inbound platform webhooks (Meta/Instagram/Facebook comment & DM events, challenge verification & signature check).
- `GET /public/stream?url=` — Proxied media stream.
- `POST /public/agent`, `POST /public/review-ask/:action`, `POST /public/delete-account-link`, `POST /public/t`, `POST /public/modify-subscription`.

#### 21. `AdminController` (`/admin`) & `AnnouncementsController` (`/announcements`) — *AuthMiddleware + SuperAdmin checks*
- `GET /admin/errors`, `GET /admin/errors/platforms`, `GET /admin/stats` — SuperAdmin error inspector & platform metrics.
- `GET /announcements` (all auth users), `POST /announcements`, `DELETE /announcements/:id` (SuperAdmin).

#### 22. Billing, Payment, Enterprise, Monitor & Root Controllers *(cloud-billing / ops)*
- `BillingController` (`/billing`, mostly `ADMIN`): Stripe checkout/embedded, subscribe, prorate, cancel, invoices, portal, renewal, trial finish, coupons, discounts, charges, refunds, credits usage/grants, chatbase refund.
- `StripeController` (`/stripe`): `POST /stripe` webhook. `PaymentController` (`/payment`): `POST /payment/:provider` (RevenueCat webhook).
- `EnterpriseController` (`/enterprise`): `POST /create-user`, `POST /url`, `POST /delete-channel` (API-secret B2B provisioning).
- `MonitorController` (`/monitor`): `GET /monitor/queue/:name`. `RootController` (`/`): `GET /` health check.

### Public API v1 (`apps/backend/src/public-api/routes/v1/public.integrations.controller.ts` — `/public/v1`)
Auth: `PublicAuthMiddleware` (Org API Key or OAuth `pos_` token).
- **Identity & Channels**: `GET /is-connected`, `GET /me`, `GET /groups`, `GET /integrations`, `GET /integration-settings/:id`, `GET /social/:integration` (`CHANNEL`), `POST /integrations/connect` (`CHANNEL`, generate connect link), `DELETE /integrations/:id`, `POST /integration-trigger/:id` (call provider dynamic function).
- **Posts**: `GET /posts`, `POST /posts` (`POSTS_PER_MONTH`, validates + schedules/drafts/publishes), `DELETE /posts/:id`, `DELETE /posts/group/:group`, `GET /find-slot/:id`, `GET /posts/:id/missing`, `PUT /posts/:id/settings`, `PUT /posts/:id/attachments`, `PUT /posts/:id/status`, `PUT /posts/:id/release-id`.
- **Media**: `POST /upload` (multipart), `POST /upload-from-url`, `GET /media`, `GET /media/:id/status`.
- **Analytics & Notifications**: `GET /analytics/:integration`, `GET /analytics/post/:postId`, `GET /notifications`.
- **AI Video & Clipping**: `POST /generate-video`, `POST /video/function`, `POST /clipping`, `GET /clipping`, `GET /clipping/:id`.
- **SuperAdmin Debug** (`@UseGuards(SuperAdminGuard)`): `GET /users`, `GET /debug/posts/:id`, `GET /debug/account`, `GET /debug/channels`, `GET /debug/activity`, `POST /credits/reset`.

---

## 3. Background Workflows (`apps/orchestrator`)

Original Postiz uses **Temporal** (`nestjs-temporal-core`) with:
- **`main` task queue**: hosts all workflows + general activities.
- **Per-provider activity-only queues** (e.g., `x`, `instagram`, `linkedin`, `reddit`): enforce per-provider `maxConcurrentJob` concurrency caps across workers (`EXCLUDE_QUEUE`, `WORKER_CONCURRENCY_DIVIDER`), with 15s heartbeat throttling.
- **Email task queues** (`priority`, `bulk`): server-side `maxTaskQueueActivitiesPerSecond` rate limiting.

### Workflow Catalog
| Workflow | Purpose & Key Mechanics |
|---|---|
| **`postWorkflowV112`** *(latest of v1.0.1–v1.1.2)* | **Core publishing engine.** (1) Fetches post, validates `state === 'QUEUE'`, sleeps until `publishDate` (unless `postNow`). (2) Checks channel `refreshNeeded` / `disabled`. (3) Publishes main post via `postSocialPending` (30m timeout, 3m heartbeat, **no SDK auto-retry** to prevent duplicate posts). (4) If platform returns `status: 'pending'`, enters `resolvePending` loop: polls `checkPostStatus` every 20s (up to 90 checks / ~30m), calls `finalizePost` when `ready` until `completed`. (5) Error classification (`handleActivityError`): heartbeat timeout with *zero* heartbeat details = never started (safe to retry); `refresh_token` = refresh via `refreshTokenWithCause` and retry up to 5x; `bad_body` = mark `ERROR` & notify; timeout/exhausted = `markUnconfirmed` (never blindly retry to avoid duplicates). (6) Publishes threaded comments sequentially (`postComment`) respecting per-comment `delay` (minutes). (7) Updates DB (`PUBLISHED`, `releaseId`, `releaseURL`), sends in-app notification + queues digest email, fires `sendWebhooks`. (8) Schedules sorted post-publish actions: **internal plugs** (`@PostPlug`, e.g., cross-account repost/comment), **global plugs** (`@Plug`, polled `totalRuns` times every `delay` ms), and **repeat-post** (`intervalInDays` spawns abandoned child `postWorkflowV112`). |
| **`missingPostWorkflow`** | Hourly watchdog (`searchForMissingThreeHoursPosts`) sweeping stuck `QUEUE` posts whose publish time passed (last 3 hours) and restarting publishing. Uses `continueAsNew` every 24 loops. |
| **`refreshTokenWorkflow`** | Per-integration proactive OAuth refresh loop: sleeps until `integration.tokenExpiration`, re-checks channel isn't deleted/disabled, calls `refreshToken`, repeats. |
| **`autoPostWorkflow`** | Per-RSS-feed loop: runs `autoPost(id)` every 1 hour (parses RSS/Atom, compares `lastUrl`, optionally AI-rewrites & attaches image, schedules on next slot or immediately). `continueAsNew` every 24 loops. |
| **`automationWorkflow`** | Per-channel (`automation_<integrationId>`) signal-driven (`newAutomationRun`) worker: drains `QUEUED` `AutomationRun` rows FIFO with a 5-second sleep between runs (respecting Meta's 750/hr private-reply limit) via `nextAutomationRun` -> `runAutomation` -> `failAutomationRun`. |
| **`automationCleanupWorkflow`** | Daily cron: deletes `AutomationRun` records older than 90 days, closes orphaned `QUEUED` runs, and re-subscribes active channels to platform webhooks (`resubscribeAutomationChannels`). |
| **`digestEmailWorkflowV2`** | Per-org signal-driven (`emailSignal`) email batcher: waits 1 hour after first event, filters by each user's `sendSuccessEmails`/`sendFailureEmails`/`sendInfoEmails`, appends optional review ask, enqueues via `sendEmailAsync`, `continueAsNew`. |
| **`sendSingleEmailWorkflow`** | Single-email delivery routed to `priority` (`addTo === 'top'`) or `bulk` (`bottom`) rate-limited queue. |
| **`streakWorkflowV2`** | Per-org posting streak tracker: sets `streakSince`, wakes 24h after last publish, ends streak + emails users if no newer post was published. |
| **`processMediaWorkflow`** | Submits uploaded video to external RunPod normalization service (`submitMediaProcessing`, 1 attempt), polls `checkMediaProcessing` every 5s up to 1h, marks `ready` or `failMediaProcessing`. |
| **`clippingWorkflow` & `clippingClipWorkflow`** | Orchestrates AI video clipping: analyse URL -> optional transcription -> AI clip selection -> parallel child `clippingClipWorkflow` per clip (fetch segment -> caption -> render) -> create draft posts -> refund/finalize credits. |
| **`generateVideoWorkflow`** | Single-attempt (40m timeout, credit-consuming) AI video generation (`images-slides`, `seedance`). |
| **`encryptTokensWorkflow`** | Manual migration utility paginating integrations to encrypt plaintext tokens at rest. |

---

## 4. Social Provider Interface & Providers

### Interface (`libraries/nestjs-libraries/src/integrations/social/social.integrations.interface.ts`)
- **`IAuthenticator`**: `generateAuthUrl(clientInfo?)`, `authenticate(params, clientInfo?) -> AuthTokenDetails`, `refreshToken(refreshToken)`, optional `reConnect`, `analytics(id, token, days, offset?) -> AnalyticsData[]`, `analyticsDays()`, `analyticsPreviousPeriod`, `postAnalytics(...)`, `resolveReleaseId(...)`, `releaseUrl(...)`, `changeNickname`, `changeProfilePicture`, `missing` (discover unlinked posts).
- **`ISocialMediaIntegration`**: `post(id, token, postDetails[], integration) -> PostResponse[]`, optional `postPending(...)` (returns `status: 'pending'` + opaque `pendingData`), optional `comment(id, postId, lastCommentId, token, postDetails[], integration)`.
- **`SocialProvider`** extends both with:
  - Identity & UX: `identifier`, `name`, `toolTip?`, `editor` (`none`|`normal`|`markdown`|`html`), `maxLength(additionalSettings?, settings?)`, `dto?` (class-validator settings DTO), `inlineImages?`, `stripLinks?`, `convertToJPEG?`.
  - Auth & Connection: `scopes`, `optionalScopes?`, `features?: ProviderFeature[]` (surfaces reconnect banners per page `calendar`|`analytics`|`automations`), `isBetweenSteps` (requires page/channel selection step), `multiAdd?`, `pageRequiredToPost?`, `oneTimeToken?`, `isWeb3?`, `isChromeExtension?` + `extensionCookies?`, `customFields?()` (for API key / instance URL providers), `externalUrl?()` (dynamic OAuth app registration e.g. Mastodon), `fetchPageInformation?`, `grantedScopes?`.
  - Publishing & Async Status: `checkValidity(posts, settings, additionalSettings)`, `checkPostStatus(token, pendingData, integration) -> PendingCheckResponse` (`pending`|`ready`|`completed`), `finalizePost(...)`, `refreshWait?`, `refreshRepeat?`, `refreshCron?`, `noRefreshBeforeCall?`, `migrationMatch(...)`.
  - Mentions & Automations: `mention(token, {query}, id, integration)`, `mentionFormat(idOrHandle, name)`, `automationWebhookGroup?`, `automationVerification?`, `automationEvents?`, `subscribeToAutomations?`, `automationCommentExists?`.
- **Plugs Decorators**:
  - `@Plug` (global per-channel trigger): `bluesky` (autoRepost, autoPlug), `linkedin-page` (autoRepost, autoPlug), `threads` (autoPlug), `x` (autoRepost, autoPlug).
  - `@PostPlug` (per-post cross-account action): `linkedin` (addComment, repostPostUsers), `x` (repostPostUsers).

### All 36 Social Providers (`libraries/nestjs-libraries/src/integrations/social/`)
| # | Identifier | Name | Auth / Connection | Max Len | Editor | Notable Capabilities |
|---|---|---|---|---|---|---|
| 1 | `x` | X (Twitter) | OAuth 1.0a / 2.0 | 280 (100k articles) | `html` | Threads/comments, polls, mentions, analytics + postAnalytics, `postPending`, `@Plug` (2), `@PostPlug` (1) |
| 2 | `linkedin` | LinkedIn (Personal) | OAuth 2.0 (`oneTimeToken`) | 3,000 | `normal` | Comments, mentions, carousels/docs, `postPending`, `@PostPlug` (2) |
| 3 | `linkedin-page` | LinkedIn Page | OAuth 2.0 (`isBetweenSteps`, `multiAdd`) | 3,000 | `normal` | Company page picker, comments, analytics + postAnalytics, `postPending`, `@Plug` (2) |
| 4 | `facebook` | Facebook Page | OAuth 2.0 (`isBetweenSteps`, `multiAdd`) | 63,206 | `normal` | Page picker, Reels/stories/comments, analytics + postAnalytics, `postPending`, **Automations** |
| 5 | `instagram` | Instagram (FB Business) | OAuth 2.0 via Meta (`isBetweenSteps`, `multiAdd`) | 2,200 | `normal` | Feed/Reels/Carousels/Stories, comments, analytics + postAnalytics, `postPending`, **Automations** |
| 6 | `instagram-standalone` | Instagram (Standalone) | Instagram OAuth 2.0 | 2,200 | `normal` | Direct IG login without FB page, comments, analytics + postAnalytics, `postPending`, **Automations** |
| 7 | `threads` | Threads | Meta OAuth 2.0 | 500 | `normal` | Threads/comments, mentions, analytics + postAnalytics, `postPending`, `@Plug` (1) |
| 8 | `tiktok` | TikTok (Content Posting) | OAuth 2.0 | 2,000 | `normal` | Video & photo posts, privacy/duet/stitch DTO, analytics + postAnalytics, `postPending`, `missing` |
| 9 | `tiktok-business` | TikTok (Business API) | TikTok Business OAuth | 2,200 (4k photos) | `normal` | Business API publishing, analytics + postAnalytics, `postPending` |
| 10 | `youtube` | YouTube | Google OAuth (`isBetweenSteps`) | 5,000 | `normal` | Videos & Shorts, channel picker, thumbnail/tags/visibility DTO, analytics + postAnalytics, `postPending` |
| 11 | `pinterest` | Pinterest | OAuth 2.0 | 500 | `normal` | Board selector DTO, pins/video pins, analytics + postAnalytics, `postPending` |
| 12 | `reddit` | Reddit | OAuth 2.0 | 10,000 | `normal` | Multi-subreddit posting with flair/type DTO, comments, postAnalytics, `postPending` |
| 13 | `bluesky` | Bluesky | App password (`customFields`) | 300 | `normal` | ATProto threads/comments, mentions, postAnalytics, `postPending`, `@Plug` (2) |
| 14 | `mastodon` | Mastodon (mastodon.social) | OAuth 2.0 | 500 | `normal` | Threads/comments, media, postAnalytics, `postPending` |
| 15 | `mastodon-custom` | Mastodon Custom Instance | Dynamic OAuth (`externalUrl`) | 500 | `normal` | Any self-hosted Mastodon domain, threads/comments, postAnalytics, `postPending` |
| 16 | `discord` | Discord | Bot OAuth 2.0 | 1,980 | `markdown` | Guild channel selector DTO, threaded replies, mentions |
| 17 | `slack` | Slack | OAuth 2.0 | 400,000 | `normal` | Channel selector DTO, thread replies |
| 18 | `telegram` | Telegram | Bot token / channel pairing (`isWeb3` flag) | 4,096 | `html` | Channel/group posting, media groups, replies |
| 19 | `gmb` | Google My Business | Google OAuth (`isBetweenSteps`, `multiAdd`) | 1,500 | `normal` | Location picker, CTA/event/offer posts, analytics + postAnalytics |
| 20 | `dribbble` | Dribbble | OAuth 2.0 | 40,000 | `normal` | Shots with team/tags DTO, postAnalytics |
| 21 | `tumblr` | Tumblr | OAuth 2.0 (`isBetweenSteps`) | 32,768 | `normal` | Blog picker, tags/state DTO, postAnalytics |
| 22 | `vk` | VK | OAuth 2.0 | 2,048 | `normal` | Wall posts, media, comments, postAnalytics |
| 23 | `medium` | Medium | Integration token (`customFields`) | 100,000 | `markdown` | Long-form articles, publications, tags/canonical URL DTO |
| 24 | `devto` | Dev.to | API key (`customFields`) | 100,000 | `markdown` | Articles, cover image, series, org, tags DTO, postAnalytics |
| 25 | `hashnode` | Hashnode | API key (`customFields`) | 10,000 | `markdown` | Articles via GraphQL, publications, tags (`hashnode.tags.ts`), postAnalytics |
| 26 | `wordpress` | WordPress | Site URL + Application Password (`customFields`) | 100,000 | `html` | Custom post types, categories/tags taxonomies, featured media DTO |
| 27 | `listmonk` | ListMonk | Instance URL + Basic Auth (`customFields`) | 100M | `html` | Newsletter campaign creation/sending, list/template selector, postAnalytics |
| 28 | `lemmy` | Lemmy | Instance URL + credentials (`customFields`) | 10,000 | `normal` | Federated community posts & comments, postAnalytics |
| 29 | `nostr` | Nostr | Private key / relays (`customFields`) | 100,000 | `normal` | Signed Nostr notes & threaded replies |
| 30 | `wrapcast` | Farcaster (Warpcast) | Neynar signer (`isWeb3`) | 800 | `normal` | Casts, channels/subreddits DTO, threaded replies, postAnalytics |
| 31 | `twitch` | Twitch | OAuth 2.0 | 500 | `normal` | Chat/announcement messages, comments |
| 32 | `kick` | Kick | OAuth 2.0 | 500 | `normal` | Chat messages, comments |
| 33 | `mewe` | MeWe | OAuth 2.0 | 63,206 | `normal` | Feed/group posts |
| 34 | `skool` | Skool | Chrome Extension cookies (`isChromeExtension`) | 5,000 | `normal` | Community posts & comments via synced browser session |
| 35 | `whop` | Whop | OAuth 2.0 | 50,000 | `markdown` | Company/experience forum posts & comments |
| 36 | `moltbook` | Moltbook | API registration (`isWeb3`) | 300 | `normal` | Short posts & comments |

---

## 5. Frontend Screens & Workflows

### Next.js App Routes (`apps/frontend/src/app`)
- **Main App `(app)/(site)`**:
  - `/launches` — Main Calendar & Channel Sidebar (Day / Week / Month / List views).
  - `/analytics` — Social Platform Analytics dashboard (channel selector, date range, KPI sparklines, period delta, breakdowns, top posts).
  - `/media` — Media Library (grid, search, drag-drop upload, image editor, AI image/video generation, alt text & video thumbnail editor).
  - `/automations` — Comment-to-DM & Auto-Reply rules manager (feature-flagged).
  - `/agents` & `/agents/[id]` — AI Agent chat workspace (CopilotKit + Mastra threads).
  - `/settings` — Unified tabbed Settings page (`Global Settings`, `Agents / Dev`, `Teams`, `Webhooks`, `Auto Post`, `Sets`, `Signatures`, `Integrations`, `Plugs`, `Apps`).
  - `/plugs`, `/third-party` — Standalone routes for Plugs & Third-Party integrations.
  - `/billing`, `/billing/lifetime` — Cloud Stripe billing & lifetime code redemption.
  - `/admin/errors`, `/admin/stats` — SuperAdmin error logs & system statistics.
  - `/err` — Generic error screen.
- **Auth `(app)/auth`**: `/auth` (register), `/auth/login`, `/auth/login-required`, `/auth/activate`, `/auth/activate/[code]`, `/auth/forgot`, `/auth/forgot/[token]`.
- **Public / Shareable `(app)/(preview)`**: `/p/[id]` (public post preview with inline text-anchored comments & replies), `/delete-account/[token]`, `/review-ask/[action]`.
- **Channel OAuth & Connect Flows**: `/integrations/social/[provider]` (OAuth callback handler), `/integrations/connect/[token]` (client-facing shareable connect link), `/oauth/authorize` (Postiz OAuth provider consent + self-hosted MCP flow).
- **Chrome Extension / Embed `(extension)` & `(provider)`**: `/modal/[style]/[platform]`, `/provider/add`, `/provider/[p]`.

### Key Component Workflows (`apps/frontend/src/components`)
1. **Calendar & Launches (`launches/`)**:
   - Left channel sidebar grouped by `Customer` with search/filter, add-channel modal, reconnect warnings (`reconnect.suggested.tsx`), channel settings/posting-times editor, disable/delete.
   - Multi-view calendar (`calendar.tsx`, `calendar.context.tsx`): **Day** (posting-slot rows + live `DayNowLine`), **Week** (hourly/slot grid + `WeekNowLine`), **Month**, and **List**; `react-dnd` drag-and-drop rescheduling; filter by channel/customer/tag; full-text post search modal (`search.posts.modal.tsx`); merge/separate posts; missing release ID linker (`missing-release.modal.tsx`); recurring post badges; creation method badges (Web/API/MCP/CLI/AutoPost).
2. **Post Composer (`new-launch/`)**:
   - Split-pane modal (`add.edit.modal.tsx`, Zustand `store.ts`): Global mode vs per-channel tabs (`picks.socials.component.tsx`, `select.current.tsx`).
   - Rich editors (`editor.tsx`): TipTap/ProseMirror (bold, underline, headings, bullets, links, inline images, `@mention` autocomplete) + Markdown editor (`@uiw/react-md-editor`) depending on provider `editor` mode.
   - Multi-item thread/comment builder (`add.post.button.tsx`, per-comment `delay.component.tsx`, `thread.finisher.tsx`).
   - Media attachments + per-media alt text/thumbnail (`media.settings.section.tsx`), Polotno canvas design editor (`polonto.tsx`), AI image & video modals (`ai.image.tsx`, `ai.video.tsx`).
   - 36 provider-specific settings & live preview panels (`new-launch/providers/<provider>/`) + generic/shared preview (`provider-preview/`).
   - Footer controls: schedule date/time picker, "Find next slot", repeat interval (`repeat.component.tsx`), tags selector, signature insert, Sets loader/saver, shortlink toggle, automation attachment (`automation.select.component.tsx`), Save as Draft / Add to Queue / Post Now.
3. **Media Library (`media/`, `videos/`)**: Uppy direct/multipart uploader (`new.uploader.tsx`), async processing status polling, grid with search & pagination, reusable `ShowMediaBoxModal` picker, AI video generator wizard.
4. **Analytics (`platform-analytics/`, `analytics/`)**: Channel metric cards with % change vs previous period (`analytics.metric.tsx`), multi-series charts (`analytics.chart.tsx`), dimension breakdowns (`analytics.breakdowns.tsx`), top posts table (`analytics.top.posts.tsx`). (`analytics/` also holds legacy GitHub stars/forks charts.)
5. **Settings & Productivity (`settings/`, `webhooks/`, `autopost/`, `sets/`, `plugs/`, `automations/`, `third-parties/`)**:
   - **Global Settings**: Password/auth, metric/time format, email notification toggles, shortlink preference (`ASK`/`YES`/`NO`), delete account.
   - **Team**: Invite by email with role (`USER`/`ADMIN`), change role, remove member.
   - **Webhooks**: Create/edit/test outbound webhook URLs bound to specific channels.
   - **Auto Post**: RSS feed CRUD, test fetch, AI content rewrite toggle, slot vs immediate, active switch.
   - **Signatures & Sets**: Reusable signatures (with `autoAdd` default) & post template sets.
   - **Plugs**: Enable/configure per-channel engagement plugs (auto-repost / auto-plug).
   - **Automations**: Comment-to-DM/auto-reply rule builder with keyword match/exclude, live preview (`automation.preview.tsx`), channel assignment, run history.
   - **Public API / Agents & Apps (`public-api/`, `approved-apps/`, `oauth/`)**: View/rotate org API key, MCP server setup snippet with client icons (Claude/Cursor/ChatGPT), OAuth app CRUD + secret rotation, user's approved apps list.
   - **Onboarding (`onboarding/`)**: First-run guided channel connect & post creation modal.
   - **Preview & Comments (`preview/`)**: Shareable `/p/[id]` post approval link with text selection anchoring, threaded comment replies, and resolve toggles.
   - **Notifications (`notifications/`)**: Header bell dropdown with unread badge & feed.
   - **AI Agents (`agents/`)**: Conversational AI agent (`agent.chat.tsx`) powered by CopilotKit + Mastra with tools for scheduling, media, analytics, clipping, and video generation.

---

## 6. Design System

- **Theme Architecture (`apps/frontend/src/app/colors.scss`, `tailwind.config.cjs`, `mode.component.tsx`)**:
  - Tailwind `darkMode: 'class'`. Default class on `<body>` is `dark`; toggled via `mode` cookie (`dark` / `light`) + `modeEmitter` event bus.
  - Two token layers: modern semantic `--new-*` tokens (primary UI) and legacy `--color-*` / `--color-custom1..55` tokens.
  - **Core Dark Palette**: Outer canvas `--new-bgColor: #0e0e0e`, panel surface `--new-bgColorInner: #1a1919`, border `--new-border: #252525`, hairline `--new-bgLineColor: #212121`, hover `--new-box-hover: #201f1f`, text `--new-textColor: 255 255 255`, muted text `--new-textItemBlur: #999999`, primary CTA `--new-btn-primary: #612bd3` (Postiz purple), AI CTA `--new-ai-btn: #d82d7e` (magenta), simple button `--new-btn-simple: #313030`, focused table accent `--new-table-text-focused: #fc69ff`.
  - **Core Light Palette**: Outer canvas `#f0f2f4`, panel surface `#ffffff`, border `#eaecee`, hairline `#e7e9eb`, hover `#f4f6f8`, text `14 14 14`, muted `#777b7f`, focused pill `#ebe8ff` with `#3900b2` text, primary CTA `#612bd3`, AI CTA `#d82d7e`.
  - **Categorical Chart Palette** (6 slots, dark/light calibrated): Blue (`#338ced`/`#257de0`), Orange (`#e76624`/`#f47230`), Teal (`#00a888`/`#00b894`), Amber (`#d28e05`/`#f2a600`), Pink (`#e24d8b`/`#ee7fac`), Green (`#0aac23`/`#008a17`).
  - **Platform Preview Tokens**: Dedicated dark/light variables for LinkedIn, Facebook, Instagram, TikTok, and YouTube mockups.
- **Typography (`plus.jakarta.sans.font.ts`, `tailwind.config.cjs`, `global.scss`)**:
  - Primary UI font: local variable **Plus Jakarta Sans** (`500–700`, normal + italic) applied to `<body>` and shell.
  - Fallback / Tailwind `font-sans`: `Helvetica Neue`; ProseMirror composer uses `Arial` on desktop (`inherit` 14px/20px on mobile).
- **Layout Structure (`apps/frontend/src/components/new-layout/layout.component.tsx`)**:
  - Outer padded frame (`p-[12px]`, `gap-[8px]`, dark `#0e0e0e` / light `#f0f2f4`).
  - **Left Icon Rail**: `80px` wide rounded (`12px`) inner card containing Logo + `TopMenu` (Primary: Calendar/Launches, Agent, Analytics, Automations, Media; Bottom: Affiliate, Billing, Settings). Collapses into slide-over drawer at `mobile` (`<=1025px`).
  - **Main Shell**: Rounded (`12px`) flex container with `1px` hairline separators (`bg-newBgLineColor`):
    - **Top Bar (`80px` desktop / `64px` mobile)**: Hamburger (mobile) + Page `Title` (`24px` semibold) + right utility cluster: Posting Streak badge, Org Selector dropdown, Dark/Light Mode toggle, Language (i18n + RTL via `tailwindcss-rtl` & `ChangeDirClient`), Chrome Extension indicator, Feedback trigger, Notifications bell.
    - **Workspace Body**: Flex row (`gap-[1px]`) hosting sub-sidebar (e.g., Channels sidebar on `/launches`, Settings tab rail `260px` on `/settings`) + main canvas.
- **Global Styles & Libraries (`global.scss`)**:
  - Mantine modals (`border-radius: 24px`, `backdrop-filter: blur(10px)` overlay), TipTap/ProseMirror rich editor + mention chips (`#ae8afc`), diagonal `.repeated-strip` for passed/empty calendar cells, `.dropdown-menu` (`18px` radius, `--menu-shadow`), Uppy dashboard overrides, Tailwind custom breakpoints (`mobile <= 1025px`, `tablet <= 1300px`, `maxMedia <= 1400px`, `iconBreak <= 1560px`, `xs <= 401px`), `tailwind-scrollbar`, `tailwindcss-rtl`.

---

## 7. Roles & Permissions

### Roles
- **Org Roles (`UserOrganization.role`)**: `SUPERADMIN` > `ADMIN` > `USER`.
  - `ADMIN` / `SUPERADMIN` (`isAdmin`): Pass `Sections.ADMIN` checks — can manage billing, team members, API key rotation, shortlink preference, OAuth apps, and see Admin tabs in Settings.
  - `USER`: Can create/edit/schedule posts, manage channels/media/plugs/signatures/sets/webhooks/autopost/automations within org limits; cannot manage team, billing, API keys, or OAuth apps.
- **Global Platform Role (`User.isSuperAdmin`)**: Unlocks `/admin/errors`, `/admin/stats`, `/announcements` write ops, user impersonation (`impersonate` cookie/header), direct team add, and Public API `SuperAdminGuard` (`x-postiz-org` org override, `/public/v1/debug/*`, `/public/v1/users`, `/public/v1/credits/reset`).

### Guards & Policy Enforcement (`apps/backend/src/services/auth/`)
- **`AuthMiddleware`**: Extracts JWT from `auth` cookie (preferred) or header, verifies signature, rejects reset/activation tokens, **re-resolves `User` from DB**, enforces `activated === true` and `sessionsValidAfter`, resolves active org via `showorg` cookie/header (refusing stale orgs with `403` + `reload: true`), handles SuperAdmin impersonation.
- **`PublicAuthMiddleware`**: Accepts Org API key (runs as `SUPERADMIN` for that org) or `pos_` OAuth access token (runs with the approving user's org `Role`). Rejects `x-postiz-org` override unless caller is a non-OAuth SuperAdmin org.
- **`PoliciesGuard` + `PermissionsService` (CASL)**:
  - Evaluates `@CheckPolicies([AuthorizationActions, Sections])` metadata on route handlers. Throws `402 Payment Required` (`SubscriptionException`) on failure.
  - **Sections**: `CHANNEL`, `POSTS_PER_MONTH`, `VIDEOS_PER_MONTH`, `CLIPPING_MINUTES`, `TEAM_MEMBERS`, `COMMUNITY_FEATURES`, `FEATURED_BY_GITROOM`, `AI`, `IMPORT_FROM_CHANNELS`, `ADMIN`, `WEBHOOKS`, `AUTOMATIONS`, `AUTO_POST`.
  - **Self-Hosted Mode (`!process.env.STRIPE_PUBLISHABLE_KEY`)**: Bypasses all plan/quota checks and grants full access EXCEPT `Sections.ADMIN`, which still enforces `role in ['ADMIN', 'SUPERADMIN']`.
  - **Cloud Billing Mode**: Enforces `pricing.ts` tier quotas (`FREE`, `STANDARD`, `TEAM`, `PRO`, `ULTIMATE`) dynamically against live DB counts (connected channels skipping `?refresh=`, monthly posts, webhooks, feature booleans).

---

## 8. Feature-Parity Checklist

### Auth, Organizations & Access Control
- [ ] `[core]` Email/password registration, login, activation, password reset, JWT session invalidation (`sessionsValidAfter`)
- [ ] `[core]` OAuth / OIDC login providers (Google, GitHub, Generic OIDC)
- [ ] `[nice-to-have]` Apple, Farcaster, and Web3 Wallet login providers
- [ ] `[core]` Multi-organization creation, switching (`showorg`), and role-based access (`SUPERADMIN`, `ADMIN`, `USER`)
- [ ] `[core]` Team member email invitations, role updates, and removal
- [ ] `[core]` SuperAdmin error logs, platform stats, global announcements, and user impersonation
- [ ] `[core]` Self-service account deletion (and tokenized deletion links)

### Social Channels & Provider Integrations
- [ ] `[core]` Extensible `SocialProvider` trait/interface (OAuth, refresh, publish, pending/finalize polling, comments, analytics, mentions, dynamic functions, validation)
- [ ] `[core]` Tier-1 providers: X (Twitter), LinkedIn (Personal + Page), Instagram (Standalone + FB Business), Facebook Page, Threads, TikTok (Content + Business), YouTube, Pinterest, Reddit, Bluesky, Mastodon (+ custom instance)
- [ ] `[core]` Community/chat & blog providers: Discord, Slack, Telegram, WordPress, Dev.to, Hashnode, Medium
- [ ] `[nice-to-have]` Extended providers: Google My Business, Dribbble, Tumblr, VK, ListMonk, Lemmy, Nostr, Farcaster, Twitch, Kick, MeWe, Whop, Moltbook, Skool (Chrome extension)
- [ ] `[core]` Multi-step page/channel picker (`isBetweenSteps`, `multiAdd`) & custom credentials flow (`customFields`)
- [ ] `[core]` Customer/brand channel grouping, custom channel names, enable/disable, per-channel posting time slots
- [ ] `[core]` Encrypted OAuth token storage & proactive background token refresh (`refreshTokenWorkflow`) + missing-scope reconnect prompts
- [ ] `[nice-to-have]` Shareable client channel-connect links (`/integrations/connect/[token]`)

### Scheduling, Composer & Publishing Engine
- [ ] `[core]` Calendar UI with Day (slot rows + now line), Week, Month, and List views
- [ ] `[core]` Drag-and-drop post rescheduling, customer/channel/tag filters, and full-text post search
- [ ] `[core]` Multi-channel post composer with Global vs per-channel tabs, live provider previews, and provider-specific settings forms
- [ ] `[core]` Rich text (TipTap/HTML), Markdown, and plain editors with `@mention` autocomplete and character limit validation
- [ ] `[core]` Multi-post threads & delayed follow-up comments (`parentPostId`, `delay`)
- [ ] `[core]` Drafts, Schedule at time, Add to next slot (`find-slot`), Post Now, and Recurring posts (`intervalInDays`)
- [ ] `[core]` Post tags (color-coded CRUD), Signatures (with `autoAdd`), Sets (reusable templates), and URL shortlinking preference
- [ ] `[core]` Durable publishing worker with anti-duplication guarantees (no blind retry after publish start, async `pending -> checkPostStatus -> finalizePost` polling, `markUnconfirmed`, hourly missing-post watchdog)
- [ ] `[core]` Post group splitting (`separate-posts`), merging, debug export, and manual `releaseId` linking

### Media Library & Creative Tools
- [ ] `[core]` Media library (paginated grid, search, delete, reusable picker modal)
- [ ] `[core]` Direct & S3/R2 multipart upload, upload-from-URL, alt text & video thumbnail timestamp metadata
- [ ] `[nice-to-have]` Async video transcoding/normalization pipeline (`processMediaWorkflow`)
- [ ] `[nice-to-have]` Built-in image design editor (Polotno or open-source equivalent)
- [ ] `[nice-to-have]` AI image generation, AI video generation (`images-slides`, `seedance`), and AI long-to-short video clipping (`clippingWorkflow`)
- [ ] `[nice-to-have]` Third-party creative/CRM integrations (HeyGen, ReelFarm, HubSpot)

### Analytics, Collaboration & Engagement
- [ ] `[core]` Channel analytics dashboard (date ranges, KPI cards, previous-period comparison, sparklines, dimension breakdowns, top posts)
- [ ] `[core]` Per-post analytics view
- [ ] `[core]` Public shareable post previews (`/p/[id]`) with text-anchored threaded review comments & resolve workflow
- [ ] `[core]` In-app notifications feed + batched digest emails with per-user success/failure/streak/info email preferences
- [ ] `[nice-to-have]` Posting streak tracker & reminder emails (`streakWorkflowV2`)
- [ ] `[nice-to-have]` Plugs: global engagement triggers (`@Plug` auto-repost/auto-plug) & post-level cross-account actions (`@PostPlug`)
- [ ] `[nice-to-have]` Comment-to-DM & auto-reply Automations (Instagram/Facebook webhook ingestion, keyword matching, opt-out `STOP`, rate-limited per-channel worker)

### Automation, Public API, MCP & AI
- [ ] `[core]` Outbound post-publish Webhooks (per-channel binding + test trigger)
- [ ] `[core]` RSS / Atom Auto-Post (hourly polling, slot scheduling, optional AI rewrite & image attach)
- [ ] `[core]` Public REST API v1 (`/public/v1/*`) with org API key auth & rotation
- [ ] `[nice-to-have]` OAuth 2.0 + PKCE + Dynamic Client Registration provider (`/oauth/*`, `/user/oauth-app`, `/user/approved-apps`)
- [ ] `[nice-to-have]` MCP server endpoint + embedded upload/clipping/posts/analytics widgets
- [ ] `[nice-to-have]` Conversational AI Agent workspace (`/agents`) & AI post generator

### UX, Design System & Platform
- [ ] `[core]` Dark/Light theme system matching Postiz palette (`#0e0e0e`/`#1a1919` dark, `#f0f2f4`/`#ffffff` light, `#612bd3` primary purple, `#d82d7e` AI accent) + Plus Jakarta Sans typography
- [ ] `[core]` 80px left icon rail + 80px top header bar + responsive mobile drawer layout
- [ ] `[nice-to-have]` Multi-language i18n + RTL layout support
- [ ] `[nice-to-have]` First-run onboarding modal & Chrome extension integration

### Cloud SaaS & Legacy Billing *(exclude from AGPL self-hosted core)*
- [ ] `[cloud-billing]` Stripe subscriptions, embedded checkout, proration, trials, invoices, customer portal, coupons, refunds
- [ ] `[cloud-billing]` RevenueCat mobile subscription webhooks & lifetime AppSumo code redemption
- [ ] `[cloud-billing]` Plan quota enforcement via CASL (`FREE`/`STANDARD`/`TEAM`/`PRO`/`ULTIMATE`) & AI credit ledger/grants
- [ ] `[cloud-billing]` Enterprise B2B provisioning endpoints (`/enterprise/*`)
- [ ] `[cloud-billing]` Marketing pixels (Plausible, Datafast, Dub, FB/X/LinkedIn/GTM), Chatbase support, affiliate link, review-ask banners
- [ ] `[cloud-billing]` Legacy Gitroom GitHub stars/trending & agency marketplace models (`GitHub`, `Orders`, `MessagesGroup`, `SocialMediaAgency`)
