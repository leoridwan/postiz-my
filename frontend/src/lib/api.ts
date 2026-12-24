import type {
  AdminOverview,
  AiConversation,
  AiMessage,
  AnalyticsOverview,
  AnnouncementItem,
  ApiErrorPayload,
  AuthStatus,
  AutomationRule,
  AutomationRun,
  AutoPostFeed,
  ContentSet,
  CreatePostPayload,
  CsvPreviewResponse,
  Customer,
  EvergreenQueue,
  Integration,
  MediaAsset,
  MediaFolder,
  MeResponse,
  NotificationItem,
  Organization,
  PlugConfig,
  PostComment,
  PostDetailResponse,
  PostExecutionAttempt,
  PostItem,
  ProviderCapabilities,
  ProviderConfigEntry,
  PublicReviewPayload,
  ReviewLink,
  Role,
  ShortLink,
  Signature,
  Tag,
  TargetOption,
  TeamInvitation,
  TeamMember,
  User,
  ValidationResponse,
  WebhookConfig,
  WebhookDelivery,
} from '../types/api';

const LEGACY_TOKEN_STORAGE_KEY = 'postiz-my-token';
const ORG_STORAGE_KEY = 'postiz-my-org-id';

export class ApiError extends Error {
  status: number;
  code: string;
  fields?: Array<{ field: string; message: string }>;

  constructor(status: number, payload: ApiErrorPayload) {
    super(payload.message || `Request failed (${status})`);
    this.name = 'ApiError';
    this.status = status;
    this.code = payload.error || 'HTTP_ERROR';
    this.fields = payload.fields;
  }
}

// M-6: Session auth uses the HttpOnly `postiz_session` cookie via `credentials: 'include'`.
// Never persist session JWTs in localStorage; proactively clear any legacy entry.
export function getStoredToken(): string | null {
  try {
    localStorage.removeItem(LEGACY_TOKEN_STORAGE_KEY);
  } catch {
    // ignore storage errors
  }
  return null;
}

export function setStoredToken(_token: string | null): void {
  try {
    localStorage.removeItem(LEGACY_TOKEN_STORAGE_KEY);
  } catch {
    // ignore storage errors
  }
}

export function getActiveOrgId(): string | null {
  try {
    return localStorage.getItem(ORG_STORAGE_KEY);
  } catch {
    return null;
  }
}

export function setActiveOrgId(orgId: string | null): void {
  try {
    if (orgId) localStorage.setItem(ORG_STORAGE_KEY, orgId);
    else localStorage.removeItem(ORG_STORAGE_KEY);
  } catch {
    // ignore storage errors
  }
}

interface RequestOptions extends RequestInit {
  skipAuth?: boolean;
  query?: Record<string, string | number | boolean | undefined | null>;
}

function buildUrl(path: string, query?: RequestOptions['query']): string {
  if (!query) return path;
  const params = new URLSearchParams();
  for (const [k, v] of Object.entries(query)) {
    if (v !== undefined && v !== null && v !== '') {
      params.set(k, String(v));
    }
  }
  const qs = params.toString();
  return qs ? `${path}?${qs}` : path;
}

async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const { skipAuth, query, headers: customHeaders, body, ...rest } = options;
  const headers = new Headers(customHeaders);

  if (!(body instanceof FormData) && body !== undefined && !headers.has('Content-Type')) {
    headers.set('Content-Type', 'application/json');
  }

  if (!skipAuth) {
    const orgId = getActiveOrgId();
    if (orgId && !headers.has('X-Org-Id')) {
      headers.set('X-Org-Id', orgId);
    }
  }

  const res = await fetch(buildUrl(path, query), {
    credentials: 'include',
    ...rest,
    headers,
    body,
  });

  if (res.status === 204) {
    return undefined as T;
  }

  const text = await res.text();
  let parsed: unknown = null;
  if (text) {
    try {
      parsed = JSON.parse(text);
    } catch {
      parsed = { error: 'NON_JSON', message: text };
    }
  }

  if (!res.ok) {
    const errObj =
      parsed && typeof parsed === 'object'
        ? (parsed as ApiErrorPayload)
        : { error: 'HTTP_ERROR', message: res.statusText || `HTTP ${res.status}` };
    throw new ApiError(res.status, {
      error: errObj.error || `HTTP_${res.status}`,
      message: errObj.message || `Request failed with status ${res.status}`,
      fields: errObj.fields,
    });
  }

  return parsed as T;
}

