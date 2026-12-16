export type Role = 'OWNER' | 'ADMIN' | 'EDITOR' | 'APPROVER' | 'CONTRIBUTOR' | 'VIEWER';

export type PostState =
  | 'DRAFT'
  | 'PENDING_APPROVAL'
  | 'CHANGES_REQUESTED'
  | 'QUEUE'
  | 'PUBLISHING'
  | 'PUBLISHED'
  | 'UNCONFIRMED'
  | 'ERROR';

export interface ApiFieldError {
  field: string;
  message: string;
}

export interface ApiErrorPayload {
  error: string;
  message: string;
  fields?: ApiFieldError[];
}

export interface AuthStatus {
  registration_enabled: boolean;
  has_users: boolean;
  source_repo: string;
  license: string;
}

export interface EmailPrefs {
  success: boolean;
  failure: boolean;
  streak: boolean;
  info: boolean;
}

export interface User {
  id: string;
  email: string;
  name?: string | null;
  avatar_url?: string | null;
  is_super_admin: boolean;
  timezone_name: string;
  email_prefs?: EmailPrefs | string;
  created_at?: string;
}

export interface Organization {
  id: string;
  name: string;
  slug?: string;
  description?: string | null;
  api_key_prefix?: string | null;
  shortlink_mode?: 'ASK' | 'YES' | 'NO';
  default_utm?: Record<string, string> | null;
  default_utm_json?: string | null;
  streak_since?: string | null;
  role?: Role;
  created_at?: string;
}

export interface MeResponse {
  user: User;
  org: Organization;
  role: Role;
  organizations: Organization[];
  unread_notifications: number;
  streak_days: number;
}

export interface TeamMember {
  id: string;
  user_id: string;
  email: string;
  name?: string | null;
  role: Role;
  customer_ids?: string[] | null;
  disabled: boolean;
  created_at?: string;
}

export interface TeamInvitation {
  id: string;
  email: string;
  role: Role;
  expires_at: string;
  created_at?: string;
}

export interface CustomFieldSpec {
  key: string;
  label: string;
  placeholder: string;
  secret: boolean;
  required: boolean;
  default_value?: string | null;
}

export interface ProviderCapabilities {
  identifier: string;
  display_name: string;
  tier: string;
  category: string;
  color: string;
  auth_kind:
    | 'o_auth2'
    | 'o_auth2_pkce'
    | 'o_auth2_dynamic_instance'
    | 'at_proto_app_password'
    | 'api_key'
    | 'basic_auth'
    | 'bot_pairing'
    | 'webhook_or_bot'
    | 'username_password_jwt'
    | string;
  editor: 'plain' | 'markdown' | 'html' | string;
  media_upload_mode: string;
  env_client_id_var?: string | null;
  env_client_secret_var?: string | null;
  required_scopes: string[];
  custom_fields: CustomFieldSpec[];
  requires_two_step_target: boolean;
  supports_multi_target_add: boolean;
  supports_token_refresh: boolean;
  requires_proactive_cron_refresh: boolean;
  supports_idempotency_key: boolean;
  supports_text_only: boolean;
  supports_images: boolean;
  max_images: number;
  supports_video: boolean;
  max_videos: number;
  supports_mixed_media: boolean;
  supports_carousel: boolean;
  supports_stories: boolean;
  supports_threads_or_comments: boolean;
  supports_media_in_comments: boolean;
  supports_alt_text: boolean;
  supports_ai_disclosure: boolean;
  max_chars_text: number;
  max_chars_with_media: number;
  count_chars_as_graphemes: boolean;
  supports_account_analytics: boolean;
  account_analytics_days: number[];
  supports_post_analytics: boolean;
  deprecated: boolean;
  caveats: string[];
  configured?: boolean;
  callback_url?: string;
}

export interface ProviderConfigEntry {
  provider_id: string;
  client_id?: string | null;
  has_secret: boolean;
  enabled: boolean;
  source: 'db' | 'env' | 'none' | string;
  extra_config?: Record<string, string> | null;
}

export interface Customer {
  id: string;
  name: string;
  color?: string | null;
  notes?: string | null;
  created_at?: string;
}

export interface PostingTimeSlot {
  time: number; // minutes from midnight (0..1439)
}

export interface Integration {
  id: string;
  organization_id?: string;
  customer_id?: string | null;
  provider_id: string;
  internal_id?: string;
  name: string;
  custom_name?: string | null;
  profile_handle?: string | null;
  picture_url?: string | null;
  token_expires_at?: string | null;
  scopes?: string[];
  posting_times?: PostingTimeSlot[];
  additional_settings?: Record<string, unknown> | null;
  custom_instance_url?: string | null;
  in_between_steps?: boolean;
  disabled: boolean;
  refresh_needed: boolean;
  last_health_check_at?: string | null;
  last_error?: string | null;
  created_at?: string;
}