export async function downloadFile(path: string, filename: string, query?: RequestOptions['query']): Promise<void> {
  const headers = new Headers();
  const orgId = getActiveOrgId();
  if (orgId) headers.set('X-Org-Id', orgId);

  const res = await fetch(buildUrl(path, query), { credentials: 'include', headers });
  if (!res.ok) {
    throw new Error(`Export failed (${res.status})`);
  }
  const blob = await res.blob();
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

export const api = {
  // Health
  healthz: () => request<{ status: string; version: string; license: string; source_repo: string }>('/healthz', { skipAuth: true }),

  // 1. Auth
  authStatus: () => request<AuthStatus>('/api/v1/auth/status', { skipAuth: true }),
  register: (payload: { email: string; password: string; name: string; org_name?: string; timezone_name?: string }) =>
    request<{ user: User; org: Organization; organizations: Organization[]; token: string }>('/api/v1/auth/register', {
      method: 'POST',
      body: JSON.stringify(payload),
      skipAuth: true,
    }),
  login: (payload: { email: string; password: string }) =>
    request<{ user: User; org: Organization; organizations: Organization[]; token: string }>('/api/v1/auth/login', {
      method: 'POST',
      body: JSON.stringify(payload),
      skipAuth: true,
    }),
  logout: () => request<{ ok: boolean }>('/api/v1/auth/logout', { method: 'POST' }),
  forgotPassword: (email: string) =>
    request<{ ok: boolean; reset_token_dev?: string }>('/api/v1/auth/forgot', {
      method: 'POST',
      body: JSON.stringify({ email }),
      skipAuth: true,
    }),
  resetPassword: (token: string, new_password: string) =>
    request<{ ok: boolean }>('/api/v1/auth/reset', {
      method: 'POST',
      body: JSON.stringify({ token, new_password }),
      skipAuth: true,
    }),

  // 2. User & Organizations
  me: () => request<MeResponse>('/api/v1/user/me'),
  updateProfile: (payload: { name?: string; timezone_name?: string; email_prefs?: Record<string, boolean> }) =>
    request<{ user: User }>('/api/v1/user/profile', { method: 'PUT', body: JSON.stringify(payload) }),
  updatePassword: (current_password: string, new_password: string) =>
    request<{ ok: boolean }>('/api/v1/user/password', {
      method: 'PUT',
      body: JSON.stringify({ current_password, new_password }),
    }),
  createOrg: (payload: { name: string; description?: string }) =>
    request<{ org: Organization }>('/api/v1/orgs', { method: 'POST', body: JSON.stringify(payload) }),
  updateOrg: (payload: { name?: string; description?: string; shortlink_mode?: 'ASK' | 'YES' | 'NO'; default_utm?: Record<string, string> }) =>
    request<{ org: Organization }>('/api/v1/orgs/current', { method: 'PUT', body: JSON.stringify(payload) }),
  rotateApiKey: () =>
    request<{ api_key: string; prefix: string }>('/api/v1/orgs/api-key/rotate', { method: 'POST' }),
  getTeam: () => request<{ members: TeamMember[]; invitations: TeamInvitation[] }>('/api/v1/orgs/team'),
  inviteMember: (payload: { email: string; role: Role; customer_ids?: string[] | null }) =>
    request<{ invitation: TeamInvitation; invite_token: string }>('/api/v1/orgs/team/invite', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  acceptInvite: (token: string) =>
    request<{ org: Organization }>('/api/v1/orgs/team/accept', { method: 'POST', body: JSON.stringify({ token }) }),
  updateTeamMember: (memberId: string, payload: { role?: Role; customer_ids?: string[] | null; disabled?: boolean }) =>
    request<{ member: TeamMember }>(`/api/v1/orgs/team/${encodeURIComponent(memberId)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  removeTeamMember: (memberId: string) =>
    request<{ ok: boolean }>(`/api/v1/orgs/team/${encodeURIComponent(memberId)}`, { method: 'DELETE' }),

  // 3. Providers, Setup Wizard, Customers & Channels
  listProviders: () => request<{ providers: ProviderCapabilities[] }>('/api/v1/providers'),
  listProviderConfigs: () => request<{ configs: ProviderConfigEntry[] }>('/api/v1/providers/configs'),
  saveProviderConfig: (
    providerId: string,
    payload: { client_id?: string; client_secret?: string; extra_config?: Record<string, string>; enabled?: boolean }
  ) =>
    request<{ ok: boolean }>(`/api/v1/providers/configs/${encodeURIComponent(providerId)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  testProviderConfig: (providerId: string) =>
    request<{ ok: boolean; message: string; details?: unknown }>(
      `/api/v1/providers/configs/${encodeURIComponent(providerId)}/test`,
      { method: 'POST' }
    ),

  listCustomers: () => request<{ customers: Customer[] }>('/api/v1/customers'),
  createCustomer: (payload: { name: string; color?: string; notes?: string }) =>
    request<{ customer: Customer }>('/api/v1/customers', { method: 'POST', body: JSON.stringify(payload) }),
  updateCustomer: (id: string, payload: { name?: string; color?: string; notes?: string }) =>
    request<{ customer: Customer }>(`/api/v1/customers/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteCustomer: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/customers/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  listIntegrations: () => request<{ integrations: Integration[] }>('/api/v1/integrations'),
  getAuthUrl: (providerId: string, instanceUrl?: string) =>
    request<{ url: string; state: string }>(`/api/v1/integrations/auth-url/${encodeURIComponent(providerId)}`, {
      query: { instance_url: instanceUrl },
    }),
  connectIntegration: (
    providerId: string,
    payload: { code?: string; state?: string; custom_fields?: Record<string, string>; instance_url?: string }
  ) =>
    request<{ integration: Integration; requires_target_selection: boolean; targets?: TargetOption[] }>(
      `/api/v1/integrations/connect/${encodeURIComponent(providerId)}`,
      { method: 'POST', body: JSON.stringify(payload) }
    ),
  selectIntegrationTarget: (
    integrationId: string,
    payload: { target_id?: string; target_ids?: string[]; name?: string; username?: string; picture_url?: string; metadata?: Record<string, unknown> }
  ) =>
    request<{ integration: Integration; integrations?: Integration[] }>(`/api/v1/integrations/${encodeURIComponent(integrationId)}/select-target`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  facebookSystemUserToken: (token: string) =>
    request<{ ok: boolean; message: string; integrations: Integration[] }>('/api/v1/integrations/facebook/system-user-token', {
      method: 'POST',
      body: JSON.stringify({ token }),
    }),
  demoConnectIntegration: (payload: { provider_id: string; name?: string; handle?: string }) =>
    request<{ integration: Integration }>('/api/v1/integrations/demo-connect', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  updateIntegration: (
    id: string,
    payload: {
      custom_name?: string | null;
      customer_id?: string | null;
      disabled?: boolean;
      posting_times?: Array<{ time: number }>;
      additional_settings?: Record<string, unknown>;
    }
  ) =>
    request<{ integration: Integration }>(`/api/v1/integrations/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  refreshIntegration: (id: string) =>
    request<{ integration: Integration }>(`/api/v1/integrations/${encodeURIComponent(id)}/refresh`, { method: 'POST' }),
  deleteIntegration: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/integrations/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  // 4. Posts, Calendar, Approvals, Bulk CSV & Comments
  listPosts: (query?: {
    start?: string;
    end?: string;
    state?: string;
    integration_id?: string;
    customer_id?: string;
    tag_id?: string;
    search?: string;
    limit?: number;
    offset?: number;
  }) => request<{ posts: PostItem[] }>('/api/v1/posts', { query }),
  calendarPosts: (query: {
    start: string;
    end: string;
    customer_id?: string;
    integration_id?: string;
    tag_id?: string;
  }) => request<{ posts: PostItem[] }>('/api/v1/posts/calendar', { query }),
  findSlot: (integrationId?: string) =>
    request<{ next_slot_at: string }>('/api/v1/posts/find-slot', { query: { integration_id: integrationId } }),
  getPost: (id: string) => request<PostDetailResponse>(`/api/v1/posts/${encodeURIComponent(id)}`),
  createPosts: (payload: CreatePostPayload) =>
    request<{ group_id: string; posts: PostItem[] }>('/api/v1/posts', { method: 'POST', body: JSON.stringify(payload) }),
  validatePosts: (payload: CreatePostPayload) =>
    request<ValidationResponse>('/api/v1/posts/validate', { method: 'POST', body: JSON.stringify(payload) }),
  updatePost: (
    id: string,
    payload: {
      content?: string;
      title?: string | null;
      media_ids?: string[];
      settings?: Record<string, unknown>;
      publish_at?: string;
      timezone_name?: string;
      state?: string;
      tag_ids?: string[];
      recurrence_rule?: string | null;
    }
  ) => request<{ post: PostItem }>(`/api/v1/posts/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  reschedulePost: (id: string, payload: { publish_at: string; timezone_name?: string; apply_to_group?: boolean }) =>
    request<{ ok: boolean }>(`/api/v1/posts/${encodeURIComponent(id)}/reschedule`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  publishPostNow: (id: string) =>
    request<{ post: PostItem; outcome?: unknown }>(`/api/v1/posts/${encodeURIComponent(id)}/publish-now`, { method: 'POST' }),
  retryPost: (id: string) =>
    request<{ post: PostItem }>(`/api/v1/posts/${encodeURIComponent(id)}/retry`, { method: 'POST' }),
  duplicatePost: (id: string) =>
    request<{ post: PostItem }>(`/api/v1/posts/${encodeURIComponent(id)}/duplicate`, { method: 'POST' }),
  approvePost: (id: string, comment?: string) =>
    request<{ post: PostItem }>(`/api/v1/posts/${encodeURIComponent(id)}/approve`, {
      method: 'POST',
      body: JSON.stringify({ comment }),
    }),
  requestChangesPost: (id: string, comment: string) =>
    request<{ post: PostItem }>(`/api/v1/posts/${encodeURIComponent(id)}/request-changes`, {
      method: 'POST',
      body: JSON.stringify({ comment }),
    }),
  deletePost: (id: string, group = false) =>
    request<{ ok: boolean }>(`/api/v1/posts/${encodeURIComponent(id)}`, {
      method: 'DELETE',
      query: { group },
    }),
  previewBulkCsv: (payload: { csv_text: string; timezone_name: string; default_integration_ids?: string[] }) =>
    request<CsvPreviewResponse>('/api/v1/posts/bulk-csv/preview', { method: 'POST', body: JSON.stringify(payload) }),
  importBulkCsv: (payload: {
    csv_text: string;
    timezone_name: string;
    default_integration_ids?: string[];
    target_state?: 'QUEUE' | 'DRAFT' | 'PENDING_APPROVAL';
  }) =>
    request<{
      batch_id: string;
      created_count: number;
      skipped_count: number;
      errors: Array<{ row: number; errors: string[] } | string>;
    }>(
      '/api/v1/posts/bulk-csv/import',
      { method: 'POST', body: JSON.stringify(payload) }
    ),
  exportPosts: (format: 'csv' | 'json', start?: string, end?: string) =>
    downloadFile('/api/v1/posts/export', `postiz-posts.${format}`, { format, start, end }),
  getPostAttempts: (id: string) =>
    request<{ attempts: PostExecutionAttempt[] }>(`/api/v1/posts/${encodeURIComponent(id)}/attempts`),
  getPostComments: (id: string) =>
    request<{ comments: PostComment[] }>(`/api/v1/posts/${encodeURIComponent(id)}/comments`),
  addPostComment: (
    id: string,
    payload: { content: string; parent_id?: string; anchor_start?: number; anchor_end?: number; anchor_quote?: string }
  ) =>
    request<{ comment: PostComment }>(`/api/v1/posts/${encodeURIComponent(id)}/comments`, {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  resolvePostComment: (commentId: string, resolved: boolean) =>
    request<{ comment: PostComment }>(`/api/v1/posts/comments/${encodeURIComponent(commentId)}/resolve`, {
      method: 'PUT',
      body: JSON.stringify({ resolved }),
    }),

  // 5. External Client Review Links
  listReviewLinks: () => request<{ links: ReviewLink[] }>('/api/v1/review-links'),
  createReviewLink: (payload: {
    scope_type: 'post' | 'group' | 'calendar';
    target_id: string;
    allow_approval?: boolean;
    allow_comments?: boolean;
    expires_in_days?: number;
  }) =>
    request<{ link: ReviewLink; token: string; url: string }>('/api/v1/review-links', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  deleteReviewLink: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/review-links/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  getPublicReview: (token: string) =>
    request<PublicReviewPayload>(`/api/v1/public/review/${encodeURIComponent(token)}`, { skipAuth: true }),
  postPublicReviewComment: (
    token: string,
    payload: {
      post_id: string;
      display_name: string;
      content: string;
      parent_id?: string;
      anchor_start?: number;
      anchor_end?: number;
      anchor_quote?: string;
    }
  ) =>
    request<{ comment: PostComment }>(`/api/v1/public/review/${encodeURIComponent(token)}/comment`, {
      method: 'POST',
      body: JSON.stringify(payload),
      skipAuth: true,
    }),
  postPublicReviewDecision: (
    token: string,
    payload: { post_id: string; decision: 'approve' | 'request_changes'; display_name: string; note?: string }
  ) =>
    request<{ post: PostItem }>(`/api/v1/public/review/${encodeURIComponent(token)}/decision`, {
      method: 'POST',
      body: JSON.stringify(payload),
      skipAuth: true,
    }),

  // 6. Media Library
  listMedia: (query?: { folder_id?: string; search?: string; media_type?: string; tag?: string; page?: number; limit?: number }) =>
    request<{ items: MediaAsset[]; total: number; folders: MediaFolder[] }>('/api/v1/media', { query }),
  uploadMediaBase64: (payload: {
    filename: string;
    mime_type: string;
    data_base64: string;
    folder_id?: string | null;
    alt_text?: string;
    tags?: string[];
  }) => request<{ media: MediaAsset }>('/api/v1/media/upload', { method: 'POST', body: JSON.stringify(payload) }),
  importMediaFromUrl: (payload: { url: string; folder_id?: string | null; alt_text?: string; tags?: string[] }) =>
    request<{ media: MediaAsset }>('/api/v1/media/from-url', { method: 'POST', body: JSON.stringify(payload) }),
  updateMedia: (id: string, payload: { alt_text?: string; folder_id?: string | null; tags?: string[]; original_name?: string }) =>
    request<{ media: MediaAsset }>(`/api/v1/media/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  deleteMedia: (id: string) => request<{ ok: boolean }>(`/api/v1/media/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  bulkDeleteMedia: (ids: string[]) =>
    request<{ deleted_count: number }>('/api/v1/media/bulk-delete', { method: 'POST', body: JSON.stringify({ ids }) }),
  bulkMoveMedia: (ids: string[], folder_id: string | null) =>
    request<{ moved_count: number }>('/api/v1/media/bulk-move', { method: 'POST', body: JSON.stringify({ ids, folder_id }) }),
  listMediaFolders: () => request<{ folders: MediaFolder[] }>('/api/v1/media/folders'),
  createMediaFolder: (payload: { name: string; parent_id?: string | null }) =>
    request<{ folder: MediaFolder }>('/api/v1/media/folders', { method: 'POST', body: JSON.stringify(payload) }),
  deleteMediaFolder: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/media/folders/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  // 7. Tags, Signatures, Sets, Evergreen, Short Links
  listTags: () => request<{ tags: Tag[] }>('/api/v1/tags'),
  createTag: (payload: { name: string; color: string }) =>
    request<{ tag: Tag }>('/api/v1/tags', { method: 'POST', body: JSON.stringify(payload) }),
  updateTag: (id: string, payload: { name?: string; color?: string }) =>
    request<{ tag: Tag }>(`/api/v1/tags/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  deleteTag: (id: string) => request<{ ok: boolean }>(`/api/v1/tags/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  listSignatures: () => request<{ signatures: Signature[] }>('/api/v1/signatures'),
  createSignature: (payload: { name: string; content: string; auto_add?: boolean; channel_ids?: string[] | null }) =>
    request<{ signature: Signature }>('/api/v1/signatures', { method: 'POST', body: JSON.stringify(payload) }),
  updateSignature: (id: string, payload: { name?: string; content?: string; auto_add?: boolean; channel_ids?: string[] | null }) =>
    request<{ signature: Signature }>(`/api/v1/signatures/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteSignature: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/signatures/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  listSets: (category?: string) => request<{ sets: ContentSet[] }>('/api/v1/sets', { query: { category } }),
  createSet: (payload: { name: string; category: ContentSet['category']; content: Record<string, unknown> }) =>
    request<{ set: ContentSet }>('/api/v1/sets', { method: 'POST', body: JSON.stringify(payload) }),
  updateSet: (id: string, payload: { name?: string; category?: ContentSet['category']; content?: Record<string, unknown> }) =>
    request<{ set: ContentSet }>(`/api/v1/sets/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  deleteSet: (id: string) => request<{ ok: boolean }>(`/api/v1/sets/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  listEvergreen: () => request<{ queues: EvergreenQueue[] }>('/api/v1/evergreen'),
  createEvergreen: (payload: {
    name: string;
    color?: string;
    schedule_slots: Array<{ day?: number; time: number }>;
    timezone_name?: string;
    shuffle?: boolean;
  }) => request<{ queue: EvergreenQueue }>('/api/v1/evergreen', { method: 'POST', body: JSON.stringify(payload) }),
  updateEvergreen: (
    id: string,
    payload: {
      name?: string;
      color?: string;
      schedule_slots?: Array<{ day?: number; time: number }>;
      timezone_name?: string;
      paused?: boolean;
      shuffle?: boolean;
    }
  ) =>
    request<{ queue: EvergreenQueue }>(`/api/v1/evergreen/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteEvergreen: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/evergreen/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  listShortLinks: () => request<{ links: ShortLink[] }>('/api/v1/short-links'),
  createShortLink: (payload: { target_url: string; post_id?: string; custom_code?: string }) =>
    request<{ link: ShortLink }>('/api/v1/short-links', { method: 'POST', body: JSON.stringify(payload) }),
  deleteShortLink: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/short-links/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  // 8. Analytics
  getAnalyticsOverview: (days = 30, integrationId?: string) =>
    request<AnalyticsOverview>('/api/v1/analytics/overview', {
      query: { days, integration_id: integrationId },
    }),
  syncAnalytics: (integrationId: string) =>
    request<{ synced_snapshots: number }>(`/api/v1/analytics/sync/${encodeURIComponent(integrationId)}`, {
      method: 'POST',
    }),
  exportAnalyticsCsv: (days = 30) =>
    downloadFile('/api/v1/analytics/export', `postiz-analytics-${days}d.csv`, { days, format: 'csv' }),

  // 9. Webhooks, AutoPosts, Automations, Plugs
  listWebhooks: () => request<{ webhooks: WebhookConfig[] }>('/api/v1/webhooks'),
  createWebhook: (payload: {
    name: string;
    url: string;
    secret?: string;
    events: string[];
    integration_ids?: string[] | null;
    active?: boolean;
  }) => request<{ webhook: WebhookConfig }>('/api/v1/webhooks', { method: 'POST', body: JSON.stringify(payload) }),
  updateWebhook: (
    id: string,
    payload: {
      name?: string;
      url?: string;
      secret?: string;
      events?: string[];
      integration_ids?: string[] | null;
      active?: boolean;
    }
  ) => request<{ webhook: WebhookConfig }>(`/api/v1/webhooks/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  deleteWebhook: (id: string) => request<{ ok: boolean }>(`/api/v1/webhooks/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  testWebhook: (id: string) =>
    request<{ delivery: WebhookDelivery }>(`/api/v1/webhooks/${encodeURIComponent(id)}/test`, { method: 'POST' }),
  listWebhookDeliveries: (id: string) =>
    request<{ deliveries: WebhookDelivery[] }>(`/api/v1/webhooks/${encodeURIComponent(id)}/deliveries`),

  listAutoPosts: () => request<{ autoposts: AutoPostFeed[] }>('/api/v1/autoposts'),
  createAutoPost: (payload: Partial<AutoPostFeed> & { title: string; feed_url: string }) =>
    request<{ autopost: AutoPostFeed }>('/api/v1/autoposts', { method: 'POST', body: JSON.stringify(payload) }),
  updateAutoPost: (id: string, payload: Partial<AutoPostFeed>) =>
    request<{ autopost: AutoPostFeed }>(`/api/v1/autoposts/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteAutoPost: (id: string) => request<{ ok: boolean }>(`/api/v1/autoposts/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  testAutoPostFeed: (feed_url: string) =>
    request<{ title?: string; items: Array<{ title: string; link: string; guid?: string; published?: string; summary?: string }> }>(
      '/api/v1/autoposts/test',
      { method: 'POST', body: JSON.stringify({ feed_url }) }
    ),
  runAutoPostNow: (id: string) =>
    request<{ created_posts: number; message?: string }>(`/api/v1/autoposts/${encodeURIComponent(id)}/run`, {
      method: 'POST',
    }),

  listAutomations: () => request<{ automations: AutomationRule[] }>('/api/v1/automations'),
  createAutomation: (payload: Partial<AutomationRule> & { name: string; platform: string }) =>
    request<{ automation: AutomationRule }>('/api/v1/automations', { method: 'POST', body: JSON.stringify(payload) }),
  updateAutomation: (id: string, payload: Partial<AutomationRule>) =>
    request<{ automation: AutomationRule }>(`/api/v1/automations/${encodeURIComponent(id)}`, {
      method: 'PUT',
      body: JSON.stringify(payload),
    }),
  deleteAutomation: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/automations/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  listAutomationRuns: (id: string) =>
    request<{ runs: AutomationRun[] }>(`/api/v1/automations/${encodeURIComponent(id)}/runs`),

  listPlugs: () => request<{ plugs: PlugConfig[] }>('/api/v1/plugs'),
  createPlug: (payload: { integration_id: string; plug_type: string; config: Record<string, unknown>; active?: boolean }) =>
    request<{ plug: PlugConfig }>('/api/v1/plugs', { method: 'POST', body: JSON.stringify(payload) }),
  updatePlug: (id: string, payload: { config?: Record<string, unknown>; active?: boolean }) =>
    request<{ plug: PlugConfig }>(`/api/v1/plugs/${encodeURIComponent(id)}`, { method: 'PUT', body: JSON.stringify(payload) }),
  deletePlug: (id: string) => request<{ ok: boolean }>(`/api/v1/plugs/${encodeURIComponent(id)}`, { method: 'DELETE' }),

  // 10. AI
  aiGenerate: (payload: {
    prompt: string;
    platform?: string;
    tone?: string;
    action: 'generate' | 'rewrite' | 'hashtags' | 'thread' | 'shorten' | 'alt_text';
    count?: number;
  }) =>
    request<{ variants: string[]; model: string; provider: string }>('/api/v1/ai/generate', {
      method: 'POST',
      body: JSON.stringify(payload),
    }),
  listAiConversations: () => request<{ conversations: AiConversation[] }>('/api/v1/ai/conversations'),
  createAiConversation: (title?: string) =>
    request<{ conversation: AiConversation }>('/api/v1/ai/conversations', {
      method: 'POST',
      body: JSON.stringify({ title }),
    }),
  listAiMessages: (conversationId: string) =>
    request<{ messages: AiMessage[] }>(`/api/v1/ai/conversations/${encodeURIComponent(conversationId)}/messages`),
  chatAi: (conversationId: string, message: string) =>
    request<{ assistant_message: AiMessage; user_message?: AiMessage }>(
      `/api/v1/ai/conversations/${encodeURIComponent(conversationId)}/chat`,
      { method: 'POST', body: JSON.stringify({ message }) }
    ),

  // 11. Notifications, Announcements & Admin Ops
  listNotifications: () => request<{ notifications: NotificationItem[]; unread_count: number }>('/api/v1/notifications'),
  readAllNotifications: () => request<{ ok: boolean }>('/api/v1/notifications/read-all', { method: 'POST' }),
  listAnnouncements: () => request<{ announcements: AnnouncementItem[] }>('/api/v1/announcements'),
  createAnnouncement: (payload: { title: string; description: string; color: 'INFO' | 'WARNING' | 'ERROR' }) =>
    request<{ announcement: AnnouncementItem }>('/api/v1/announcements', { method: 'POST', body: JSON.stringify(payload) }),
  deleteAnnouncement: (id: string) =>
    request<{ ok: boolean }>(`/api/v1/announcements/${encodeURIComponent(id)}`, { method: 'DELETE' }),
  getAdminOverview: () => request<AdminOverview>('/api/v1/admin/overview'),
  runSchedulerTick: () =>
    request<{ claimed_posts: number; processed_jobs: number; refreshed_tokens: number }>('/api/v1/admin/scheduler/tick', {
      method: 'POST',
    }),
};