export interface TargetOption {
  id: string;
  name: string;
  username?: string | null;
  picture_url?: string | null;
  metadata?: Record<string, unknown>;
}

export interface Tag {
  id: string;
  name: string;
  color: string;
  created_at?: string;
}

export interface MediaFolder {
  id: string;
  name: string;
  parent_id?: string | null;
  created_at?: string;
}

export interface MediaAsset {
  id: string;
  folder_id?: string | null;
  storage_key: string;
  url?: string;
  original_name: string;
  mime_type: string;
  media_type: 'image' | 'video' | 'document' | string;
  file_size: number;
  width?: number | null;
  height?: number | null;
  duration_ms?: number | null;
  alt_text?: string | null;
  thumbnail_url?: string | null;
  tags?: string[];
  status?: 'ready' | 'processing' | 'error' | string;
  created_at: string;
}

export interface PostExecutionAttempt {
  id: string;
  post_id: string;
  attempt_no: number;
  started_at: string;
  finished_at?: string | null;
  outcome:
    | 'success'
    | 'pending'
    | 'retryable_error'
    | 'rate_limited'
    | 'auth_error'
    | 'fatal_error'
    | 'unconfirmed'
    | string;
  http_status?: number | null;
  error_code?: string | null;
  provider_message?: string | null;
  remediation_hint?: string | null;
  request_id?: string | null;
}

export interface PostComment {
  id: string;
  post_id: string;
  user_id?: string | null;
  display_name?: string | null;
  author_name?: string | null;
  parent_id?: string | null;
  content: string;
  anchor_start?: number | null;
  anchor_end?: number | null;
  anchor_quote?: string | null;
  resolved_at?: string | null;
  created_at: string;
}

export interface PostItem {
  id: string;
  organization_id?: string;
  integration_id: string;
  provider_id?: string;
  integration_name?: string;
  integration_handle?: string | null;
  integration_picture?: string | null;
  group_id: string;
  batch_id?: string | null;
  parent_post_id?: string | null;
  thread_order?: number;
  delay_minutes?: number;
  state: PostState;
  content: string;
  title?: string | null;
  media_ids?: string[];
  media?: MediaAsset[];
  settings?: Record<string, unknown>;
  publish_at: string;
  timezone_name: string;
  published_at?: string | null;
  release_id?: string | null;
  release_url?: string | null;
  attempt_count?: number;
  last_error_code?: string | null;
  last_error_message?: string | null;
  remediation_hint?: string | null;
  recurrence_rule?: string | null;
  recurrence_end_at?: string | null;
  recurrence_max_count?: number | null;
  evergreen_queue_id?: string | null;
  creation_method?: string;
  tags?: Tag[];
  tag_ids?: string[];
  thumb_url?: string | null;
  approved_by?: string | null;
  approved_at?: string | null;
  created_at?: string;
}

export interface PostDetailResponse {
  post: PostItem;
  children: PostItem[];
  tags: Tag[];
  attempts: PostExecutionAttempt[];
  comments: PostComment[];
}

export interface CreatePostChannelPayload {
  integration_id: string;
  content: string;
  title?: string;
  media_ids?: string[];
  settings?: Record<string, unknown>;
  comments?: Array<{
    content: string;
    delay_minutes?: number;
    media_ids?: string[];
  }>;
}

export interface CreatePostPayload {
  mode: 'draft' | 'schedule' | 'now' | 'approval';
  publish_at: string;
  timezone_name: string;
  short_link?: boolean;
  recurrence_rule?: string | null;
  recurrence_end_at?: string | null;
  recurrence_max_count?: number | null;
  evergreen_queue_id?: string | null;
  tag_ids?: string[];
  posts: CreatePostChannelPayload[];
}

export interface ValidationResponse {
  valid: boolean;
  errors: Array<{
    integration_id: string;
    issues: Array<{ field: string; message: string }>;
  }>;
}

export interface CsvPreviewRow {
  row_no: number;
  valid: boolean;
  publish_at?: string;
  content?: string;
  title?: string;
  integration_ids?: string[];
  errors: string[];
}

export interface CsvPreviewResponse {
  total_rows: number;
  valid_rows: number;
  invalid_rows: number;
  rows: CsvPreviewRow[];
}

export interface ReviewLink {
  id: string;
  scope_type: 'post' | 'group' | 'calendar';
  target_id: string;
  allow_approval: boolean;
  allow_comments: boolean;
  expires_at?: string | null;
  revoked_at?: string | null;
  created_at: string;
}

export interface PublicReviewPayload {
  scope_type: 'post' | 'group' | 'calendar';
  allow_approval: boolean;
  allow_comments: boolean;
  posts: PostItem[];
  comments: PostComment[];
}

export interface Signature {
  id: string;
  name: string;
  content: string;
  auto_add: boolean;
  channel_ids?: string[] | null;
  created_at?: string;
}

export interface ContentSet {
  id: string;
  name: string;
  category: 'template' | 'hashtags' | 'snippet' | 'channel_set';
  content: Record<string, unknown> | string;
  created_at?: string;
}

export interface EvergreenQueue {
  id: string;
  name: string;
  color?: string | null;
  schedule_slots: Array<{ day?: number; time: number } | { time: number }>;
  timezone_name: string;
  paused: boolean;
  shuffle: boolean;
  created_at?: string;
}

export interface ShortLink {
  id: string;
  code: string;
  target_url: string;
  post_id?: string | null;
  clicks: number;
  short_url?: string;
  created_at: string;
}

export interface AnalyticsOverview {
  summary: {
    impressions: number;
    reach: number;
    engagements: number;
    followers: number;
    clicks?: number;
    likes?: number;
    comments?: number;
    shares?: number;
    posts_published?: number;
  };
  series: Array<{
    date: string;
    impressions: number;
    reach: number;
    engagements: number;
    followers: number;
    clicks?: number;
  }>;
  by_platform: Array<{
    provider_id: string;
    impressions: number;
    reach: number;
    engagements: number;
    followers?: number;
    posts?: number;
  }>;
  top_posts: Array<{
    post_id: string;
    content: string;
    provider_id: string;
    published_at?: string;
    impressions: number;
    engagements: number;
    clicks?: number;
    release_url?: string | null;
  }>;
  heatmap: Array<{
    day: number; // 0..6
    hour: number; // 0..23
    score: number;
  }>;
}

export interface WebhookConfig {
  id: string;
  name: string;
  url: string;
  has_secret?: boolean;
  events: string[];
  integration_ids?: string[] | null;
  active: boolean;
  created_at?: string;
}

export interface WebhookDelivery {
  id: string;
  webhook_id: string;
  event_type: string;
  status_code?: number | null;
  response_snippet?: string | null;
  success: boolean;
  attempt_no: number;
  delivered_at: string;
}

export interface AutoPostFeed {
  id: string;
  title: string;
  feed_url: string;
  template?: string | null;
  include_keywords: string[];
  exclude_keywords: string[];
  max_per_day: number;
  posted_today_count?: number;
  target_state: 'QUEUE' | 'DRAFT' | 'PENDING_APPROVAL';
  on_slot: boolean;
  add_picture: boolean;
  ai_rewrite: boolean;
  integration_ids: string[];
  active: boolean;
  last_checked_at?: string | null;
  last_error?: string | null;
  created_at?: string;
}

export interface AutomationRule {
  id: string;
  name: string;
  platform: string;
  trigger: {
    match?: 'any' | 'all' | 'exact';
    keywords: string[];
    exclude: string[];
  };
  reply: string[];
  dm: string[];
  channel_ids: string[];
  active: boolean;
  created_at?: string;
}

export interface AutomationRun {
  id: string;
  automation_id: string;
  integration_id: string;
  sender_id: string;
  status: 'QUEUED' | 'SENT' | 'SKIPPED' | 'FAILED';
  reason?: string | null;
  created_at: string;
}

export interface PlugConfig {
  id: string;
  integration_id: string;
  plug_type: string;
  config: Record<string, unknown>;
  active: boolean;
  created_at?: string;
}

export interface AiConversation {
  id: string;
  title: string;
  created_at: string;
  updated_at?: string;
}

export interface AiMessage {
  id: string;
  role: 'user' | 'assistant' | 'system';
  content: string;
  created_at: string;
}

export interface NotificationItem {
  id: string;
  level: 'info' | 'success' | 'warning' | 'error';
  title: string;
  content: string;
  link?: string | null;
  read_at?: string | null;
  created_at: string;
}

export interface AnnouncementItem {
  id: string;
  title: string;
  description: string;
  color: 'INFO' | 'WARNING' | 'ERROR';
  active?: boolean;
  created_at: string;
}

export interface AdminOverview {
  stats: Record<string, number | string>;
  recent_attempts: PostExecutionAttempt[];
  recent_jobs: Array<{
    id: string;
    job_type: string;
    status: string;
    attempts: number;
    run_at: string;
    last_error?: string | null;
  }>;
  recent_audit_logs: Array<{
    id: string;
    action: string;
    target_type: string;
    target_id?: string | null;
    actor_user_id?: string | null;
    created_at: string;
  }>;
}
